//! TOWER Playground, the desktop app of HARDWARIO TOWER (`docs/gui/design.md`).
//!
//! The skeleton of T38: one window that shows the front end. The window is the app (GD2): it
//! opens at every launch and closing it quits, Tauri's default when the last window closes, so
//! there is no tray icon and no `prevent_exit`. The service, the commands and the rest of the
//! shell come with `gui/TASKS.md` GT1 and GT2.

use tauri::{App, WebviewUrl, WebviewWindowBuilder};

/// The label of the one window; `capabilities/default.json` grants its permissions to it.
pub const MAIN_WINDOW: &str = "main";

/// Runs the app until its window closes.
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            open_main_window(app)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("TOWER Playground failed to start");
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

#[cfg(test)]
mod tests {
    /// The capability file grants its permissions to the window this crate opens.
    #[test]
    fn the_capability_names_the_main_window() {
        let capability = include_str!("../capabilities/default.json");
        assert!(capability.contains(&format!("\"windows\": [\"{}\"]", super::MAIN_WINDOW)));
    }
}
