//! The MCP tools: what a person does in the app, for an AI assistant. Each tool is a short call of
//! the service's handle ([`ServiceHandle`]), the one way every front end reaches the service, so
//! it checks what the app's commands check; it uses only the crate's public API, as the app does.
//!
//! A tool is one variant of [`Tool`]: its definition ([`Tool::def`]) and the reading of its
//! arguments into a [`Call`] ([`Tool::parse`]) are exhaustive matches, and so is a call's run
//! ([`Call::run`]), so a tool cannot exist without all three. Its arguments are a typed struct
//! (`args`), its answer a view of the state (`views`), its failure a [`ToolError`].
//!
//! A tool that changes anything ([`Effect::Control`]) exists for a client only while the app's
//! settings allow control (`api.allow_control`, which no tool changes): `tools/list` leaves it
//! out and a call of it is a call of an unknown tool, so a client learns nothing from its name.

mod args;
mod error;
mod instructions;
mod settings;
mod views;

use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use tower_protocol::props::Access;

use self::args::{
    CableArgs, FlashArgs, GATEWAY_LOG_LIMIT, GatewayLogArgs, HISTORY_HOURS, HISTORY_POINTS, HistoryArgs,
    MQTT_LOG_AFTER, MQTT_LOG_LIMIT, MqttLogArgs, NoArgs, NodeArgs, PAIRING_WINDOW, PairingArgs, Param,
    PortArgs, PublishArgs, QOS, RenameArgs, RuleArgs, SET_WAIT, SHELL_WAIT, SaveRuleArgs, SetArgs, ShellArgs,
    UpdateSettingsArgs, find_node, node_param, parse, port_param, rule_param,
};
use self::error::ToolError;
use super::{Called, ServerInfo, Tools};
use crate::devices;
use crate::history::{EventsQuery, Series, ValuesQuery};
use crate::radio;
use crate::{Error, Request, ServiceHandle, ShellLine, payload};

/// How many of a node's ended shell lines `get_node` shows.
const RECENT_SHELL: usize = 5;

/// How long `start_pairing` waits at most for the gateway to open the window, or to refuse it
/// (a gateway that is down), before it answers that the window is open.
const PAIRING_EARLY: Duration = Duration::from_secs(2);

/// How long `rename_node` waits at most for the new name to show in the app's state after the
/// gateway took it (on the bench, about 0.3 s).
const RENAME_SHOWN: Duration = Duration::from_secs(2);

/// The service's tools, for one MCP server.
pub(crate) struct HubTools {
    handle: ServiceHandle,
}

impl HubTools {
    pub(crate) fn new(handle: ServiceHandle) -> Self {
        Self { handle }
    }

    /// Whether the control tools exist, read at every request, so a change of the setting
    /// takes effect at once.
    fn control_allowed(&self) -> bool {
        self.handle.state().settings().api.allow_control
    }
}

impl Tools for HubTools {
    fn info(&self) -> ServerInfo {
        let state = self.handle.state();
        ServerInfo {
            name: "tower".into(),
            title: state.program.clone(),
            version: state.version.clone(),
        }
    }

    fn instructions(&self) -> String {
        instructions::instructions()
    }

    fn list(&self) -> Vec<Value> {
        let control = self.control_allowed();
        Tool::ALL
            .iter()
            .map(|t| t.def())
            .filter(|d| control || d.effect == Effect::Read)
            .map(|d| d.json())
            .collect()
    }

    fn call(&self, name: &str, args: &Value) -> Called {
        let Some(tool) = Tool::named(name) else {
            return Called::Unknown;
        };
        if tool.def().effect != Effect::Read && !self.control_allowed() {
            return Called::Unknown;
        }
        // The one place a tool's failure becomes the text the model reads, and an answer that
        // depends on the network says when the app does not see it.
        let result = tool.parse(args).and_then(|call| call.run(&self.handle));
        let unseen = tool
            .needs_network()
            .then(|| views::unseen(&self.handle.state().snapshot()))
            .flatten();
        match (result, unseen) {
            (Ok(mut data), Some(note)) => {
                if let Some(out) = data.as_object_mut() {
                    out.insert("network".into(), json!(note));
                }
                Called::Done(data)
            }
            (Ok(data), None) => Called::Done(data),
            (Err(e), Some(note)) => Called::Failed(format!("{e}. {note}")),
            (Err(e), None) => Called::Failed(e.to_string()),
        }
    }
}

/// Declares [`Tool`] and `Tool::ALL` from one list, so no tool is missing from `ALL`.
macro_rules! tools {
    ($($tool:ident),+ $(,)?) => {
        /// Every tool.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Tool {
            $($tool),+
        }

        impl Tool {
            /// Every tool, in the order `tools/list` gives them.
            const ALL: &[Self] = &[$(Self::$tool),+];
        }
    };
}

tools![
    GetAppStatus,
    GetGateway,
    ListNodes,
    GetNode,
    GetHistory,
    ListRules,
    GetMqttLog,
    GetGatewayLog,
    ListDevices,
    DescribeDevice,
    ListFirmware,
    GetSettings,
    UpdateSettings,
    StartPairing,
    CancelPairing,
    PairByCable,
    SetProperty,
    SaveRule,
    RunRule,
    DeleteRule,
    RenameNode,
    RemoveNode,
    RenewNodeKey,
    RebootGateway,
    ResetDevice,
    FlashFirmware,
    NodeShell,
    MqttPublish,
];

