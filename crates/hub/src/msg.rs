//! What the other threads send the hub thread: the supervisor's and the link's reports, and the
//! requests of the service's handle, each with the channel its answer goes back on.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use tower_host::console::Said;
use tower_mqtt::api::Request;
use tower_rules::{Rule, RuleId};

use crate::console::{Ask, Board, ConsoleState};
use crate::dashboard::Card;
use crate::error::Error;
use crate::flows::{FlowsSaid, FlowsState};
use crate::scenario::SimCmd;
use crate::settings::Settings;
use crate::simulate::SimRequest;
use crate::state::{BrokerState, GatewayState};

/// Where a request's answer goes back: answered once, or dropped with the hub thread.
pub(crate) type Reply<T> = Sender<Result<T, Error>>;

pub(crate) enum HubMsg {
    Gateway(GatewayState),
    Broker(BrokerState),
    GatewayLog(String),
    /// The embedded broker takes clients at `addr`: connect the link, with the login and the prefix it
    /// `started` with (newer settings may have come meanwhile). Said again when a `gateway` runs on it.
    BrokerReady {
        addr: SocketAddr,
        started: Arc<Settings>,
        gateway: bool,
    },
    /// What the last `BrokerReady` said no longer holds: the gateway stopped, or the broker.
    BrokerLeft,
    Link {
        generation: u64,
        event: LinkEvent,
    },
    /// One request to the gateway; the answer is its `result`.
    AskGateway {
        request: Request,
        reply: Reply<serde_json::Value>,
    },
    /// New settings; with a `base`, only while the settings are still that one.
    SaveSettings {
        settings: Box<Settings>,
        base: Option<Arc<Settings>>,
        reply: Reply<()>,
    },
    /// A message from the MQTT explorer's publish form.
    Publish {
        topic: String,
        payload: Vec<u8>,
        qos: u8,
        retain: bool,
        reply: Reply<()>,
    },
    SimReady(Sender<SimRequest>),
    Simulate {
        cmd: SimCmd,
        reply: Reply<serde_json::Value>,
    },
    /// Empty the MQTT explorer's feed; answered when it is empty.
    ClearMqttLog {
        reply: Reply<()>,
    },
    /// Open the console on a board, in place of the one that was open.
    OpenConsole {
        board: Board,
        reply: Reply<()>,
    },
    CloseConsole {
        reply: Reply<()>,
    },
    AskConsole(Ask),
    /// Empty the console's lines; answered when they are gone.
    ClearConsole {
        reply: Reply<()>,
    },
    /// The open console's news, each line with its time.
    ConsoleSaid {
        generation: u64,
        state: ConsoleState,
        said: Vec<(u64, Said)>,
    },
    /// Node-RED's state, and its new log lines.
    Flows(FlowsState),
    FlowsLog(Vec<(u64, FlowsSaid)>),
    /// The address that opens the editor in the browser, once.
    OpenFlows {
        reply: Reply<String>,
    },
    /// Start Node-RED again.
    RestartFlows {
        reply: Reply<()>,
    },
    /// Keep a rule: a new one (without an id) at the end of the list, another in its place.
    SaveRule {
        rule: Box<Rule>,
        reply: Reply<Rule>,
    },
    DeleteRule {
        id: RuleId,
        reply: Reply<()>,
    },
    /// Do what a rule does, now.
    RunRule {
        id: RuleId,
        reply: Reply<()>,
    },
    /// Keep how the Dashboard is arranged.
    SaveCards {
        cards: Vec<Card>,
        reply: Reply<()>,
    },
    Shutdown,
}

/// What a link reports to the hub thread.
pub(crate) enum LinkEvent {
    /// Connected (again) and subscribed: the retained topics follow.
    Up,
    /// The connection failed or dropped (each distinct error once while it stays down).
    Down(String),
    Message {
        topic: String,
        payload: Vec<u8>,
        retained: bool,
        qos: u8,
    },
}
