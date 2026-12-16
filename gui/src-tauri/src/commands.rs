//! The commands of the front end (docs/gui/design.md, *Commands*): what phase 1 needs. Every
//! action on the network is an RPC on `gateway/cmd` through the service, so the MQTT explorer
//! shows what the app did. RPCs block, so they run on Tauri's blocking pool.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tower_hub::devices::{self, Described, Device, DeviceError, FlashStep, Image};
use tower_hub::state::{BrokerState, GatewayState, LinkState, NodeState};
use tower_hub::{Applied, MqttMessage, PublishError, RpcError, Service, Settings, payload};

use crate::observer::AppObserver;

/// What the commands share: the service (or why it did not start) and the observer.
pub struct AppState {
    pub service: Result<Arc<Service>, String>,
    pub observer: Arc<AppObserver>,
    pub simulated: bool,
}

impl AppState {
    fn service(&self) -> Result<Arc<Service>, CmdError> {
        self.service.clone().map_err(|message| CmdError {
            code: Some("not_started"),
            message,
        })
    }
}

/// A command's error: a machine-readable `code` the front end can translate, and the message.
#[derive(Debug, Serialize)]
pub struct CmdError {
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
    message: String,
}

impl From<RpcError> for CmdError {
    fn from(e: RpcError) -> Self {
        let code = match &e {
            RpcError::LinkDown => "link_down",
            RpcError::LinkLost => "link_lost",
            RpcError::Timeout => "timeout",
            RpcError::Failed(_) => "failed",
            RpcError::Stopped => "stopped",
        };
        Self {
            code: Some(code),
            message: e.to_string(),
        }
    }
}

impl From<PublishError> for CmdError {
    fn from(e: PublishError) -> Self {
        let code = match &e {
            PublishError::LinkDown => "link_down",
            PublishError::RetainForbidden => "retain_forbidden",
            PublishError::Invalid(_) => "invalid",
            PublishError::Stopped => "stopped",
        };
        Self {
            code: Some(code),
            message: e.to_string(),
        }
    }
}