/// What a tool does to the world, for its annotations and for whether a client sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    /// It reads the state and changes nothing.
    Read,
    /// It changes the app, the network or a board; `destructive`: what it changes is lost
    /// (a node's pairing, a dongle's queue, a board's firmware).
    Control { destructive: bool },
}

/// What a tool's definition says: the name a client calls it by, a title for people, what it
/// does to the world, what it does (the model reads this), and its parameters.
struct Def {
    name: &'static str,
    title: &'static str,
    effect: Effect,
    description: &'static str,
    params: Vec<Param>,
}

impl Def {
    /// As `tools/list` gives it.
    fn json(&self) -> Value {
        let properties: Map<String, Value> = self
            .params
            .iter()
            .map(|p| (p.name.to_string(), p.schema.clone()))
            .collect();
        let required: Vec<&str> = self
            .params
            .iter()
            .filter(|p| p.required)
            .map(|p| p.name)
            .collect();
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": self.annotations(),
        })
    }

    /// MCP's hints of what the tool does: a control tool reaches the radio, the boards or the
    /// broker, and none is idempotent (a set or a shell line is sent again).
    fn annotations(&self) -> Value {
        match self.effect {
            Effect::Read => json!({ "readOnlyHint": true, "openWorldHint": false }),
            Effect::Control { destructive } => json!({
                "readOnlyHint": false,
                "destructiveHint": destructive,
                "idempotentHint": false,
                "openWorldHint": true,
            }),
        }
    }
}

