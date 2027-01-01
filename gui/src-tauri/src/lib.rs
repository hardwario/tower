//! TOWER Playground, the desktop app of HARDWARIO TOWER (`docs/gui/design.md`).
//!
//! The window is the app (D30): it opens at every launch and closing it quits, Tauri's default
//! when the last window closes, so there is no tray icon and no `prevent_exit`. Behind it runs
//! the service (`tower-hub`): the local gateway with its embedded broker, or the link to a
//! remote one; `observer` turns what it hears into webview events, `commands` is what the front
//! end calls.

mod commands;
mod flashing;
mod logging;
mod observer;
mod window_settings;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tower_hub::scenario::Scenario;
use tower_hub::settings::Language;
use tower_hub::{FlowsConfig, Paths, Service, ServiceConfig};

use crate::commands::AppState;
use crate::observer::AppObserver;

/// The label of the one window; `capabilities/default.json` grants its permissions to it.
pub const MAIN_WINDOW: &str = "main";

/// The origin of this window's own pages, which may show the Flows page's editor in a frame: Vite's server
/// under `just gui dev`, Tauri's own otherwise.
const ORIGIN: &str = if cfg!(debug_assertions) {
    "http://localhost:1420"
} else if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};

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
            commands::get_console,
            commands::open_console,
            commands::close_console,
            commands::console_run,
            commands::console_complete,
            commands::console_restart,
            commands::clear_console,
            commands::get_flows_log,
            commands::flows_address,
            commands::open_flows,
            commands::restart_flows,
            commands::flows_unsaved,
            commands::close_window,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && let Some(state) = window.try_state::<AppState>()
                && let Some(why) = stays_open(&state)
            {
                api.prevent_close();
                let _ = window.emit("closing", why);
            }
        })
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

/// Why the window does not close at once; the front end shows it.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Closing {
    /// It asks whether to lose the changes in the editor of the Flows page (`close_window` is the yes).
    FlowsUnsaved,
    /// A flash is not cut off: the window closes after it.
    Flashing,
}

fn stays_open(state: &AppState) -> Option<Closing> {
    // Asked once: closing the window again means it, also when the front end does not answer any more.
    if state.flows_unsaved.swap(false, Ordering::Relaxed) {
        return Some(Closing::FlowsUnsaved);
    }
    (!state.flashing.may_close()).then_some(Closing::Flashing)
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
            firmware_dir: Some(resources(&handle, "firmware", "TOWER_IMAGES_DIR")),
            flows: Some(FlowsConfig {
                files: resources(&handle, "flows", "TOWER_FLOWS_DIR"),
                frames: vec![ORIGIN.into()],
                system_language: match commands::system_language() {
                    "cs" => Language::Cs,
                    _ => Language::En,
                },
            }),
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
        flashing: Arc::default(),
        flows_unsaved: AtomicBool::new(false),
    });
}

/// Where the files of `name` are that the app is shipped with: the matched firmware set (`firmware`),
/// Node-RED (`flows`). The folder the variable `env` names when it is set; in a debug build
/// `gui/src-tauri/<name>`, which `just gui <name>` fills; in a release build the bundled resources
/// (`tauri.release.conf.json`).
fn resources(app: &AppHandle, name: &str, env: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os(env).filter(|d| !d.is_empty()) {
        return dir.into();
    }
    if cfg!(debug_assertions) {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(name);
    }
    app.path()
        .resource_dir()
        .map(|d| d.join(name))
        .unwrap_or_default()
}

/// The event `download`: a file the Flows page's editor exported.
#[derive(Clone, serde::Serialize)]
struct Download {
    path: PathBuf,
    saved: bool,
}

/// The window is created at run time (`app.windows` in `tauri.conf.json` is empty), so its
/// size and its options live in one place.
fn open_main_window(app: &App) -> tauri::Result<()> {
    // Where the file goes: only the start of a download says so on every system.
    let saving = Mutex::new(None::<PathBuf>);
    WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::default())
        .title("TOWER Playground")
        .inner_size(1060.0, 820.0)
        .min_inner_size(780.0, 560.0)
        // What the editor of the Flows page opens (its help, a node's page, the dashboard) belongs to the
        // browser: a window of ours would have neither an address bar nor a way back.
        .on_new_window(|url, _| {
            if matches!(url.scheme(), "http" | "https")
                && let Err(e) = open::that_detached(url.as_str())
            {
                tracing::warn!("the browser did not open: {e}");
            }
            NewWindowResponse::Deny
        })
        // The flows it exports to a file. Without a handler macOS downloads nothing.
        .on_download(move |window, event| {
            match event {
                DownloadEvent::Requested { destination, .. } => {
                    *saving.lock().unwrap_or_else(|e| e.into_inner()) = Some(destination.clone());
                }
                DownloadEvent::Finished { success, .. } => {
                    let path = saving.lock().unwrap_or_else(|e| e.into_inner()).take();
                    let path = path.unwrap_or_default();
                    if !success {
                        tracing::warn!("{} was not saved", path.display());
                    }
                    let _ = window.emit("download", Download { path, saved: success });
                }
                _ => {}
            }
            true
        })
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

/// Let a flash end, stop the service (the link, the supervisor), waiting a moment for it so the data
/// folder is free when the process ends, and flush the log.
fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.flashing.wait(flashing::PATIENCE);
        // Node-RED gets three seconds to stop its flows, most of which take none.
        if let Ok(service) = &state.service
            && !service.shutdown(Duration::from_secs(5))
        {
            tracing::warn!("the service did not stop in time");
        }
    }
    if let Some(log) = app.try_state::<LogGuard>() {
        drop(log.0.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsaved_flows_are_asked_about_once_then_the_window_closes() {
        let state = AppState {
            service: Err("none".into()),
            simulated: false,
            flashing: Arc::default(),
            flows_unsaved: AtomicBool::new(true),
        };
        assert_eq!(stays_open(&state), Some(Closing::FlowsUnsaved));
        assert_eq!(stays_open(&state), None);
        state
            .flashing
            .run(|| assert_eq!(stays_open(&state), Some(Closing::Flashing)), || ());
    }

    /// The capability file grants its permissions to the window this crate opens.
    #[test]
    fn the_capability_names_the_main_window() {
        let capability = include_str!("../capabilities/default.json");
        assert!(capability.contains(&format!("\"windows\": [\"{}\"]", super::MAIN_WINDOW)));
    }
}
