//! The commands of the front end (docs/gui/design.md, *Commands*): what phase 1 needs. Every
//! command calls the service through a handle (`tower_hub::ServiceHandle`), as any front end
//! does. Every action on the network is a request on `gateway/cmd`, so the MQTT explorer shows
//! what the app did. A call that waits (a request the service answers, an action on a board)
//! runs on Tauri's blocking pool, through [`blocking`]; a command that only reads the state
//! answers at once.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use tower_hub::devices::{self, Described, Device, FlashStep, Image};
use tower_hub::state::{BrokerState, GatewayState, LinkState, NodeState};
use tower_hub::{Applied, GatewayOp, MqttMessage, PairingWindow, Service, ServiceHandle, Settings, payload};

/// What the commands share: the service (or why it did not start). The app is the service's one
/// owner: it stops it at the exit (`shutdown` in `lib.rs`); a command only takes a handle.
pub struct AppState {
    pub service: Result<Service, String>,
    pub simulated: bool,
}

impl AppState {
    /// A handle to the running service, or why there is none (`not_started`).
    fn handle(&self) -> Result<ServiceHandle, CmdError> {
        match &self.service {
            Ok(service) => Ok(service.handle()),
            Err(message) => Err(CmdError {
                code: Some("not_started"),
                message: message.clone(),
            }),
        }
    }
}

/// A command's error: a machine-readable `code` the front end can translate, and the message.
#[derive(Debug, Serialize)]
pub struct CmdError {
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
    message: String,
}

/// Every failure of the service, by its own code: the one place the app maps them.
impl From<tower_hub::Error> for CmdError {
    fn from(e: tower_hub::Error) -> Self {
        Self {
            code: Some(e.code()),
            message: e.to_string(),
        }
    }
}

impl From<tauri::Error> for CmdError {
    fn from(e: tauri::Error) -> Self {
        Self {
            code: None,
            message: e.to_string(),
        }
    }
}

type CmdResult<T> = Result<T, CmdError>;

/// Run `call` with a handle to the service, off the UI thread: every command whose call waits
/// goes through here (a request the service's own thread answers, an action on a board).
async fn blocking<T, F>(state: State<'_, AppState>, call: F) -> CmdResult<T>
where
    T: Send + 'static,
    F: FnOnce(ServiceHandle) -> Result<T, tower_hub::Error> + Send + 'static,
{
    let handle = state.handle()?;
    Ok(tauri::async_runtime::spawn_blocking(move || call(handle)).await??)
}

#[derive(Serialize)]
pub struct AppInfo {
    version: String,
    data_dir: String,
    simulated: bool,
    /// The system's language when the app has it (`en` otherwise), for the "System" language.
    system_language: &'static str,
}

#[derive(Serialize)]
pub struct Snapshot {
    app: AppInfo,
    settings: Arc<Settings>,
    first_run: bool,
    gateway: GatewayState,
    link: LinkState,
    broker: BrokerState,
    status: Option<payload::Status>,
    stats: Option<payload::Stats>,
    pairing: Option<payload::Pairing>,
    nodes: Vec<NodeState>,
    /// Saved settings wait for the app's next start (`restart-pending` follows it).
    restart_pending: bool,
}

/// The languages the front end has.
fn system_language() -> &'static str {
    match sys_locale::get_locale()
        .as_deref()
        .map(|l| l.split(['-', '_']).next().unwrap_or(""))
    {
        Some("cs") => "cs",
        _ => "en",
    }
}