impl From<DeviceError> for CmdError {
    fn from(e: DeviceError) -> Self {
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
    let service = state.service()?;
    let s = service.state().snapshot();
    Ok(Snapshot {
        app: AppInfo {
            version: app.package_info().version.to_string(),
            data_dir: service.state().paths.root().display().to_string(),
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
    })
}

/// One RPC off the UI thread.
async fn rpc(
    state: State<'_, AppState>,
    op: &'static str,
    params: Value,
    timeout: Duration,
) -> CmdResult<Value> {
    let service = state.service()?;
    let answer = tauri::async_runtime::spawn_blocking(move || service.rpc(op, params, timeout)).await?;
    Ok(answer?)
}

/// The usual answer time of an RPC; a dongle that takes longer is stuck.
const RPC_TIMEOUT: Duration = Duration::from_secs(10);
/// How much longer than its window a pairing may take to answer (the bridge's own margin is 15 s).
const PAIRING_MARGIN: Duration = Duration::from_secs(20);

/// Open the over-the-air pairing window for `window_s` seconds; answers when it resolves:
/// `{joined, sas}`, or `{joined: null}` when it expired or was cancelled.
#[tauri::command(rename_all = "snake_case")]
pub async fn start_pairing(state: State<'_, AppState>, window_s: u64) -> CmdResult<Value> {
    let window_s = window_s.clamp(1, 600);
    let timeout = Duration::from_secs(window_s) + PAIRING_MARGIN;
    rpc(state, "node_add_ota", json!({ "window": window_s }), timeout).await
}

#[tauri::command]
pub async fn cancel_pairing(state: State<'_, AppState>) -> CmdResult<Value> {
    rpc(state, "pairing_cancel", json!({}), RPC_TIMEOUT).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn rename_node(state: State<'_, AppState>, addr: String, name: String) -> CmdResult<Value> {
    rpc(
        state,
        "node_rename",
        json!({ "addr": addr, "name": name }),
        RPC_TIMEOUT,
    )
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn remove_node(state: State<'_, AppState>, addr: String) -> CmdResult<Value> {
    rpc(state, "node_remove", json!({ "addr": addr }), RPC_TIMEOUT).await
}

#[tauri::command]
pub async fn reboot_gateway(state: State<'_, AppState>) -> CmdResult<Value> {
    rpc(state, "reboot", json!({}), RPC_TIMEOUT).await
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_gateway_log(state: State<'_, AppState>, limit: usize) -> Vec<String> {
    state.observer.gateway_log(limit)
}

#[derive(Serialize)]
pub struct Saved {
    settings: Arc<Settings>,
    applied: Applied,
}

/// Check, save and take on the settings; answers what is stored and when it applies.
#[tauri::command]
pub async fn save_settings(state: State<'_, AppState>, settings: Settings) -> CmdResult<Saved> {
    let service = state.service()?;
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let applied = service.save_settings(settings)?;
        Ok::<_, String>(Saved {
            settings: service.state().settings(),
            applied,
        })
    })
    .await?;
    saved.map_err(|message| CmdError {
        code: Some("invalid"),
        message,
    })
}

/// The MQTT explorer's feed after sequence number `after` (all without it), oldest first.
#[tauri::command(rename_all = "snake_case")]
pub fn get_mqtt_log(state: State<'_, AppState>, after: Option<u64>) -> CmdResult<Vec<MqttMessage>> {
    Ok(state.service()?.state().mqtt_log(after))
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
    let service = state.service()?;
    let sent = tauri::async_runtime::spawn_blocking(move || {
        service.publish(&topic, payload.into_bytes(), qos, retain)
    })
    .await?;
    Ok(sent?)
}

#[tauri::command(rename_all = "snake_case")]
pub fn clear_mqtt_log(state: State<'_, AppState>) -> CmdResult<()> {
    state.service()?.clear_mqtt_log();
    Ok(())
}

/// The TOWER boards on USB, the gateway's port marked.
#[tauri::command]
pub async fn list_devices(state: State<'_, AppState>) -> CmdResult<Vec<Device>> {
    let service = state.service()?;
    Ok(tauri::async_runtime::spawn_blocking(move || service.devices()).await??)
}

/// What a free port runs (its answer to `Describe`, up to 2 s).
#[tauri::command(rename_all = "snake_case")]
pub async fn describe_device(state: State<'_, AppState>, port: String) -> CmdResult<Described> {
    let service = state.service()?;
    Ok(tauri::async_runtime::spawn_blocking(move || service.describe_device(&port)).await??)
}

/// Reset a board into its application.
#[tauri::command(rename_all = "snake_case")]
pub async fn reset_device(state: State<'_, AppState>, port: String) -> CmdResult<()> {
    let service = state.service()?;
    Ok(tauri::async_runtime::spawn_blocking(move || service.reset_device(&port)).await??)
}

/// Where the matched firmware set is: `TOWER_FIRMWARE_DIR` when set; in a debug build
/// `gui/src-tauri/firmware`, which `just gui firmware` fills from the checkout; in a release
/// build the bundled resources' `firmware` folder (T43).
fn firmware_dir(app: &AppHandle) -> PathBuf {
    if let Some(dir) = std::env::var_os("TOWER_FIRMWARE_DIR").filter(|d| !d.is_empty()) {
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

#[derive(Serialize)]
pub struct FirmwareSet {
    /// The folder, for the hint when it is empty.
    dir: String,
    images: Vec<Image>,
}

/// The matched firmware set the wizard offers.
#[tauri::command]
pub fn list_firmware(app: AppHandle) -> FirmwareSet {
    let dir = firmware_dir(&app);
    FirmwareSet {
        images: devices::images(&dir),
        dir: dir.display().to_string(),
    }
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
    let service = state.service()?;
    let data = devices::load_image(&firmware_dir(&app), &image)?;
    let flashed = tauri::async_runtime::spawn_blocking(move || {
        tracing::info!("flashing {image} onto {port}");
        let result = service.flash_device(&port, &data, &mut |step| {
            let _ = app.emit(
                "flash-progress",
                FlashProgress {
                    port: port.clone(),
                    step,
                },
            );
        });
        match &result {
            Ok(()) => tracing::info!("flashed {image} onto {port}"),
            Err(e) => tracing::warn!("flashing {image} onto {port} failed: {e}"),
        }
        result
    })
    .await?;
    Ok(flashed?)
}

/// Pair the node on `port` to the gateway by its cable; answers the node's address.
#[tauri::command(rename_all = "snake_case")]
pub async fn pair_by_cable(state: State<'_, AppState>, port: String, name: String) -> CmdResult<String> {
    let service = state.service()?;
    Ok(tauri::async_runtime::spawn_blocking(move || service.pair_by_cable(&port, &name)).await??)
}