impl Tool {
    fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.def().name == name)
    }

    /// Whether its answer comes from the network, which the app sees only through its MQTT link.
    fn needs_network(self) -> bool {
        match self {
            Self::ListNodes
            | Self::GetNode
            | Self::GetMqttLog
            | Self::GetGatewayLog
            | Self::StartPairing
            | Self::CancelPairing
            | Self::PairByCable
            | Self::SetProperty
            | Self::RenameNode
            | Self::RemoveNode
            | Self::RenewNodeKey
            | Self::RebootGateway
            | Self::NodeShell
            | Self::SaveRule
            | Self::RunRule
            | Self::MqttPublish => true,
            Self::GetAppStatus
            | Self::GetGateway
            | Self::GetHistory
            | Self::ListRules
            | Self::DeleteRule
            | Self::ListDevices
            | Self::DescribeDevice
            | Self::ListFirmware
            | Self::GetSettings
            | Self::UpdateSettings
            | Self::ResetDevice
            | Self::FlashFirmware => false,
        }
    }

    fn def(self) -> Def {
        const READ: Effect = Effect::Read;
        const CONTROL: Effect = Effect::Control { destructive: false };
        const DESTRUCTIVE: Effect = Effect::Control { destructive: true };
        let def = |name, title, effect, description, params| Def {
            name,
            title,
            effect,
            description,
            params,
        };
        match self {
            Self::GetAppStatus => def(
                "get_app_status",
                "App status",
                READ,
                "The app (program, version, data folder), whether it runs a simulated network \
                 instead of real hardware, where its gateway is (local: a Radio Dongle on this \
                 computer; remote: another computer's broker), the MQTT link and broker, the API \
                 server and whether control is allowed.",
                vec![],
            ),
            Self::GetGateway => def(
                "get_gateway",
                "Gateway",
                READ,
                "The gateway: the app's gateway state (with its port), the dongle (address, \
                 firmware and version, USB serial number, its \
                 session, which changes at every restart, and whether its firmware matches this \
                 app), the bridge (online; degraded, without its dongle; or offline; and its counters \
                 from its own start, not the dongle's: uptime, \
                 uplinks, and the commands waiting for all nodes; get_node has one node's), \
                 the radio's ambient RSSI and channel, and the \
                 pairing window (open with the seconds left, or idle; after a join the node's \
                 address).",
                vec![],
            ),
            Self::ListNodes => def(
                "list_nodes",
                "Nodes",
                READ,
                "Every node paired with the gateway: address, name, kind, whether it sleeps \
                 between uplinks or listens, when it was last heard, its health (good; late after two \
                 heartbeats without a word, lost after four), RSSI, uplinks, queued commands, \
                 its latest values with units and its settings apart. One not heard since the gateway started \
                 says so (heard), and its values are the last from the history, each with its time.",
                vec![],
            ),
            Self::GetNode => def(
                "get_node",
                "One node",
                READ,
                "One node in full: its latest values and settings with their times, the remote \
                 shell lines waiting for it and the last ones that ended (recent_shell, their output \
                 joined), and its kind's property table (each property's type, range, unit, \
                 default, and whether it can be set).",
                vec![node_param()],
            ),
            Self::GetHistory => def(
                "get_history",
                "What a node said over time",
                READ,
                "What one property of a node was over the last hours, from the history the app keeps. Of a \
                 value: the mean of each stretch of that time with its least and greatest, oldest first, and \
                 those of the whole time. Of an event (button, motion, tilt): when it happened, newest first. \
                 'radio/signal' is how strong the gateway heard the node (dBm): look there when it falls silent.",
                vec![
                    node_param(),
                    Param::required(
                        "property",
                        json!({ "type": "string", "description": "The property, e.g. 'temperature/climate', 'co2', 'motion'." }),
                    ),
                    HISTORY_HOURS.param(),
                    HISTORY_POINTS.param(),
                ],
            ),
            Self::ListRules => def(
                "list_rules",
                "Rules",
                READ,
                "The app's rules, each as save_rule takes it, and what they did lately (log). They run while \
                 the app is open. names has the names of the nodes they are about.",
                vec![],
            ),
            Self::GetMqttLog => def(
                "get_mqtt_log",
                "MQTT log",
                READ,
                "The MQTT messages the app saw and sent (the MQTT explorer's feed), oldest first: \
                 the newest, or with 'after' (the last_seq of the previous answer) the next ones, \
                 'more' saying whether others follow. The feed holds the newest messages only (the \
                 app's MQTT log size), and the gateway's ambient RSSI (radio/rssi) is about two of \
                 them a second: exclude 'radio/rssi' to reach further back. A message's \
                 direction is to_gateway (a request to the gateway), from_gateway (what the \
                 gateway publishes) or other (any other topic); ours says this app sent it.",
                vec![
                    MQTT_LOG_AFTER.param(),
                    Param::optional(
                        "topic",
                        json!({ "type": "string", "description": "Only topics containing this text (e.g. 'event/' or a node's address)." }),
                    ),
                    Param::optional(
                        "exclude",
                        json!({ "type": "string", "description": "Leave out topics containing this text (e.g. 'radio/rssi')." }),
                    ),
                    MQTT_LOG_LIMIT.param(),
                ],
            ),
            Self::GetGatewayLog => def(
                "get_gateway_log",
                "Gateway log",
                READ,
                "The local gateway's last log lines, oldest first: the bridge's (the gateway's start, \
                 pairings, refusals, queued and waiting commands) and the dongle's own, which begin \
                 with its uptime in brackets.",
                vec![GATEWAY_LOG_LIMIT.param()],
            ),
            Self::ListDevices => def(
                "list_devices",
                "USB boards",
                READ,
                "The TOWER boards on this computer's USB ports (Core Modules, Radio Dongles), the \
                 gateway's port marked. None while the app runs a simulated network: it leaves the \
                 boards on USB alone, and the board tools refuse.",
                vec![],
            ),
            Self::DescribeDevice => def(
                "describe_device",
                "What a board runs",
                READ,
                "Ask the board on a free USB port what it runs: its firmware and version, whether \
                 it is a node or a gateway, and its pairing. Not the gateway's own port.",
                vec![port_param()],
            ),
            Self::ListFirmware => def(
                "list_firmware",
                "Firmware images",
                READ,
                "The firmware images the app can flash (its matched set): each image's name, size \
                 and the board it is for.",
                vec![],
            ),
            Self::GetSettings => def(
                "get_settings",
                "App settings",
                READ,
                "The app's settings (settings.json), its passwords and the API token hidden, and \
                 the ones update_settings may change.",
                vec![],
            ),
            Self::UpdateSettings => def(
                "update_settings",
                "Change app settings",
                CONTROL,
                "Change some of the app's settings: theme (system, light, dark), language (system, \
                 en, cs), gateway.mode (local, remote), gateway.dongle (the usb_serial of a \
                 plugged-in Radio Dongle, as list_devices or get_gateway shows it), \
                 gateway.reset_on_attach, prefix (the MQTT topic prefix), \
                 retention_days, mqtt_log_size, notifications.node_lost, notifications.gateway_lost, \
                 notifications.pairing, check_for_updates. Access is not among them (the \
                 API, the embedded broker, the remote broker's host, login and TLS). Checked and saved as \
                 the app's Settings page does; answers what changed, the values the app adjusted \
                 into range. They take effect at once: with another gateway.* or prefix the \
                 gateway stops and starts again within seconds, which is refused while a node is being \
                 paired; another gateway.dongle has to answer as a gateway first. Node \
                 settings (heartbeat, sample-period) are set_property's.",
                vec![Param::required(
                    "changes",
                    json!({ "type": "object", "description": "The settings to change, nested as get_settings shows them, e.g. {\"theme\": \"dark\", \"notifications\": {\"pairing\": false}}." }),
                )],
            ),
            Self::StartPairing => def(
                "start_pairing",
                "Pair a node over the radio",
                CONTROL,
                "Open the gateway's pairing window. Answers at once; then the user starts pairing on \
                 the node: hold its button for 5 s and let go when the LED flashes fast (on a Core \
                 Module with two buttons it is BOOT, not RESET; a node with a screen has Pair in \
                 its menu); the LED stays on for 2 s when it is paired. If the LED does not flash \
                 after 5 s, the node is still paired with a gateway that answers: remove it there \
                 first. get_gateway shows the joined node's \
                 address; neither answer holds the node's name. The gateway names a \
                 new node after its kind with the first free number (e.g. 'button:0') when the node \
                 confirms the join, a few seconds after it. Its values come with its first report: \
                 a sleeping node's soon after, a listening node's on US 915 only once it has \
                 found the gateway's hop schedule, up to 24 s. Tell the user to expect that wait, and call \
                 get_node with the address afterwards for its name and values.",
                vec![PAIRING_WINDOW.param()],
            ),
            Self::CancelPairing => def(
                "cancel_pairing",
                "Cancel pairing",
                CONTROL,
                "Close the open pairing window; cancelled is false when none was open.",
                vec![],
            ),
            Self::PairByCable => def(
                "pair_by_cable",
                "Pair a node by its cable",
                CONTROL,
                "Pair the node on a USB port with the gateway (no radio pairing gesture needed); a \
                 node is a Core Module, never a Radio Dongle. Its key is made on this computer and installed over the cable. Answers the node's \
                 address as soon as the node has its key, before the node is heard over the radio. \
                 The node then reboots and introduces itself to the gateway: a sleeping node within \
                 a few seconds, a listening node on US 915 once it has found the gateway's hop \
                 schedule, up to 24 s. Until then it has no kind and no values, and when no name was given, no \
                 name either: the gateway names it then, after its kind with the first free number \
                 (e.g. 'button:0'). Tell the user to expect that wait, and call get_node with the \
                 address afterwards for its name and values.",
                vec![
                    port_param(),
                    Param::optional(
                        "name",
                        json!({ "type": "string", "description": "The node's name, 1 to 16 bytes. Empty: the gateway names it when the node first introduces itself, not in this answer." }),
                    ),
                ],
            ),
            Self::SetProperty => def(
                "set_property",
                "Set a property",
                CONTROL,
                "Set a control (a relay, an LED strip's effect, a thermostat's setpoint) or a \
                 setting of a node, checked against its kind's property table (get_node lists them \
                 and whether set_property can set each). A listening node takes it at once and its \
                 report confirms it; a sleeping node takes it after its next uplink, so the answer \
                 then says it is queued.",
                vec![
                    node_param(),
                    Param::required(
                        "property",
                        json!({ "type": "string", "description": "The property, e.g. 'power-relay', 'setpoint', 'led'." }),
                    ),
                    Param::required(
                        "value",
                        json!({ "type": ["boolean", "number", "string"], "description": "The value: true/false, a number in the property's unit, or one of its names (plain, not in extra quotes)." }),
                    ),
                    SET_WAIT.param(),
                ],
            ),
            Self::SaveRule => def(
                "save_rule",
                "Save a rule",
                CONTROL,
                "Keep a rule: when something happens and the conditions hold, the app does something. Without \
                 an id it is a new one; with the id of a rule there is, it replaces it. It is checked against \
                 what the nodes have and take. Answers the rule as kept. Prefer a rule to watching the nodes \
                 yourself: it works without you, while the app is open.",
                vec![Param::required(
                    "rule",
                    json!({ "type": "object", "description": args::RULE }),
                )],
            ),
            Self::RunRule => def(
                "run_rule",
                "Run a rule now",
                CONTROL,
                "Do what a rule does, now, whatever it waits for and whether it is turned on. list_rules' log \
                 says what came of it.",
                vec![rule_param()],
            ),
            Self::DeleteRule => def(
                "delete_rule",
                "Delete a rule",
                DESTRUCTIVE,
                "Delete a rule. To stop it for a while, save it with \"enabled\": false instead.",
                vec![rule_param()],
            ),
            Self::RenameNode => def(
                "rename_node",
                "Rename a node",
                CONTROL,
                "Give a node a new name: 1 to 16 bytes, unique, not shaped like an address.",
                vec![
                    node_param(),
                    Param::required(
                        "name",
                        json!({ "type": "string", "description": "The new name." }),
                    ),
                ],
            ),
            Self::RemoveNode => def(
                "remove_node",
                "Remove a node",
                DESTRUCTIVE,
                "Remove a node from the gateway: it is no longer heard and must be paired again.",
                vec![node_param()],
            ),
            Self::RenewNodeKey => def(
                "renew_node_key",
                "Replace a node's key",
                CONTROL,
                "Replace the key a node shares with the gateway, over the radio; the node stays \
                 paired and works meanwhile. The answer means that the gateway will do it: a \
                 listening node at once, a sleeping one after its next uplink. get_node's \
                 key_being_replaced turns false when it is done.",
                vec![node_param()],
            ),
            Self::RebootGateway => def(
                "reboot_gateway",
                "Restart the dongle",
                DESTRUCTIVE,
                "Restart the gateway's dongle. Its queue of commands waiting for sleeping nodes is \
                 lost; the nodes stay paired.",
                vec![],
            ),
            Self::ResetDevice => def(
                "reset_device",
                "Reset a board",
                DESTRUCTIVE,
                "Reset the board on a USB port into its firmware (not the gateway's port).",
                vec![port_param()],
            ),
            Self::FlashFirmware => def(
                "flash_firmware",
                "Flash firmware",
                DESTRUCTIVE,
                "Write a firmware image of the app's set (list_firmware) onto the board on a USB \
                 port, a Core Module or a Radio Dongle, replacing what it runs. Only an image made \
                 for that board: radio_gateway onto a Radio Dongle, a name ending with -r1 onto a \
                 core_module_r1, every other onto a core_module (list_firmware gives each image's \
                 board); another is refused. Answers when the board runs the new firmware, after one \
                 to two minutes, with the port it is on. When your client gives up \
                 first, the flash goes on: do not flash again, call describe_device after two \
                 minutes (until then it answers that the app is flashing, since when). On the \
                 gateway's own dongle the gateway stops meanwhile and goes on by itself, its nodes still \
                 paired.",
                vec![
                    port_param(),
                    Param::required(
                        "image",
                        json!({ "type": "string", "description": "The image's name, e.g. 'radio_climate' or 'radio_gateway'." }),
                    ),
                ],
            ),
            Self::NodeShell => def(
                "node_shell",
                "Run a shell command on a node",
                CONTROL,
                "Run one line in a node's shell over the radio (the commands of its USB console, \
                 e.g. 'node status', 'system settings print'), at most 56 bytes, and answer its \
                 output. A sleeping node runs it at its next uplink: when that is later than \
                 wait_s, the answer is pending with the line's id, the line stays queued, and its \
                 output shows up in get_node's recent_shell once the node answered (do not send it \
                 again). The gateway holds 2 commands per node: a full queue is refused.",
                vec![
                    node_param(),
                    Param::required(
                        "line",
                        json!({ "type": "string", "description": "The command line." }),
                    ),
                    SHELL_WAIT.param(),
                ],
            ),
            Self::MqttPublish => def(
                "mqtt_publish",
                "Publish an MQTT message",
                CONTROL,
                "Publish a message on the app's broker, as the MQTT explorer's form does (the \
                 topics of the TOWER MQTT API, or anything else). A request to the gateway is never \
                 retained.",
                vec![
                    Param::required("topic", json!({ "type": "string", "description": "The topic." })),
                    Param::required(
                        "payload",
                        json!({ "type": "string", "description": "The payload as text (JSON as text for the API's topics)." }),
                    ),
                    QOS.param(),
                    Param::optional(
                        "retain",
                        json!({ "type": "boolean", "description": "Retain it (default false)." }),
                    ),
                ],
            ),
        }
    }

    /// The tool's arguments, typed: the call to run.
    fn parse(self, args: &Value) -> Result<Call, ToolError> {
        let none = |call| parse::<NoArgs>(args).map(|_| call);
        match self {
            Self::GetAppStatus => none(Call::GetAppStatus),
            Self::GetGateway => none(Call::GetGateway),
            Self::ListNodes => none(Call::ListNodes),
            Self::GetNode => parse(args).map(Call::GetNode),
            Self::GetHistory => parse(args).map(Call::GetHistory),
            Self::ListRules => none(Call::ListRules),
            Self::GetMqttLog => parse(args).map(Call::GetMqttLog),
            Self::GetGatewayLog => parse(args).map(Call::GetGatewayLog),
            Self::ListDevices => none(Call::ListDevices),
            Self::DescribeDevice => parse(args).map(Call::DescribeDevice),
            Self::ListFirmware => none(Call::ListFirmware),
            Self::GetSettings => none(Call::GetSettings),
            Self::UpdateSettings => parse(args).map(Call::UpdateSettings),
            Self::StartPairing => parse(args).map(Call::StartPairing),
            Self::CancelPairing => none(Call::CancelPairing),
            Self::PairByCable => parse(args).map(Call::PairByCable),
            Self::SetProperty => parse(args).map(Call::SetProperty),
            Self::SaveRule => parse(args).map(Call::SaveRule),
            Self::RunRule => parse(args).map(Call::RunRule),
            Self::DeleteRule => parse(args).map(Call::DeleteRule),
            Self::RenameNode => parse(args).map(Call::RenameNode),
            Self::RemoveNode => parse(args).map(Call::RemoveNode),
            Self::RenewNodeKey => parse(args).map(Call::RenewNodeKey),
            Self::RebootGateway => none(Call::RebootGateway),
            Self::ResetDevice => parse(args).map(Call::ResetDevice),
            Self::FlashFirmware => parse(args).map(Call::FlashFirmware),
            Self::NodeShell => parse(args).map(Call::NodeShell),
            Self::MqttPublish => parse(args).map(Call::MqttPublish),
        }
    }
}

