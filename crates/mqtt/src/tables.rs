//! The property tables this process knows, by fingerprint: the standard apps', which are built in, and
//! those that nodes described themselves with (`tower_protocol::table`).
//!
//! A table never changes: another one has another fingerprint. So there is one list of them for the whole
//! process (the bridge, the clients of its MQTT API, a front end), and what is in it stays; the bridge
//! keeps the learned ones in a folder too ([`Folder`]), so that it asks once per firmware, not per start.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tower_protocol::table::{MAX_TABLE, Table, fingerprint};

/// The most tables the bridge takes from one node in its life. A node may say what it likes, and somebody who
/// writes an app has another table with every change of it; but what one node says must not use up the
/// room of the others.
pub const MAX_PER_NODE: u16 = 64;

/// The most files in the [`Folder`]: the newest.
const MAX_FILES: usize = 128;

/// The most tables taken from nodes, as each is kept for the life of the process: what the folder holds,
/// and [`MAX_PER_NODE`] of the 16 nodes a gateway has.
pub const MAX_LEARNED: usize = MAX_FILES + 16 * MAX_PER_NODE as usize;

static LEARNED: Mutex<Vec<&'static Table>> = Mutex::new(Vec::new());

fn learned() -> std::sync::MutexGuard<'static, Vec<&'static Table>> {
    // A list of references: whole, whoever panicked while holding it.
    LEARNED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The table with this fingerprint.
pub fn get(fingerprint: u32) -> Option<&'static Table> {
    let same = |t: &&'static Table| t.fingerprint == fingerprint;
    Table::standard()
        .iter()
        .find(same)
        .or_else(|| learned().iter().copied().find(same))
}

/// Every table known, the standard apps' first.
pub fn all() -> Vec<&'static Table> {
    Table::standard()
        .iter()
        .chain(learned().iter().copied())
        .collect()
}

/// Take a table as a node sent it. What it may say is checked (`tower_protocol::table::check`); why it is
/// refused is a sentence.
pub fn learn(bytes: &[u8]) -> Result<&'static Table, String> {
    learn_up_to(MAX_LEARNED, bytes)
}

fn learn_up_to(most: usize, bytes: &[u8]) -> Result<&'static Table, String> {
    let print = fingerprint(bytes);
    if let Some(known) = get(print) {
        return Ok(known);
    }
    let mut list = learned();
    // Another thread may have learned it meanwhile.
    if let Some(known) = list.iter().find(|t| t.fingerprint == print) {
        return Ok(known);
    }
    if list.len() >= most {
        return Err(format!(
            "{most} tables of apps that are not built in are known already; restart to make room"
        ));
    }
    let table = Table::learn(bytes).map_err(|flaw| flaw.to_string())?;
    list.push(table);
    Ok(table)
}

/// A fingerprint as the MQTT API and the files write it: `0x` and 8 lowercase hex digits, as a node's
/// address.
pub fn hex(fingerprint: u32) -> String {
    format!("0x{fingerprint:08x}")
}

/// The folder in which the bridge keeps the tables it learned, a file each: the table's bytes, named by
/// its fingerprint (`0x1234abcd.table`). A file that is not what its name says is left out.
#[derive(Debug, Clone)]
pub struct Folder(PathBuf);

const EXTENSION: &str = "table";

