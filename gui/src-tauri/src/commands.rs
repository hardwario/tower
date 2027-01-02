//! The commands of the front end (docs/gui/design.md, *Commands*): what phase 1 needs. Every
//! command calls the service through a handle (`tower_hub::ServiceHandle`), as any front end
//! does. Every action on the network is a request on `gateway/cmd`, so the MQTT explorer shows
//! what the app did. A call that waits (a request the service answers, an action on a board)
//! runs on Tauri's blocking pool, through [`blocking`]; a command that only reads the state
//! answers at once.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use tower_hub::console::{Completions, ConsoleLine, ConsoleState};
use tower_hub::dashboard::Card;
use tower_hub::devices::{self, Described, Device, FlashStep, Image, LoadedImage};
use tower_hub::flows::{FlowsLine, FlowsPage, FlowsState};
use tower_hub::history::{Activity, EventRecord, EventsQuery, HistoryInfo, Series, Values, ValuesQuery};
use tower_hub::rules::{Rule, RuleLine};
use tower_hub::state::{ApiState, BrokerState, GatewayState, LinkState, NodeState};
use tower_hub::{
    Band, ErrorCode, MqttMessage, Network, Request, Service, ServiceHandle, SetOutcome, ShellLine,
    ShellRecord, payload, tables,
};

use crate::flashing::CloseAfter;
use crate::window_settings;

/// What the commands share: the service (or why it did not start). The app is the service's one
/// owner: it stops it at the exit (`shutdown` in `lib.rs`); a command only takes a handle.
pub struct AppState {
    pub service: Result<Service, String>,
    pub simulated: bool,
    pub close_after: Arc<CloseAfter>,
    /// The editor of the Flows page has changes that were not deployed: closing the window asks first.
    pub flows_unsaved: AtomicBool,
    /// What starts when the app has ended (`simulate`): the demo, or the app without it.
    pub next: Mutex<Option<bool>>,
}

