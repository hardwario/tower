//! TOWER Playground, the desktop app of HARDWARIO TOWER (`docs/gui/design.md`).
//!
//! The window is the app (D30): it opens at every launch and closing it quits, Tauri's default
//! when the last window closes, so there is no tray icon and no `prevent_exit`. Behind it runs
//! the service (`tower-hub`): the local gateway with its embedded broker, or the link to a
//! remote one; `observer` turns what it hears into webview events, `commands` is what the front
//! end calls.

mod commands;
mod logging;
mod observer;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{App, AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tower_hub::scenario::Scenario;
use tower_hub::{Paths, Service, ServiceConfig};

use crate::commands::AppState;
use crate::observer::AppObserver;

/// The label of the one window; `capabilities/default.json` grants its permissions to it.
pub const MAIN_WINDOW: &str = "main";

/// The program named in the data folder's lock (the next instance reads it).
const PROGRAM: &str = "TOWER Playground";

/// The log file's writer, which flushes when dropped: taken out at the exit, as Tauri keeps
/// managed state until the process ends without dropping it.
struct LogGuard(Mutex<Option<tracing_appender::non_blocking::WorkerGuard>>);

/// Runs the app until its window closes.
pub fn run() {
    let simulated = simulation();
    // A simulated instance or one on another data folder may run next to the installed app:
    // no single-instance check (the service's lock still keeps two off one folder).
    let isolated = simulated.is_some() || std::env::var_os(tower_hub::DIR_ENV).is_some();
    let mut builder = tauri::Builder::default();
    if !isolated {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| focus(app)));
    }
    let app = builder
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::start_pairing,
            commands::cancel_pairing,
            commands::rename_node,
            commands::remove_node,
            commands::renew_node_key,
            commands::reboot_gateway,
            commands::get_gateway_log,
            commands::save_settings,
            commands::get_mqtt_log,
            commands::mqtt_publish,
            commands::clear_mqtt_log,
            commands::list_devices,
            commands::describe_device,
            commands::choose_dongle,
            commands::reset_device,
            commands::list_firmware,
            commands::flash_firmware,
            commands::pair_by_cable,
        ])
        .setup(move |app| {
            setup(app, simulated);
            open_main_window(app)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("TOWER Playground failed to start");
    app.run(|app, event| {
        if let RunEvent::Exit = event {
            shutdown(app);
        }
    });
}

fn simulation() -> Option<Scenario> {
    let arg = std::env::args().find_map(|a| match a.as_str() {
        "--simulate" => Some(String::new()),
        _ => a.strip_prefix("--simulate=").map(str::to_string),
    });
    let source = arg.or_else(|| std::env::var("TOWER_SIMULATE").ok().filter(|v| !v.is_empty()))?;
    if source.is_empty() || source == "1" {
        return Some(Scenario::default());
    }
    match Scenario::load(Path::new(&source)) {
        Ok(scenario) => Some(scenario),
        Err(e) => {
            eprintln!("TOWER Playground: {e}");
            std::process::exit(2);
        }
    }
}

/// The service and the logs. A service that cannot start (another instance holds the data
/// folder) leaves the window to say why: every command answers its reason.
fn setup(app: &mut App, simulated: Option<Scenario>) {
    let handle = app.handle().clone();
    let paths = Paths::resolve(None, simulated.is_some());
    if let Some(paths) = &paths {
        app.manage(LogGuard(Mutex::new(logging::init(&paths.logs()))));
    }
    let observer = Arc::new(AppObserver::new(handle.clone()));
    let service = match paths {
        None => Err("no local data folder (no home folder?)".to_string()),
        Some(paths) => Service::start(ServiceConfig {
            paths,
            simulated: simulated.clone(),
            program: PROGRAM.into(),
            version: handle.package_info().version.to_string(),
            firmware_dir: Some(firmware_dir(&handle)),
            observer,
        })
        .map_err(|e| e.to_string()),
    };
    if let Err(e) = &service {
        tracing::error!("the service did not start: {e}");
    }
    app.manage(AppState {
        service,
        simulated: simulated.is_some(),
    });
}

/// Where the matched firmware set is: `TOWER_IMAGES_DIR` when set; in a debug build
/// `gui/src-tauri/firmware`, which `just gui firmware` fills from the checkout; in a release
/// build the bundled resources' `firmware` folder, which no build fills yet (T43).
fn firmware_dir(app: &AppHandle) -> PathBuf {
    if let Some(dir) = std::env::var_os("TOWER_IMAGES_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    if cfg!(debug_assertions) {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("firmware");
    }
    app.path()
        .resource_dir()
        .map(|d| d.join("firmware"))
        .unwrap_or_default()
}

/// The window is created at run time (`app.windows` in `tauri.conf.json` is empty), so its
/// size and its options live in one place.
fn open_main_window(app: &App) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::default())
        .title("TOWER Playground")
        .inner_size(1060.0, 820.0)
        .min_inner_size(780.0, 560.0)
        .build()?;
    Ok(())
}

/// A second launch brings the running window to the front.
fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Stop the service (the link, the supervisor), waiting a moment for it so the data folder is
/// free when the process ends, and flush the log.
fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>()
        && let Ok(service) = &state.service
        && !service.shutdown(Duration::from_secs(2))
    {
        tracing::warn!("the service did not stop in time");
    }
    if let Some(log) = app.try_state::<LogGuard>() {
        drop(log.0.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
}

#[cfg(test)]
mod tests {
    /// The capability file grants its permissions to the window this crate opens.
    #[test]
    fn the_capability_names_the_main_window() {
        let capability = include_str!("../capabilities/default.json");
        assert!(capability.contains(&format!("\"windows\": [\"{}\"]", super::MAIN_WINDOW)));
    }
}
