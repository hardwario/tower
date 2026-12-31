//! What the other threads send the hub thread: the supervisor's and the link's reports, and the
//! requests of the service's handle, each with the channel its answer goes back on.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use crate::error::Error;
use crate::gateway_op::GatewayOp;
use crate::scenario::SimCmd;
use crate::settings::{Applied, Settings};
use crate::simulate::SimRequest;
use crate::state::{BrokerState, GatewayState};

/// Where a request's answer goes back: answered once, or dropped with the hub thread.
pub(crate) type Reply<T> = Sender<Result<T, Error>>;

pub(crate) enum HubMsg {
    Gateway(GatewayState),
    Broker(BrokerState),
    GatewayLog(String),
    /// The gateway runs on the embedded broker at `addr`: connect the link, with the broker login
    /// and the prefix it `started` with (newer settings may have come meanwhile).
    BrokerReady {
        addr: SocketAddr,
        started: Arc<Settings>,
    },
    /// The gateway of the last `BrokerReady` stopped; the broker stays.
    GatewayStopped,
    Link {
        generation: u64,
        event: LinkEvent,
    },
    /// One request to the gateway; the answer is its `data`.
    AskGateway {
        op: GatewayOp,
        reply: Reply<serde_json::Value>,
    },
    /// New settings; with a `base`, only while the settings are still that one.
    SaveSettings {
        settings: Box<Settings>,
        base: Option<Arc<Settings>>,
        reply: Reply<Applied>,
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
