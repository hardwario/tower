//! The data folder shared by the `tower` CLI and TOWER Playground: one per user, named by the
//! app's identifier ([`IDENTIFIER`]), so the CLI and the app find the same files.
//!
//! Where it is, first match wins ([`Paths::resolve`]): an explicit folder (the app's
//! `--data-dir`), then [`DIR_ENV`], then on Windows a `data` folder next to the executable (a
//! portable install), then the platform's local data folder: `~/Library/Application
//! Support/com.hardwario.tower` on macOS, `%LOCALAPPDATA%\com.hardwario.tower` on Windows,
//! `~/.local/share/com.hardwario.tower` on Linux (`$XDG_DATA_HOME` when set). A simulated
//! instance keeps its files apart, in `simulated/` under it.
//!
//! The reverse-DNS name rather than a bare `tower`: it is the folder Tauri resolves for the app's
//! identifier, and a bare `tower` is ambiguous next to other software of that name.
//!
//! What lives there: `history` (the shell history of the CLI's console, gateway and `tower
//! shell`; see [`Paths::shell_history`]), and the app's `settings.json`, `history.db`,
//! `rules.json`, `dashboard.json`, `flows/`, `flows-runtime/`, `logs/`, `tower.lock`.

use std::path::{Path, PathBuf};

/// The app's identifier, and the data folder's name under the platform's local data folder.
pub const IDENTIFIER: &str = "com.hardwario.tower";
/// Overrides the data folder (set but empty, it is ignored).
pub const DIR_ENV: &str = "TOWER_DATA_DIR";
/// The subfolder of a simulated instance (no hardware; its data kept apart from the real one).
const SIMULATED: &str = "simulated";

/// The data folder of this user (see the module's docs for where it is).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    /// The data folder: `dir`, else [`DIR_ENV`], else a portable install's `data` folder next to
    /// the executable (Windows), else the platform's local data folder. `None` when none of them
    /// is known (no home folder): the caller then keeps nothing on disk.
    pub fn resolve(dir: Option<PathBuf>, simulated: bool) -> Option<Self> {
        let env = std::env::var_os(DIR_ENV).map(PathBuf::from);
        let portable = if cfg!(windows) {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|d| d.join("data")))
                .filter(|d| d.is_dir())
        } else {
            None
        };
        resolve_with(dir, env, portable, dirs::data_local_dir(), simulated)
    }

    /// A data folder at `root`, as it is (tests, tools).
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The folder itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The shell history file (one command per line), shared by every shell of the CLI.
    pub fn shell_history(&self) -> PathBuf {
        self.root.join("history")
    }

    /// The app's settings (`settings.json`, owned by `tower-hub`).
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// The rules (`rules.json`, `tower-hub`'s `rules`).
    pub fn rules(&self) -> PathBuf {
        self.root.join("rules.json")
    }

    /// How the Dashboard is arranged (`dashboard.json`, `tower-hub`'s `dashboard`).
    pub fn dashboard(&self) -> PathBuf {
        self.root.join("dashboard.json")
    }

    /// What the nodes said (`history.db`, `tower-hub`'s `history`).
    pub fn history(&self) -> PathBuf {
        self.root.join("history.db")
    }

    /// The lock a running instance holds (`tower.lock`, see `tower-hub`'s `lock`).
    pub fn lock(&self) -> PathBuf {
        self.root.join("tower.lock")
    }

    /// The property tables of nodes that are no standard app, as they described themselves
    /// (`tables/`, a file each: `tower-mqtt`'s `tables::Folder`).
    pub fn tables(&self) -> PathBuf {
        self.root.join("tables")
    }

    /// The user's Node-RED folder (`flows/`, the app's Flows page): their flows, the logins in them, the
    /// nodes they added.
    pub fn flows(&self) -> PathBuf {
        self.root.join("flows")
    }

    /// Node-RED itself, as the app unpacked it (`flows-runtime/`): the next version replaces it.
    pub fn flows_runtime(&self) -> PathBuf {
        self.root.join("flows-runtime")
    }

    /// The app's log files (`logs/`, a daily rolling file).
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
}

/// [`Paths::resolve`]'s order, over its inputs (pure): an explicit folder, the environment's,
/// a portable folder, the platform's local data folder (to which [`IDENTIFIER`] is appended).
fn resolve_with(
    dir: Option<PathBuf>,
    env: Option<PathBuf>,
    portable: Option<PathBuf>,
    local_data: Option<PathBuf>,
    simulated: bool,
) -> Option<Paths> {
    let root = dir
        .or(env.filter(|p| !p.as_os_str().is_empty()))
        .or(portable)
        .or_else(|| local_data.map(|d| d.join(IDENTIFIER)))?;
    Some(Paths::at(if simulated { root.join(SIMULATED) } else { root }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Option<PathBuf> {
        Some(PathBuf::from(s))
    }

    #[test]
    fn the_first_known_folder_wins() {
        let local = p("/home/u/.local/share");
        let root = |dir, env, portable| resolve_with(dir, env, portable, local.clone(), false).unwrap();
        assert_eq!(root(p("/d"), p("/e"), p("/x/data")).root(), Path::new("/d"));
        assert_eq!(root(None, p("/e"), p("/x/data")).root(), Path::new("/e"));
        assert_eq!(
            root(None, p(""), p("/x/data")).root(),
            Path::new("/x/data"),
            "empty env"
        );
        assert_eq!(
            root(None, None, None).root(),
            Path::new("/home/u/.local/share/com.hardwario.tower")
        );
        assert_eq!(resolve_with(None, None, None, None, false), None, "no home");
    }

    #[test]
    fn a_simulated_instance_keeps_its_files_apart() {
        let paths = resolve_with(p("/d"), None, None, None, true).unwrap();
        assert_eq!(paths.root(), Path::new("/d/simulated"));
        assert_eq!(paths.shell_history(), Path::new("/d/simulated/history"));
        assert_eq!(paths.settings(), Path::new("/d/simulated/settings.json"));
        assert_eq!(paths.lock(), Path::new("/d/simulated/tower.lock"));
    }
}
