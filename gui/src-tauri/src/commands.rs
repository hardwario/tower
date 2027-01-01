//! The commands of the front end (docs/gui/design.md, *Commands*): what phase 1 needs. Every
//! command calls the service through a handle (`tower_hub::ServiceHandle`), as any front end
//! does. Every action on the network is a request on `gateway/cmd`, so the MQTT explorer shows
//! what the app did. A call that waits (a request the service answers, an action on a board)
//! runs on Tauri's blocking pool, through [`blocking`]; a command that only reads the state
//! answers at once.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};
use tower_hub::console::{Completions, ConsoleLine, ConsoleState};
use tower_hub::devices::{self, Described, Device, FlashStep, Image};
use tower_hub::flows::{FlowsLine, FlowsPage, FlowsState};
use tower_hub::state::{BrokerState, GatewayState, LinkState, NodeState};
use tower_hub::{ErrorCode, MqttMessage, Request, Service, ServiceHandle, payload};

use crate::flashing::Flashing;
use crate::window_settings;

/// What the commands share: the service (or why it did not start). The app is the service's one
/// owner: it stops it at the exit (`shutdown` in `lib.rs`); a command only takes a handle.
pub struct AppState {
    pub service: Result<Service, String>,
    pub simulated: bool,
    pub flashing: Arc<Flashing>,
    /// The editor of the Flows page has changes that were not deployed: closing the window asks first.
    pub flows_unsaved: AtomicBool,
}