impl AppState {
    pub fn next(&self) -> Option<bool> {
        *self.next.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_next(&self, simulate: Option<bool>) {
        *self.next.lock().unwrap_or_else(|e| e.into_inner()) = simulate;
    }

    /// A handle to the running service, or why there is none (`not_started`).
    pub fn handle(&self) -> Result<ServiceHandle, CmdError> {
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

/// One of the system's own, which has no code: its words are for the details.
impl From<auto_launch::Error> for CmdError {
    fn from(e: auto_launch::Error) -> Self {
        Self {
            code: Some("failed"),
            refusal: None,
            message: e.to_string(),
        }
    }
}

pub type CmdResult<T> = Result<T, CmdError>;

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
    api: ApiState,
    status: Option<payload::Status>,
    stats: Option<payload::Stats>,
    pairing: Option<payload::Pairing>,
    nodes: Vec<NodeState>,
    /// What the nodes report and take, by fingerprint (`Node::table`); the `node-table` event brings the
    /// others.
    tables: BTreeMap<String, payload::Table>,
    rules: Vec<Rule>,
    cards: Vec<Card>,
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

/// This computer's address on the network it is on, for the programs elsewhere that connect to its broker;
/// `None` without a network.
#[tauri::command]
pub fn network_address() -> Option<IpAddr> {
    // Connecting a UDP socket sends nothing: the system only picks the way out, and so the address (the
    // other end is one of those that documents use, RFC 5737).
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    socket.local_addr().ok().map(|addr| addr.ip())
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
        api: s.api,
        status: s.status,
        stats: s.stats,
        pairing: s.pairing,
        nodes: s.nodes.into_values().collect(),
        tables: tables::all()
            .into_iter()
            .map(|t| (tables::hex(t.fingerprint), t.into()))
            .collect(),
        rules: s.rules,
        cards: s.cards,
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

/// Take a command for a node out of the queue, or all of them.
#[tauri::command(rename_all = "snake_case")]
pub async fn drop_queued(
    state: State<'_, AppState>,
    addr: String,
    r#ref: Option<std::num::NonZeroU16>,
) -> CmdResult<Value> {
    ask_gateway(state, Request::QueueDrop { addr, r#ref }).await
}

/// Set a node's property. A listening node confirms it at once; a sleeping one takes it after its next
/// uplink, and its `node-state` (or a `set-rejected`) says what became of it.
#[tauri::command(rename_all = "snake_case")]
pub async fn set_property(
    state: State<'_, AppState>,
    addr: u32,
    prop: String,
    value: Value,
) -> CmdResult<SetOutcome> {
    blocking(state, move |handle| handle.set_property(addr, &prop, value, None)).await
}

/// Send a line to a node's shell, without waiting for the answer: `node-shell` says that it came.
#[tauri::command(rename_all = "snake_case")]
pub async fn node_shell(state: State<'_, AppState>, addr: u32, line: String) -> CmdResult<ShellLine> {
    blocking(state, move |handle| {
        handle.node_shell(addr, &line, Duration::ZERO)
    })
    .await
}

/// The last `limit` lines of a node's shell with their answers, oldest first.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_node_shell(
    state: State<'_, AppState>,
    addr: u32,
    limit: usize,
) -> CmdResult<Vec<ShellRecord>> {
    blocking(state, move |handle| Ok(handle.recent_shell(addr, limit))).await
}

/// The values of some properties over some time, from the history.
#[tauri::command]
pub async fn get_history(state: State<'_, AppState>, query: ValuesQuery) -> CmdResult<Vec<Values>> {
    blocking(state, move |handle| handle.history(query)).await
}

/// How often something happened at a node, by stretches of time, from the history.
#[tauri::command]
pub async fn get_activity(state: State<'_, AppState>, query: ValuesQuery) -> CmdResult<Vec<Activity>> {
    blocking(state, move |handle| handle.history_activity(query)).await
}

/// The events from the history, newest first.
#[tauri::command]
pub async fn get_events(state: State<'_, AppState>, query: EventsQuery) -> CmdResult<Vec<EventRecord>> {
    blocking(state, move |handle| handle.history_events(query)).await
}

#[tauri::command]
pub async fn get_history_info(state: State<'_, AppState>) -> CmdResult<HistoryInfo> {
    blocking(state, |handle| handle.history_info()).await
}

/// Delete the history of a node, or all of it.
#[tauri::command]
pub async fn forget_history(state: State<'_, AppState>, addr: Option<u32>) -> CmdResult<()> {
    blocking(state, move |handle| handle.forget_history(addr)).await
}

/// A file that was written to the Downloads.
#[derive(Serialize)]
pub struct Exported {
    path: PathBuf,
    lines: u64,
}

/// Write the history to a file in the user's Downloads, where the exports of the Flows page go too.
#[tauri::command(rename_all = "snake_case")]
pub async fn export_history(
    app: AppHandle,
    state: State<'_, AppState>,
    from_ts: u64,
    to_ts: u64,
    series: Option<Vec<Series>>,
) -> CmdResult<Exported> {
    let folder = app.path().download_dir()?;
    blocking(state, move |handle| {
        let path = free_name(&folder, "TOWER history", "csv");
        let lines = handle.export_history(path.clone(), (from_ts, to_ts), series)?;
        Ok(Exported { path, lines })
    })
    .await
}

/// Write messages the Messages page shows to a file there, each a line of JSON.
#[tauri::command(rename_all = "snake_case")]
pub async fn export_messages(
    app: AppHandle,
    state: State<'_, AppState>,
    lines: Vec<String>,
) -> CmdResult<Exported> {
    let folder = app.path().download_dir()?;
    blocking(state, move |_| {
        let path = free_name(&folder, "TOWER messages", "jsonl");
        std::fs::write(&path, lines.join("\n") + "\n")
            .map_err(|e| tower_hub::Error::Io(format!("saving {}: {e}", path.display())))?;
        Ok(Exported {
            path,
            lines: lines.len() as u64,
        })
    })
    .await
}

/// `<name>.<extension>` in `folder`, or `<name> 2.<extension>`, ... when there is one.
fn free_name(folder: &std::path::Path, name: &str, extension: &str) -> PathBuf {
    let numbered = (2..).map(|n| format!("{name} {n}.{extension}"));
    std::iter::once(format!("{name}.{extension}"))
        .chain(numbered)
        .map(|file| folder.join(file))
        .find(|path| !path.exists())
        .unwrap_or_else(|| folder.join(name))
}

/// A folder the user can look into.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Folder {
    Downloads,
    /// The app's own, with the settings and the history.
    Data,
}

/// Show a folder in the system's file manager.
#[tauri::command]
pub async fn open_folder(app: AppHandle, state: State<'_, AppState>, folder: Folder) -> CmdResult<()> {
    let downloads = app.path().download_dir()?;
    blocking(state, move |handle| {
        let path = match folder {
            Folder::Downloads => downloads,
            Folder::Data => handle.state().paths.root().to_path_buf(),
        };
        open::that_detached(path).map_err(|e| tower_hub::Error::Io(format!("the folder did not open: {e}")))
    })
    .await
}

/// What the app contains by others, with the licences.
#[tauri::command]
pub async fn get_notices(app: AppHandle) -> CmdResult<String> {
    const FILE: &str = "THIRD-PARTY-NOTICES.md";
    let path = if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(FILE)
    } else {
        app.path().resource_dir()?.join(FILE)
    };
    std::fs::read_to_string(&path)
        .map_err(|e| tower_hub::Error::Io(format!("{}: {e}", path.display())).into())
}

#[tauri::command]
pub async fn reboot_gateway(state: State<'_, AppState>) -> CmdResult<Value> {
    ask_gateway(state, Request::Reboot).await
}

/// The gateway's radio network.
#[tauri::command]
pub async fn get_gateway_network(state: State<'_, AppState>) -> CmdResult<Network> {
    blocking(state, |handle| handle.gateway_network()).await
}

/// Move the gateway to another radio band; answers its network once it is there.
#[tauri::command]
pub async fn set_gateway_band(state: State<'_, AppState>, band: String) -> CmdResult<Network> {
    blocking(state, move |handle| {
        let band =
            Band::from_name(&band).ok_or(tower_hub::Error::Invalid(format!("no such band: {band}")))?;
        handle.set_gateway_band(band)
    })
    .await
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
        handle.save_settings_over(&stored, settings)?;
        Ok(window_settings::shown(&handle.state().settings()))
    })
    .await
}

/// The token of the MCP endpoint, for the user who copies it into an AI assistant: the one secret that the
/// window gets, and only when they ask for it.
#[tauri::command]
pub fn get_api_token(state: State<'_, AppState>) -> CmdResult<String> {
    Ok(state.handle()?.state().settings().api.token.clone())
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

/// Flash image `image` of the matched set onto the board on `port`, or the user's own file, which `image` is
/// the name of and `data` the bytes; the steps come as `flash-progress` events. Answers when the board runs
/// the new firmware, with the port it is on (a Core Module r1 flashed in its bootloader has one only then).
#[tauri::command(rename_all = "snake_case")]
pub async fn flash_firmware(
    app: AppHandle,
    state: State<'_, AppState>,
    port: String,
    image: String,
    data: Option<Vec<u8>>,
) -> CmdResult<String> {
    let close_after = Arc::clone(&state.close_after);
    blocking(state, move |handle| {
        let loaded = match data {
            Some(data) => LoadedImage::own(image, data)?,
            None => devices::load_image(&firmware_dir(&handle), &image)?,
        };
        let flashed = handle.flash_device(&port, &loaded, &mut |step| {
            let port = port.clone();
            let _ = app.emit("flash-progress", FlashProgress { port, step });
        });
        if flashed.is_err() {
            close_after.call_off();
        }
        flashed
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

/// The lines of what the rules did, after number `after` (all without it), oldest first. The `rule-log`
/// event brings the new ones.
#[tauri::command]
pub fn get_rule_log(state: State<'_, AppState>, after: Option<u64>) -> CmdResult<Vec<RuleLine>> {
    Ok(state.handle()?.state().rule_log(after))
}

/// Keep a rule, a new one without an id; answers it as kept. The `rules` event brings them all.
#[tauri::command]
pub async fn save_rule(state: State<'_, AppState>, rule: Rule) -> CmdResult<Rule> {
    blocking(state, move |handle| handle.save_rule(rule)).await
}

#[tauri::command]
pub async fn delete_rule(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    blocking(state, move |handle| handle.delete_rule(&id)).await
}

/// Keep how the Dashboard is arranged.
#[tauri::command]
pub async fn save_cards(state: State<'_, AppState>, cards: Vec<Card>) -> CmdResult<()> {
    blocking(state, move |handle| handle.save_cards(cards)).await
}

/// Do what a rule does, now.
#[tauri::command]
pub async fn run_rule(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    blocking(state, move |handle| handle.run_rule(&id)).await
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
    // The user was asked and stays.
    if unsaved {
        state.set_next(None);
    }
}

/// Start the app again with the simulated nodes of the demo, or without them. It closes as any other time: a
/// flash is waited for, and changes in the editor are asked about.
#[tauri::command]
pub fn simulate(window: tauri::Window, state: State<'_, AppState>, on: bool) -> CmdResult<()> {
    state.set_next(Some(on));
    Ok(window.close()?)
}

/// Close the window although the editor has changes: the user was asked. A flash is still waited for.
#[tauri::command]
pub fn close_window(window: tauri::Window, state: State<'_, AppState>) -> CmdResult<()> {
    state.flows_unsaved.store(false, Ordering::Relaxed);
    Ok(window.close()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser preview and the front end's tests have the standard apps' tables from here
    /// (`gui/src/preview-tables.json`). `UPDATE_TABLES=1` writes them again after one changed.
    #[test]
    fn the_preview_has_the_tables_of_the_standard_apps() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/preview-tables.json");
        let standard: BTreeMap<String, payload::Table> = tables::all()
            .into_iter()
            .map(|t| (tables::hex(t.fingerprint), t.into()))
            .collect();
        let json = serde_json::to_string_pretty(&standard).unwrap() + "\n";
        if std::env::var_os("UPDATE_TABLES").is_some() {
            std::fs::write(file, &json).unwrap();
        }
        let same = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n") == json;
        assert!(same, "a table changed: run this test once with UPDATE_TABLES=1");
    }

    #[test]
    fn an_export_overwrites_nothing() {
        let dir = std::env::temp_dir().join(format!("tower-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = free_name(&dir, "TOWER history", "csv");
        assert_eq!(first, dir.join("TOWER history.csv"));
        std::fs::write(&first, "").unwrap();
        assert_eq!(
            free_name(&dir, "TOWER history", "csv"),
            dir.join("TOWER history 2.csv")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