#[tauri::command]
pub fn get_snapshot(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<Snapshot> {
    let handle = state.handle()?;
    let s = handle.state().snapshot();
    Ok(Snapshot {
        app: AppInfo {
            version: app.package_info().version.to_string(),
            data_dir: handle.state().paths.root().display().to_string(),
            simulated: state.simulated,
            system_language: system_language(),
        },
        settings: s.settings,
        first_run: s.first_run,
        gateway: s.gateway,
        link: s.link,
        broker: s.broker,
        status: s.status,
        stats: s.stats,
        pairing: s.pairing,
        nodes: s.nodes.into_values().collect(),
        restart_pending: s.restart_pending,
    })
}

/// One request to the gateway; answers its `data`.
async fn ask_gateway(state: State<'_, AppState>, op: GatewayOp) -> CmdResult<Value> {
    blocking(state, move |handle| handle.ask_gateway(op)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_pairing(state: State<'_, AppState>, window_s: u64) -> CmdResult<Value> {
    ask_gateway(state, GatewayOp::OpenPairing(PairingWindow::from_secs(window_s))).await
}

#[tauri::command]
pub async fn cancel_pairing(state: State<'_, AppState>) -> CmdResult<Value> {
    ask_gateway(state, GatewayOp::CancelPairing).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn rename_node(state: State<'_, AppState>, addr: String, name: String) -> CmdResult<Value> {
    ask_gateway(state, GatewayOp::Rename { addr, name }).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn remove_node(state: State<'_, AppState>, addr: String) -> CmdResult<Value> {
    ask_gateway(state, GatewayOp::Remove { addr }).await
}

#[tauri::command]
pub async fn reboot_gateway(state: State<'_, AppState>) -> CmdResult<Value> {
    ask_gateway(state, GatewayOp::Reboot).await
}

/// The last `limit` lines the dongle logged, oldest first.
#[tauri::command(rename_all = "snake_case")]
pub fn get_gateway_log(state: State<'_, AppState>, limit: usize) -> CmdResult<Vec<String>> {
    Ok(state.handle()?.state().gateway_log(limit))
}

#[derive(Serialize)]
pub struct Saved {
    settings: Arc<Settings>,
    applied: Applied,
}

/// How long a restart waits for the service to stop (a settings save, the API server's answers
/// in flight): the new instance needs the data folder free.
const RESTART_WAIT: Duration = Duration::from_secs(10);

/// How long a restart then waits for a look at a board that began before it (a `Describe`, a
/// reset: seconds); work on a board refuses the restart, and none begins once it was asked for.
const BOARDS_WAIT: Duration = Duration::from_secs(10);

/// Start the app again, so settings that apply at the next start take effect (the gateway's
/// dongle). Refused (`restart_busy`) while it would cut work short (a flash, a cable pairing, the
/// open pairing window); the app goes on as it was. Otherwise no action on a board begins any
/// more and the service is stopped here first, so the new instance finds the data folder free; a
/// service that does not stop in time (`restart_stuck`) leaves the window over a stopping
/// service, to be quit and started again by hand. A look at a board still under way is waited
/// for, briefly: it holds no data the new instance needs. Then the exit runs as at a quit and
/// the app starts anew.
#[tauri::command]
pub async fn restart_app(app: AppHandle) -> CmdResult<()> {
    let stopping = app.clone();
    tauri::async_runtime::spawn_blocking(move || -> CmdResult<()> {
        let state = stopping.state::<AppState>();
        if let Ok(service) = &state.service {
            let handle = service.handle();
            if let Err(what) = handle.close_boards() {
                return Err(CmdError {
                    code: Some("restart_busy"),
                    message: format!("the app is {what}"),
                });
            }
            if !service.shutdown(RESTART_WAIT) {
                return Err(CmdError {
                    code: Some("restart_stuck"),
                    message: "the service did not stop in time: quit TOWER Playground and start it again"
                        .into(),
                });
            }
            if !handle.wait_for_boards(BOARDS_WAIT) {
                tracing::warn!("restarting while the app still looks at a board");
            }
        }
        Ok(())
    })
    .await??;
    tracing::info!("restarting the app");
    app.request_restart();
    Ok(())
}

/// Check, save and take on the settings, made from `base` (the window's last copy of the stored
/// ones); answers what is stored and when it applies. Refused with `settings_changed` when the
/// stored settings are no longer `base` (the hub remembered the gateway's dongle, an MCP client
/// saved): the window applies its change to them again, so a change made meanwhile is not put
/// back.
#[tauri::command]
pub async fn save_settings(
    state: State<'_, AppState>,
    settings: Settings,
    base: Settings,
) -> CmdResult<Saved> {
    blocking(state, move |handle| {
        let current = handle.state().settings();
        if *current != base {
            return Err(tower_hub::Error::SettingsChanged);
        }
        let applied = handle.save_settings_over(&current, settings)?;
        Ok(Saved {
            settings: handle.state().settings(),
            applied,
        })
    })
    .await
}

/// The MQTT explorer's feed after sequence number `after` (all without it), oldest first.
#[tauri::command(rename_all = "snake_case")]
pub fn get_mqtt_log(state: State<'_, AppState>, after: Option<u64>) -> CmdResult<Vec<MqttMessage>> {
    Ok(state.handle()?.state().mqtt_log(after))
}

/// Publish from the explorer's form.
#[tauri::command(rename_all = "snake_case")]
pub async fn mqtt_publish(
    state: State<'_, AppState>,
    topic: String,
    payload: String,
    qos: u8,
    retain: bool,
) -> CmdResult<()> {
    blocking(state, move |handle| {
        handle.publish(&topic, payload.into_bytes(), qos, retain)
    })
    .await
}

/// Empty the MQTT explorer's feed; answers when it is empty.
#[tauri::command(rename_all = "snake_case")]
pub async fn clear_mqtt_log(state: State<'_, AppState>) -> CmdResult<()> {
    blocking(state, |handle| handle.clear_mqtt_log()).await
}

/// The TOWER boards on USB, the gateway's port marked.
#[tauri::command]
pub async fn list_devices(state: State<'_, AppState>) -> CmdResult<Vec<Device>> {
    blocking(state, |handle| handle.list_devices()).await
}

/// What a free port runs (its answer to `Describe`, up to 2 s).
#[tauri::command(rename_all = "snake_case")]
pub async fn describe_device(state: State<'_, AppState>, port: String) -> CmdResult<Described> {
    blocking(state, move |handle| handle.describe_device(&port)).await
}

/// Reset a board into its application.
#[tauri::command(rename_all = "snake_case")]
pub async fn reset_device(state: State<'_, AppState>, port: String) -> CmdResult<()> {
    blocking(state, move |handle| handle.reset_device(&port)).await
}

/// The matched firmware set's folder, as the app gave it to the service (`firmware_dir` in
/// `lib.rs`).
fn firmware_dir(handle: &ServiceHandle) -> PathBuf {
    handle.state().firmware_dir.clone().unwrap_or_default()
}

#[derive(Serialize)]
pub struct FirmwareSet {
    /// The folder, for the hint when it is empty.
    dir: String,
    images: Vec<Image>,
}

/// The matched firmware set the wizard offers.
#[tauri::command]
pub fn list_firmware(state: State<'_, AppState>) -> CmdResult<FirmwareSet> {
    let dir = firmware_dir(&state.handle()?);
    Ok(FirmwareSet {
        images: devices::images(&dir),
        dir: dir.display().to_string(),
    })
}

/// One step of a flash, as the `flash-progress` event carries it.
#[derive(Clone, Serialize)]
struct FlashProgress {
    port: String,
    #[serde(flatten)]
    step: FlashStep,
}

/// Flash image `image` of the matched set onto the board on `port`; the steps come as
/// `flash-progress` events. Answers when the board runs the new firmware.
#[tauri::command(rename_all = "snake_case")]
pub async fn flash_firmware(
    app: AppHandle,
    state: State<'_, AppState>,
    port: String,
    image: String,
) -> CmdResult<()> {
    blocking(state, move |handle| {
        let loaded = devices::load_image(&firmware_dir(&handle), &image)?;
        handle.flash_device(&port, &loaded, &mut |step| {
            let _ = app.emit(
                "flash-progress",
                FlashProgress {
                    port: port.clone(),
                    step,
                },
            );
        })
    })
    .await
}

/// Pair the node on `port` to the gateway by its cable; answers the node's address.
#[tauri::command(rename_all = "snake_case")]
pub async fn pair_by_cable(state: State<'_, AppState>, port: String, name: String) -> CmdResult<String> {
    blocking(state, move |handle| handle.pair_by_cable(&port, &name)).await
}