impl Folder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    fn files(&self) -> Vec<PathBuf> {
        let Ok(dir) = std::fs::read_dir(&self.0) else {
            return Vec::new(); // none yet
        };
        let mut files: Vec<PathBuf> = dir
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
            .collect();
        files.sort();
        files
    }

    /// Learn every table in the folder; what is wrong with the files that are left out.
    pub fn load(&self) -> Vec<String> {
        let mut wrong = Vec::new();
        for path in self.files() {
            if let Err(why) = load_file(&path) {
                wrong.push(format!("{}: {why}", path.display()));
            }
        }
        wrong
    }

    /// Keep a table. Written beside its place first, so that a file is there whole or not at all; and
    /// the oldest go when there would be more than [`MAX_FILES`].
    pub fn save(&self, table: &Table) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.0)?;
        let path = self.0.join(hex(table.fingerprint)).with_extension(EXTENSION);
        let part = path.with_extension(format!("part{}", std::process::id()));
        let written = std::fs::File::create(&part)
            .and_then(|mut f| f.write_all(table.bytes).and_then(|()| f.sync_all()))
            .and_then(|()| std::fs::rename(&part, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        written?;
        self.prune(MAX_FILES);
        Ok(())
    }

    fn prune(&self, keep: usize) {
        let mut files: Vec<_> = self
            .files()
            .into_iter()
            .map(|p| (p.metadata().and_then(|m| m.modified()).ok(), p))
            .collect();
        files.sort();
        for (_, path) in files.iter().take(files.len().saturating_sub(keep)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn load_file(path: &Path) -> Result<(), String> {
    let size = path.metadata().map_err(|e| e.to_string())?.len();
    if size > MAX_TABLE as u64 {
        return Err("not a table (too long)".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let named = path.file_stem().and_then(|s| s.to_str());
    if named != Some(hex(fingerprint(&bytes)).as_str()) {
        return Err("not the table its name says".into());
    }
    learn(&bytes).map(|_| ())
}

#[cfg(test)]
pub(crate) mod tests {
    use tower_protocol::props::{Access, Class};
    use tower_protocol::table::{Description, PropDescription, TypeDescription};

    use super::*;

    /// The table of an app that no host was built with: `name` with one state, `wind`, one control,
    /// `valve`, one setting, `mast`, and one event, `gust`. (The list is the process's, so every test
    /// has a name of its own.)
    pub(crate) fn of_ones_own(name: &str) -> Vec<u8> {
        let prop = |id, name: &str, ty, access| PropDescription {
            id,
            name: name.into(),
            ty,
            access,
        };
        let number = |min, max, decimals, unit: &str| TypeDescription::Number {
            min,
            max,
            decimals,
            unit: unit.into(),
        };
        let names = ["closed", "half-open", "open"];
        Description {
            name: name.into(),
            class: Class::Listening,
            time: false,
            props: vec![
                prop(
                    0,
                    "temperature/system",
                    number(-4000, 12500, 2, "°C"),
                    Access::State,
                ),
                prop(16, "wind", number(0, 600, 1, "m/s"), Access::State),
                prop(
                    17,
                    "valve",
                    TypeDescription::Enum(names.map(String::from).to_vec()),
                    Access::Control,
                ),
                prop(
                    18,
                    "mast",
                    number(-100, 5000, 3, "m"),
                    Access::Setting { default: 2500 },
                ),
                prop(19, "gust", number(0, 600, 1, "m/s"), Access::Event),
            ],
        }
        .encode()
        .unwrap()
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tower-tables-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_table_is_learned_once() {
        for t in Table::standard() {
            assert!(std::ptr::eq(get(t.fingerprint).unwrap(), t));
            assert!(
                std::ptr::eq(learn(t.bytes).unwrap(), t),
                "a standard one is not learned"
            );
        }
        let bytes = of_ones_own("learned-once");
        assert!(get(fingerprint(&bytes)).is_none());
        let t = learn(&bytes).unwrap();
        assert!(std::ptr::eq(learn(&bytes).unwrap(), t));
        assert!(std::ptr::eq(get(t.fingerprint).unwrap(), t));
        assert_eq!(all().iter().filter(|a| a.name == "learned-once").count(), 1);
        assert_eq!(
            all()[..Table::standard().len()],
            Table::standard().iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn what_is_wrong_with_a_table_is_said() {
        let mut bytes = of_ones_own("weather");
        bytes.truncate(40);
        assert_eq!(learn(&bytes).unwrap_err(), "the property table is malformed");
        let why = learn_up_to(0, &of_ones_own("one-too-many")).unwrap_err();
        assert!(why.starts_with("0 tables"), "{why}");
    }

    #[test]
    fn the_folder_keeps_what_was_learned() {
        let dir = Dir::new("keeps");
        let folder = Folder::new(&dir.0);
        assert!(folder.load().is_empty(), "no folder yet");
        let bytes = of_ones_own("kept");
        // As an earlier run left it: this process does not know it.
        let table = Table::learn(&bytes).unwrap();
        folder.save(table).unwrap();
        folder.save(table).unwrap();
        let file = dir.0.join(format!("{}.table", hex(table.fingerprint)));
        assert_eq!(
            folder.files(),
            std::slice::from_ref(&file),
            "and nothing half written"
        );
        assert!(get(table.fingerprint).is_none());
        assert!(folder.load().is_empty());
        assert_eq!(get(table.fingerprint).unwrap().name, "kept");

        // Damaged, under another's name, or no table at all: left out, and said.
        let mut damaged = of_ones_own("damaged");
        let name = hex(fingerprint(&damaged));
        damaged[5] ^= 1;
        std::fs::write(dir.0.join(format!("{name}.table")), &damaged).unwrap();
        std::fs::write(dir.0.join("0x00000001.table"), vec![0; MAX_TABLE + 1]).unwrap();
        std::fs::write(dir.0.join("notes.txt"), "not ours").unwrap();
        let wrong = folder.load();
        assert_eq!(wrong.len(), 2, "{wrong:?}");
        assert!(wrong.iter().any(|w| w.contains("too long")));
        assert!(wrong.iter().any(|w| w.contains("not the table its name says")));
        assert!(file.exists());
    }

    #[test]
    fn the_oldest_files_go_when_there_are_too_many() {
        let dir = Dir::new("prunes");
        let folder = Folder::new(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        for (i, name) in ["0x00000003", "0x00000001", "0x00000002"].iter().enumerate() {
            let f = std::fs::File::create(dir.0.join(format!("{name}.table"))).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(100 + i as u64))
                .unwrap();
        }
        folder.prune(2);
        let left: Vec<_> = folder
            .files()
            .iter()
            .map(|p| p.file_stem().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(left, ["0x00000001", "0x00000002"]);
    }
}