/// A tool with its arguments, ready to run.
#[derive(Debug)]
enum Call {
    GetAppStatus,
    GetGateway,
    ListNodes,
    GetNode(NodeArgs),
    GetHistory(HistoryArgs),
    ListRules,
    GetMqttLog(MqttLogArgs),
    GetGatewayLog(GatewayLogArgs),
    ListDevices,
    DescribeDevice(PortArgs),
    ListFirmware,
    GetSettings,
    UpdateSettings(UpdateSettingsArgs),
    StartPairing(PairingArgs),
    CancelPairing,
    PairByCable(CableArgs),
    SetProperty(SetArgs),
    SaveRule(SaveRuleArgs),
    RunRule(RuleArgs),
    DeleteRule(RuleArgs),
    RenameNode(RenameArgs),
    RemoveNode(NodeArgs),
    RenewNodeKey(NodeArgs),
    RebootGateway,
    ResetDevice(PortArgs),
    FlashFirmware(FlashArgs),
    NodeShell(ShellArgs),
    MqttPublish(PublishArgs),
}

impl Call {
    fn run(self, handle: &ServiceHandle) -> Result<Value, ToolError> {
        let state = handle.state();
        match self {
            Self::GetAppStatus => Ok(views::app_status(state, &state.snapshot())),
            Self::GetGateway => Ok(views::gateway(&state.snapshot())),
            Self::ListNodes => {
                let nodes = state.nodes();
                let now = now_s();
                Ok(json!({
                    "count": nodes.len(),
                    "nodes": nodes.iter().map(|n| views::node_summary(n, now)).collect::<Vec<_>>(),
                }))
            }
            Self::GetNode(args) => {
                let s = state.snapshot();
                let node = find_node(&s.nodes, &args.node)?;
                let mut out = views::node_detail(node, now_s());
                out["recent_shell"] = json!(handle.recent_shell(node.addr_num, RECENT_SHELL));
                Ok(out)
            }
            Self::GetHistory(args) => get_history(handle, &args),
            Self::ListRules => Ok(views::rules(&state.snapshot(), &state.rule_log(None))),
            Self::GetMqttLog(args) => {
                let after = MQTT_LOG_AFTER.get(args.after)?;
                let limit = MQTT_LOG_LIMIT.get(args.limit)? as usize;
                let filter = views::TopicFilter {
                    topic: args.topic.unwrap_or_default(),
                    exclude: args.exclude.filter(|x| !x.is_empty()),
                };
                Ok(views::mqtt_page(
                    &state.mqtt_log(after),
                    after.is_some(),
                    &filter,
                    limit,
                ))
            }
            Self::GetGatewayLog(args) => {
                let limit = GATEWAY_LOG_LIMIT.get(args.limit)? as usize;
                Ok(json!({ "lines": state.gateway_log(limit) }))
            }
            Self::ListDevices => match handle.list_devices() {
                Ok(devices) => Ok(json!({ "devices": devices })),
                Err(Error::Device(devices::DeviceError::Simulated)) => Ok(json!({
                    "devices": [],
                    "note": "The network is simulated: the app leaves the boards on USB alone, and its \
                        gateway has no USB port.",
                })),
                Err(e) => Err(e.into()),
            },
            Self::DescribeDevice(args) => Ok(views::described(&handle.describe_device(&args.port)?)),
            Self::ListFirmware => {
                let dir = state.firmware_dir.as_deref().ok_or(ToolError::NoFirmware)?;
                let images: Vec<Value> = devices::images(dir).iter().map(views::firmware_image).collect();
                Ok(json!({ "folder": dir.display().to_string(), "images": images }))
            }
            Self::GetSettings => Ok(json!({
                "settings": settings::masked(&state.settings()),
                "changeable": settings::CHANGEABLE,
            })),
            Self::UpdateSettings(args) => match update_settings(handle, &args.changes) {
                // The user saved meanwhile: merged again over theirs, once, never put back.
                Err(ToolError::Service(Error::SettingsChanged)) => update_settings(handle, &args.changes),
                done => done,
            },
            Self::StartPairing(args) => start_pairing(handle, args),
            Self::CancelPairing => {
                let open = state.snapshot().pairing.is_some_and(|p| p.is_open());
                if !open {
                    return Ok(json!({ "cancelled": false, "note": "No pairing window was open." }));
                }
                handle.ask_gateway(Request::PairingCancel)?;
                Ok(json!({ "cancelled": true }))
            }
            Self::PairByCable(args) => {
                let addr = handle.pair_by_cable(&args.port, args.name.as_deref().unwrap_or(""))?;
                Ok(json!({ "paired": addr }))
            }
            Self::SetProperty(args) => {
                let s = state.snapshot();
                let node = find_node(&s.nodes, &args.node)?;
                let wait = SET_WAIT.get(args.wait_s)?.map(Duration::from_secs);
                let outcome = handle.set_property(node.addr_num, &args.property, args.value, wait)?;
                Ok(views::set(node, &args.property, &outcome))
            }
            Self::SaveRule(args) => {
                let kept = handle.save_rule(args.rule()?)?;
                Ok(json!({ "saved": kept }))
            }
            Self::RunRule(args) => {
                handle.run_rule(&args.id)?;
                Ok(json!({ "ran": args.id }))
            }
            Self::DeleteRule(args) => {
                handle.delete_rule(&args.id)?;
                Ok(json!({ "deleted": args.id }))
            }
            Self::RenameNode(args) => {
                let s = state.snapshot();
                let node = find_node(&s.nodes, &args.node)?;
                let name = args.name.trim().to_string();
                handle.ask_gateway(Request::NodeRename {
                    addr: node.node.addr.clone(),
                    name: name.clone(),
                })?;
                // The gateway took it; the node's topic with the new name follows a moment
                // later. Answered once the app shows it, so the next read has it.
                let shown = || {
                    state.stopped()
                        || state
                            .snapshot()
                            .nodes
                            .get(&node.addr_num)
                            .is_some_and(|n| n.node.name == name)
                };
                let deadline = Instant::now() + RENAME_SHOWN;
                while !shown() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(json!({ "addr": node.node.addr, "name": name }))
            }
            Self::RemoveNode(args) => {
                let s = state.snapshot();
                let node = find_node(&s.nodes, &args.node)?;
                handle.ask_gateway(Request::NodeRemove {
                    addr: node.node.addr.clone(),
                })?;
                Ok(json!({ "removed": node.node.addr, "name": node.node.name }))
            }
            Self::RenewNodeKey(args) => {
                let s = state.snapshot();
                let node = find_node(&s.nodes, &args.node)?;
                handle.ask_gateway(Request::NodeKeyRenew {
                    addr: node.node.addr.clone(),
                })?;
                Ok(json!({ "renewing": node.node.addr, "name": node.node.name }))
            }
            Self::RebootGateway => {
                handle.ask_gateway(Request::Reboot)?;
                Ok(json!({
                    "rebooting": true,
                    "note": "get_gateway shows the dongle back within about 5 s, with a new session.",
                }))
            }
            Self::ResetDevice(args) => {
                handle.reset_device(&args.port)?;
                Ok(json!({ "reset": args.port }))
            }
            Self::FlashFirmware(args) => {
                let dir = state.firmware_dir.as_deref().ok_or(ToolError::NoFirmware)?;
                let image = devices::load_image(dir, &args.image)?;
                let port = handle.flash_device(&args.port, &image, &mut |_| {})?;
                Ok(json!({ "flashed": image.name(), "port": port, "bytes": image.data().len() }))
            }
            Self::NodeShell(args) => {
                let line = args.line.trim();
                if line.is_empty() {
                    return Err(ToolError::Argument("the line is empty".into()));
                }
                let s = state.snapshot();
                let node = find_node(&s.nodes, &args.node)?;
                let wait_s = SHELL_WAIT.get(args.wait_s)?;
                match handle.node_shell(node.addr_num, line, Duration::from_secs(wait_s))? {
                    ShellLine::Answered(answer) => Ok(views::shell(node, line, &answer)),
                    ShellLine::Pending { id } => Ok(views::shell_pending(node, line, &id, wait_s)),
                }
            }
            Self::MqttPublish(args) => {
                let qos = QOS.get(args.qos)? as u8;
                let retain = args.retain.unwrap_or(false);
                handle.publish(&args.topic, args.payload.into_bytes(), qos, retain)?;
                Ok(json!({ "published": args.topic }))
            }
        }
    }
}

