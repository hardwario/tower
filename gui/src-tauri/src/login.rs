//! Opening the app at login, so that the gateway, the rules and the flows work from then on. The entry is the
//! system's (the Login Items of macOS, the user's `Run` key of Windows, `~/.config/autostart` on Linux), and
//! so is the answer to whether there is one: the user can take it out there too, so the settings of the app
//! say nothing about it.

use std::path::PathBuf;

use auto_launch::{AutoLaunch, AutoLaunchBuilder, LinuxLaunchMode, MacOSLaunchMode, WindowsEnableMode};

use crate::commands::CmdResult;

#[tauri::command]
pub async fn get_open_at_login() -> CmdResult<bool> {
    with_entry(AutoLaunch::is_enabled).await
}

#[tauri::command]
pub async fn set_open_at_login(on: bool) -> CmdResult<()> {
    with_entry(if on {
        AutoLaunch::enable
    } else {
        AutoLaunch::disable
    })
    .await
}

/// The entry holds the path of the program, which is another one once an AppImage or the portable version for
/// Windows was replaced by a newer one: write it again. macOS knows the app itself, and a build from the
/// checkout leaves the entry of the installed app alone.
pub fn renew() {
    if cfg!(any(target_os = "macos", debug_assertions)) {
        return;
    }
    std::thread::spawn(|| {
        let renewed = entry().and_then(|entry| {
            if entry.is_enabled()? {
                entry.enable()
            } else {
                Ok(())
            }
        });
        if let Err(e) = renewed {
            tracing::warn!("the entry that opens the app at login was not renewed: {e}");
        }
    });
}

/// The system may take its time over it, and it is no work for the window's thread.
async fn with_entry<T: Send + 'static>(
    work: impl FnOnce(&AutoLaunch) -> auto_launch::Result<T> + Send + 'static,
) -> CmdResult<T> {
    Ok(tauri::async_runtime::spawn_blocking(move || work(&entry()?)).await??)
}

fn entry() -> auto_launch::Result<AutoLaunch> {
    // An AppImage runs from a folder that is there only while it runs.
    let program =
        std::env::var_os("APPIMAGE").map_or_else(std::env::current_exe, |image| Ok(PathBuf::from(image)))?;
    let mut entry = AutoLaunchBuilder::new();
    entry
        .set_app_name("TOWER Playground")
        .set_app_path(&program.to_string_lossy())
        .set_windows_enable_mode(WindowsEnableMode::CurrentUser)
        .set_linux_launch_mode(LinuxLaunchMode::XdgAutostart)
        .set_macos_launch_mode(MacOSLaunchMode::SMAppService);
    // macOS has those Login Items since version 13.
    (entry.build()).or_else(|_| entry.set_macos_launch_mode(MacOSLaunchMode::LaunchAgent).build())
}
