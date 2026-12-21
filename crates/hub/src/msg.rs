//! What the other threads send the hub thread: the supervisor's and the link's reports, and the
//! requests of the service's handle, each with the channel its answer goes back on.

use std::net::SocketAddr;
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::error::{PublishError, RpcError};
use crate::settings::{Applied, Settings};
use crate::state::{BrokerState, GatewayState};

pub(crate) enum HubMsg {
    Gateway(GatewayState),
    Broker(BrokerState),
    GatewayLog(String),
    /// The embedded broker listens there: connect the link.
    BrokerReady(SocketAddr),
    Link {
        generation: u64,
        event: LinkEvent,
    },
    Rpc {
        op: String,
        params: serde_json::Value,
        timeout: Duration,
        reply: Sender<Result<serde_json::Value, RpcError>>,
    },
    Settings {
        settings: Box<Settings>,
        reply: Sender<Result<Applied, String>>,
    },
    /// A message from the MQTT explorer's publish form.
    Publish {
        topic: String,
        payload: Vec<u8>,
        qos: u8,
        retain: bool,
        reply: Sender<Result<(), PublishError>>,
    },
    ClearMqttLog,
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