/// Merge `changes` over the settings as they are and save them over those, through the handle as
/// the app's Settings page saves (its check, its validation, its observer); refused with
/// `settings_changed` when they changed between the read and the save.
fn update_settings(handle: &ServiceHandle, changes: &Map<String, Value>) -> Result<Value, ToolError> {
    let base = handle.state().settings();
    let (wanted, changed) = settings::merged(&base, changes)?;
    if changed.is_empty() {
        return Ok(json!({
            "changed": [],
            "note": "Nothing differs from the current settings.",
        }));
    }
    handle.save_settings_over(&base, wanted.clone())?;
    Ok(settings::updated(&changed, &wanted, &handle.state().settings()))
}

/// What a property was, or when an event came, over the last hours.
fn get_history(handle: &ServiceHandle, args: &HistoryArgs) -> Result<Value, ToolError> {
    let s = handle.state().snapshot();
    let node = find_node(&s.nodes, &args.node)?;
    let prop = if args.property == radio::SIGNAL {
        &radio::HEARD
    } else {
        let table = node.node.known_table().ok_or(Error::KindUnknown(node.addr_num))?;
        (table.prop_named(&args.property)).ok_or_else(|| Error::NoSuchProperty {
            kind: table.name,
            property: args.property.clone(),
        })?
    };
    let to_ts = now_s();
    let from_ts = to_ts.saturating_sub(HISTORY_HOURS.get(args.hours)? * 3600);
    let points = HISTORY_POINTS.get(args.points)? as u32;
    if prop.access == Access::Event {
        let events = handle.history_events(EventsQuery {
            addrs: Some(vec![node.addr_num]),
            prop: Some(prop.name.to_string()),
            from_ts: Some(from_ts),
            limit: points,
            ..EventsQuery::default()
        })?;
        return Ok(views::events(node, prop, &events));
    }
    let series = Series {
        addr: node.addr_num,
        prop: prop.name.to_string(),
    };
    let values = handle.history(ValuesQuery {
        series: vec![series],
        from_ts,
        to_ts,
        points,
    })?;
    Ok(views::history(node, prop, &values))
}

