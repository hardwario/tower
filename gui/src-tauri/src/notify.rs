//! Notifications of the system, in the app's name. What they say comes from the window, which has the
//! languages; macOS and Windows show none while the user has turned them off for the app.

use notify_rust::Notification;
use tauri::AppHandle;

use crate::commands::CmdResult;

#[tauri::command]
pub async fn notify(app: AppHandle, title: String, body: String) -> CmdResult<()> {
    let identifier = app.config().identifier.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = show(&identifier, &title, &body) {
            tracing::warn!("a notification was not shown: {e}");
        }
    })
    .await?;
    Ok(())
}

fn show(identifier: &str, title: &str, body: &str) -> Result<(), notify_rust::error::Error> {
    let mut note = Notification::new();
    note.summary(title).body(body);
    // Whose it is: on macOS the bundle's, which is unknown to the system until it has started once (a
    // development build never is); on Windows the one the installer registers, and the portable app has none.
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(identifier);
    #[cfg(windows)]
    if std::env::current_exe().is_ok_and(|exe| exe.with_file_name("uninstall.exe").exists()) {
        note.app_id(identifier);
    }
    #[cfg(target_os = "linux")]
    note.appname("TOWER Playground").icon(identifier);
    note.show().map(drop)
}
