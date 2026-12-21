//! The headless service of TOWER's host side (`tower-hub`): what TOWER Playground runs behind its
//! window, and later the CLI headless (D26). It supervises the local gateway (a Radio Dongle on
//! this computer, with the embedded MQTT broker) or reaches a remote one, reads the radio network
//! through the MQTT API as a client, keeps the settings and holds the data folder's lock.
//!
//! ```text
//!  supervisor ─┐ (local mode: the start, a refusal,    ┌── ServiceState (an RwLock snapshot)
//!  link ───────┼─▶ HubMsg ─▶ hub thread (the writer) ──┼── Observer (the app's window events)
//!  Service ────┘   the device's log; the MQTT tree)    └── RPC answers
//! ```
//!
//! The work: TASKS.md (T40 onwards). A library: it never prints, its notices are `tracing`
//! events.

pub mod devices;
mod error;
mod gateway_op;
mod hub;
mod link;
pub mod lock;
pub mod mqtt_log;
mod msg;
pub mod observer;
mod ports;
mod service;
pub mod settings;
pub mod simulate;
pub mod state;
mod supervisor;

pub use error::{PublishError, RpcError};
pub use gateway_op::{GatewayOp, PairingWindow};
pub use lock::{Holder, InstanceLock};
pub use mqtt_log::{Direction, MqttMessage};
pub use observer::{Observer, Silent};
pub use service::{Service, ServiceConfig, ServiceHandle, StartError};
pub use settings::{Applied, Settings};
pub use state::ServiceState;
pub use tower_host::paths::{DIR_ENV, Paths};
/// The MQTT API's payloads, which the state and the Observer carry.
pub use tower_mqtt::payload;