impl AppState {
    /// A handle to the running service, or why there is none (`not_started`).
    fn handle(&self) -> Result<ServiceHandle, CmdError> {
        match &self.service {
            Ok(service) => Ok(service.handle()),
            Err(message) => Err(CmdError {
                code: Some("not_started"),
                refusal: None,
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
    /// With `refused`: the gateway's own code.
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<ErrorCode>,
    message: String,
}

/// Every failure of the service, by its own code: the one place the app maps them.
impl From<tower_hub::Error> for CmdError {
    fn from(e: tower_hub::Error) -> Self {
        Self {
            code: Some(e.code()),
            refusal: e.refusal(),
            message: e.to_string(),
        }
    }
}

impl From<tauri::Error> for CmdError {
    fn from(e: tauri::Error) -> Self {
        Self {
            code: None,
            refusal: None,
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
    /// Without the secrets (`window_settings`).
    settings: Value,
    first_run: bool,
    gateway: GatewayState,
    link: LinkState,
    broker: BrokerState,
    status: Option<payload::Status>,
    stats: Option<payload::Stats>,
    pairing: Option<payload::Pairing>,
    nodes: Vec<NodeState>,
    flows: FlowsState,
}

/// The languages the front end has.
pub fn system_language() -> &'static str {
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
        settings: window_settings::shown(&s.settings),
        first_run: s.first_run,
        gateway: s.gateway,
        link: s.link,
        broker: s.broker,
        status: s.status,
        stats: s.stats,
        pairing: s.pairing,
        nodes: s.nodes.into_values().collect(),
        flows: s.flows,
    })
}

/// One request to the gateway; answers its `result`.
async fn ask_gateway(state: State<'_, AppState>, request: Request) -> CmdResult<Value> {
    blocking(state, move |handle| handle.ask_gateway(request)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_pairing(state: State<'_, AppState>, window_s: u16) -> CmdResult<Value> {
    let window = Some(window_s);
    ask_gateway(state, Request::PairingOpen { window }).await
}

#[tauri::command]
pub async fn cancel_pairing(state: State<'_, AppState>) -> CmdResult<Value> {
    ask_gateway(state, Request::PairingCancel).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn rename_node(state: State<'_, AppState>, addr: String, name: String) -> CmdResult<Value> {
    ask_gateway(state, Request::NodeRename { addr, name }).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn remove_node(state: State<'_, AppState>, addr: String) -> CmdResult<Value> {
    ask_gateway(state, Request::NodeRemove { addr }).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn renew_node_key(state: State<'_, AppState>, addr: String) -> CmdResult<Value> {
    ask_gateway(state, Request::NodeKeyRenew { addr }).await
}

#[tauri::command]
pub async fn reboot_gateway(state: State<'_, AppState>) -> CmdResult<Value> {
    ask_gateway(state, Request::Reboot).await
}

/// The last `limit` lines the dongle logged, oldest first.
#[tauri::command(rename_all = "snake_case")]
pub fn get_gateway_log(state: State<'_, AppState>, limit: usize) -> CmdResult<Vec<String>> {
    Ok(state.handle()?.state().gateway_log(limit))
}

/// Check, save and take on the settings; answers what is stored. A secret the window did not change comes
/// back as it got it, and keeps its value.
#[tauri::command]
pub async fn save_settings(state: State<'_, AppState>, settings: Value) -> CmdResult<Value> {
    blocking(state, move |handle| {
        let stored = handle.state().settings();
        let settings = window_settings::taken(settings, &stored)
            .map_err(|e| tower_hub::Error::Invalid(format!("the settings: {e}")))?;
        handle.save_settings(settings)?;
        Ok(window_settings::shown(&handle.state().settings()))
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

/// The TOWER boards on USB, the gateway's marked.
#[tauri::command]
pub async fn list_devices(state: State<'_, AppState>) -> CmdResult<Vec<Device>> {
    blocking(state, |handle| handle.list_devices()).await
}

/// What a free port runs (its answer to `Describe`, up to 5 s: it may just boot).
#[tauri::command(rename_all = "snake_case")]
pub async fn describe_device(state: State<'_, AppState>, port: String) -> CmdResult<Described> {
    blocking(state, move |handle| handle.describe_device(&port)).await
}

/// Run the gateway on this Radio Dongle from now on (checked first, up to some seconds).
#[tauri::command(rename_all = "snake_case")]
pub async fn choose_dongle(state: State<'_, AppState>, usb_serial: String) -> CmdResult<()> {
    blocking(state, move |handle| handle.choose_dongle(&usb_serial)).await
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
    let flashing = Arc::clone(&state.flashing);
    blocking(state, move |handle| {
        let loaded = devices::load_image(&firmware_dir(&handle), &image)?;
        let flash = || {
            handle.flash_device(&port, &loaded, &mut |step| {
                let port = port.clone();
                let _ = app.emit("flash-progress", FlashProgress { port, step });
            })
        };
        flashing.run(flash, || app.exit(0))
    })
    .await
}

/// The console as it is, and its lines after number `after` (all without it), oldest first. The `console`
/// event carries the same, with what is new.
#[derive(Clone, Serialize)]
pub struct Console {
    pub console: Option<ConsoleState>,
    pub lines: Vec<ConsoleLine>,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_console(state: State<'_, AppState>, after: Option<u64>) -> CmdResult<Console> {
    blocking(state, move |handle| {
        let state = handle.state();
        // The lines first: one that comes between the two is in the event that follows.
        let lines = state.console_lines(after);
        Ok(Console {
            console: state.snapshot().console,
            lines,
        })
    })
    .await
}

/// Open the console on the board on `port`, in place of the one that is open.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_console(state: State<'_, AppState>, port: String) -> CmdResult<()> {
    blocking(state, move |handle| handle.open_console(&port)).await
}

#[tauri::command]
pub async fn close_console(state: State<'_, AppState>) -> CmdResult<()> {
    blocking(state, |handle| handle.close_console()).await
}

/// Send a line to the board's shell; its answer comes as the console's lines.
#[tauri::command(rename_all = "snake_case")]
pub async fn console_run(state: State<'_, AppState>, line: String) -> CmdResult<()> {
    blocking(state, move |handle| handle.console_run(&line)).await
}

/// What may follow in a line (Tab): `before` and `after` are its text on the two sides of the cursor.
/// `null` when the board does not say.
#[tauri::command(rename_all = "snake_case")]
pub async fn console_complete(
    state: State<'_, AppState>,
    before: String,
    after: String,
) -> CmdResult<Option<Completions>> {
    blocking(state, move |handle| {
        handle.console_complete(&format!("{before}{after}"), before.len())
    })
    .await
}

/// Restart the console's board.
#[tauri::command]
pub async fn console_restart(state: State<'_, AppState>) -> CmdResult<()> {
    blocking(state, |handle| handle.console_restart()).await
}

/// Empty the console's lines; answers when they are gone.
#[tauri::command]
pub async fn clear_console(state: State<'_, AppState>) -> CmdResult<()> {
    blocking(state, |handle| handle.clear_console()).await
}

/// Pair the node on `port` to the gateway by its cable; answers the node's address.
#[tauri::command(rename_all = "snake_case")]
pub async fn pair_by_cable(state: State<'_, AppState>, port: String, name: String) -> CmdResult<String> {
    blocking(state, move |handle| handle.pair_by_cable(&port, &name)).await
}

/// The lines of Node-RED's log after number `after` (all without it), oldest first. The `flows-log` event
/// brings the new ones.
#[tauri::command]
pub fn get_flows_log(state: State<'_, AppState>, after: Option<u64>) -> CmdResult<Vec<FlowsLine>> {
    Ok(state.handle()?.state().flows_log(after))
}

/// The address of Node-RED's editor for the page's frame, with the token that opens it.
#[tauri::command]
pub fn flows_address(state: State<'_, AppState>) -> CmdResult<String> {
    Ok(state.handle()?.flows_address()?)
}

/// Open Node-RED's editor or its dashboard in the browser.
#[tauri::command]
pub async fn open_flows(state: State<'_, AppState>, page: FlowsPage) -> CmdResult<()> {
    blocking(state, move |handle| {
        let address = handle.open_flows(page)?;
        open::that_detached(address)
            .map_err(|e| tower_hub::Error::Io(format!("the browser did not open: {e}")))
    })
    .await
}

/// Start Node-RED again, after a failure too.
#[tauri::command]
pub async fn restart_flows(state: State<'_, AppState>) -> CmdResult<()> {
    blocking(state, |handle| handle.restart_flows()).await
}

/// Whether the editor has changes that were not deployed.
#[tauri::command]
pub fn flows_unsaved(state: State<'_, AppState>, unsaved: bool) {
    state.flows_unsaved.store(unsaved, Ordering::Relaxed);
}

/// Close the window although the editor has changes: the user was asked. A flash is still waited for.
#[tauri::command]
pub fn close_window(window: tauri::Window, state: State<'_, AppState>) -> CmdResult<()> {
    state.flows_unsaved.store(false, Ordering::Relaxed);
    Ok(window.close()?)
}