/// Open a pairing window. The gateway answers only when the window resolves, so the call waits
/// on a thread of its own and the tool answers once the window is open, or with the gateway's
/// refusal (or a node that joined) when that comes first, within [`PAIRING_EARLY`]. The thread is the call's: it holds a handle, which keeps
/// nothing running, and ends with the gateway's answer, at the latest the window plus its
/// margin after it began, or at once with `Stopped` when the service stops.
fn start_pairing(handle: &ServiceHandle, args: PairingArgs) -> Result<Value, ToolError> {
    if let Some(pairing) = handle.state().snapshot().pairing
        && pairing.is_open()
    {
        return Err(ToolError::PairingOpen {
            remaining_s: pairing.remaining.unwrap_or(0),
        });
    }
    let window_s = PAIRING_WINDOW.get(args.window_s)?;
    let request = Request::PairingOpen {
        window: u16::try_from(window_s).ok(),
    };
    let (tx, rx) = mpsc::channel();
    let waiting = handle.clone();
    std::thread::Builder::new()
        .name("mcp-pairing".into())
        .spawn(move || {
            let answer = waiting.ask_gateway(request);
            match &answer {
                Ok(data) => tracing::info!("MCP pairing window closed: {data}"),
                Err(e) => tracing::warn!("MCP pairing window: {e}"),
            }
            let _ = tx.send(answer);
        })
        .map_err(|e| ToolError::NoThread(e.to_string()))?;
    // Answered as soon as the gateway says the window is open (no window was open before, so
    // an open one is this one), or refuses it.
    let deadline = Instant::now() + PAIRING_EARLY;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(answer) => return Ok(views::pairing_outcome(&answer?)),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Stopped.into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let pairing = handle.state().snapshot().pairing;
                let open = pairing.as_ref().is_some_and(payload::Pairing::is_open);
                if open || Instant::now() >= deadline {
                    return Ok(views::pairing_open(window_s, handle.state().simulated));
                }
            }
        }
    }
}

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn a_tool_says_what_it_does_to_the_world() {
        for &tool in Tool::ALL {
            let def = tool.def();
            let hints = def.json()["annotations"].clone();
            let read = def.effect == Effect::Read;
            assert_eq!(hints["readOnlyHint"], read, "{}", def.name);
            assert_eq!(hints["openWorldHint"], !read, "{}", def.name);
            // Only what a person can't take back is destructive.
            let destructive = matches!(def.effect, Effect::Control { destructive: true });
            let expected = [
                "delete_rule",
                "remove_node",
                "reboot_gateway",
                "reset_device",
                "flash_firmware",
            ]
            .contains(&def.name);
            assert_eq!(destructive, expected, "{}", def.name);
        }
    }

    #[test]
    fn update_settings_names_every_changeable_setting() {
        let description = Tool::UpdateSettings.def().description;
        for path in settings::CHANGEABLE {
            assert!(description.contains(path), "{path}");
        }
    }

    /// The examples in the description of a rule are rules.
    #[test]
    fn a_rule_is_as_its_description_says() {
        let examples: Vec<&str> = args::RULE.lines().filter(|line| line.starts_with('{')).collect();
        assert!(!examples.is_empty());
        for example in examples {
            let args: SaveRuleArgs =
                parse(&json!({ "rule": serde_json::from_str::<Value>(example).unwrap() })).unwrap();
            assert!(args.rule().unwrap().enabled, "{example}");
        }
        for kind in [
            "event", "becomes", "changes", "silent", "time", "value", "set", "wait", "notify",
        ] {
            assert!(args::RULE.contains(&format!("\"kind\": \"{kind}\"")), "{kind}");
        }
        let wrong: SaveRuleArgs = parse(&json!({ "rule": { "when": "motion" } })).unwrap();
        assert!(
            wrong
                .rule()
                .unwrap_err()
                .to_string()
                .starts_with("invalid arguments")
        );
    }

    #[test]
    fn the_instructions_name_every_control_tool() {
        let text = instructions::instructions();
        for &tool in Tool::ALL {
            let def = tool.def();
            if def.effect != Effect::Read {
                assert!(text.contains(def.name), "{}", def.name);
            }
        }
    }

    #[test]
    fn every_tool_is_listed_once_by_a_name_of_its_own() {
        // Every variant is in ALL by construction (`tools!`); each once, by a name of its own.
        let names: BTreeSet<&str> = Tool::ALL.iter().map(|t| t.def().name).collect();
        assert_eq!(names.len(), Tool::ALL.len(), "a name twice");
        for &tool in Tool::ALL {
            assert_eq!(Tool::named(tool.def().name), Some(tool));
        }
        assert_eq!(Tool::named("no_such_tool"), None);
    }

    /// A value of the type a parameter's schema names.
    fn sample(schema: &Value) -> Value {
        match schema["type"].as_str() {
            Some("string") => json!("x"),
            Some("integer") => schema["minimum"].clone(),
            Some("boolean") => json!(false),
            Some("object") => json!({}),
            _ => json!(true),
        }
    }

    #[test]
    fn every_schema_matches_its_arguments() {
        for &tool in Tool::ALL {
            let def = tool.def();
            let name = def.name;
            let d = def.json();
            assert_eq!(d["name"], name);
            assert!(!def.description.is_empty() && !def.title.is_empty(), "{name}");
            // Every parameter of the schema is taken, every required one is required, nothing
            // else is taken.
            let all: Map<String, Value> = def
                .params
                .iter()
                .map(|p| (p.name.to_string(), sample(&p.schema)))
                .collect();
            assert!(tool.parse(&Value::Object(all.clone())).is_ok(), "{name}: {all:?}");
            for p in def.params.iter().filter(|p| p.required) {
                let mut without = all.clone();
                without.remove(p.name);
                assert!(tool.parse(&Value::Object(without)).is_err(), "{name}: {}", p.name);
            }
            let mut more = all;
            more.insert("unexpected".into(), json!(1));
            assert!(tool.parse(&Value::Object(more)).is_err(), "{name}");
        }
    }
}
