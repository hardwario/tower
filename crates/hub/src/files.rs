//! The JSON files of the data folder (`settings.json`, `rules.json`, `dashboard.json`): written whole or not
//! at all, and a copy kept of what cannot be read.

use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::Error;

/// The version of the files that hold a list.
const VERSION: u32 = 1;

/// The list `name` of a file `{ "version": 1, "<name>": [...] }`, empty without the file. An item that cannot
/// be read is left out, and a copy of the file is kept.
pub(crate) fn load_list<T: Serialize + DeserializeOwned>(path: &Path, name: &str) -> Vec<T> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::warn!("{}: {e}; no {name}", path.display());
            backup(path, true);
            return Vec::new();
        }
    };
    let mut wrong = Vec::new();
    let items = match serde_json::from_str::<Value>(strip_bom(&text)) {
        Ok(mut file) => match file.get_mut(name).map(Value::take) {
            Some(Value::Array(items)) => items,
            _ => {
                wrong.push(format!("no list `{name}`"));
                Vec::new()
            }
        },
        Err(e) => {
            wrong.push(e.to_string());
            Vec::new()
        }
    };
    let read = items.into_iter().filter_map(|item| {
        serde_json::from_value(item)
            .map_err(|e| wrong.push(e.to_string()))
            .ok()
    });
    let read: Vec<T> = read.collect();
    for e in &wrong {
        tracing::warn!("{}: {e}; left out", path.display());
    }
    // What is left is the file from now on: the next start would keep another copy otherwise.
    if !wrong.is_empty()
        && backup(path, true)
        && let Err(e) = save_list(path, name, &read)
    {
        tracing::warn!("{e}");
    }
    read
}

pub(crate) fn save_list<T: Serialize>(path: &Path, name: &str, items: &[T]) -> Result<(), Error> {
    let failed = |e: std::io::Error| Error::Io(format!("saving {}: {e}", path.display()));
    let file = json!({ "version": VERSION, name: items });
    let text = serde_json::to_string_pretty(&file).map_err(|e| failed(e.into()))?;
    write(path, &text).map_err(failed)
}

/// Windows editors may save a byte order mark, which is no JSON.
pub(crate) fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Write `text` to `path` atomically (a temporary file, `sync_all`, a rename), for the user's eyes only: the
/// settings hold passwords.
pub(crate) fn write(path: &Path, text: &str) -> std::io::Result<()> {
    static SAVES: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let n = SAVES.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp-{}-{n}", std::process::id()));
    let written = write_new(&tmp, text).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Makes a file that only its user can read.
pub(crate) fn private() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = private().write(true).truncate(true).open(path)?;
    file.write_all(text.as_bytes())?;
    // Without it, a power cut right after the rename can leave an empty file, and the next
    // start would fall back to the defaults.
    file.sync_all()
}

/// Keep what is at `path` beside it, before something else is written there; `copy`: the file stays too.
/// Whether it was kept.
pub(crate) fn backup(path: &Path, copy: bool) -> bool {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let target = path.with_extension(format!("json.bak-{stamp}"));
    if copy {
        std::fs::copy(path, &target).is_ok()
    } else {
        std::fs::rename(path, &target).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_somebody_edited_never_stops_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("numbers.json");
        let read = |text: &str| {
            std::fs::write(&path, text).unwrap();
            load_list::<u32>(&path, "numbers")
        };
        assert_eq!(read("\u{feff}{\"version\":1,\"numbers\":[1,2]}"), [1, 2]);
        for other in ["[1, 2]", "7", "null", "{}", "{\"numbers\":7}", ""] {
            assert!(read(other).is_empty(), "{other}");
        }
        assert!(
            std::fs::read_dir(dir.path()).unwrap().count() > 1,
            "and a copy is kept"
        );
    }

    #[test]
    fn what_cannot_be_written_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        // No file can take its place.
        std::fs::create_dir(&path).unwrap();
        assert!(write(&path, "a password").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
