//! The headless service of TOWER's host side (`tower-hub`): what TOWER Playground runs behind its
//! window, and later the CLI headless (D26). It supervises the local gateway (a Radio Dongle on
//! this computer, with the embedded MQTT broker) or reaches a remote one, reads the radio network
//! through the MQTT API as a client, keeps the settings and holds the data folder's lock.
//!
//! ```text
//!  a front end: the app's commands, an MCP server       Service: the owner of the run
//!        │ ServiceHandle (Clone): state() reads,        (start, handle, shutdown, drop)
//!        │ every other call is Result<_, Error>                 │
//!        ▼                                                      ▼
//!  ask: a HubMsg with its reply channel               HubMsg::Shutdown
//!        │                                                      │
//!        ▼                                                      ▼
//!  ┌───────────────────────── the hub thread ─────────────────────────┐
//!  │ the state's only writer; owns the data folder's lock, the link,   ├─▶ ServiceState
//!  │ the API server and every answer still owed; starts and ends the   ├─▶ Observer
//!  │ three below                                                       │
//!  └────────▲───────────────────────────────▲─────────────────┬────────┘
//!           │ HubMsg                        │ HubMsg          │ a ServiceHandle
//!  supervisor (the gateway's start,     link (the MQTT tree,  api: POST /mcp, the MCP
//!  its stop, a refusal, its log)        read as any client)   tools as a front end
//! ```
//!
//! # Two rules
//!
//! - **One path.** A front end reaches the running service only through a [`ServiceHandle`].
//!   Every call that needs the hub thread goes through the handle's one private `ask`, and the
//!   gateway is asked only with a [`Request`], which alone knows its wire form and its
//!   answer time.
//! - **One error.** Every call of the handle answers `Result<_, Error>` ([`Error`]), each
//!   failure with its `code()`. A stopped service answers [`Error::Stopped`] from every call.
//!
//! # Modules
//!
//! - `service`: [`Service`], and [`ServiceHandle`] with every one of its methods, the device
//!   actions too.
//! - `hub`: the hub thread; `msg`: what the other threads send it; `supervisor` and `link`: the
//!   two threads it starts.
//! - `state` and `observer`: what the service knows, and how a front end hears about it.
//! - `error`: why a call failed.
//! - `shell` and `property`: a line of a node's remote shell and a property set, the calls of the
//!   handle that wait for a node: they publish through the hub thread and read the answer from
//!   the MQTT feed on the caller's thread, so the hub thread owes nothing for them; what can be
//!   set, how a value is read, what confirms a set.
//! - `devices`: the boards on USB and the firmware images (nothing of the service);
//!   `ports`: the ports an action holds; `usb`: the seam between the service and the USB ports,
//!   where the simulated dongle stands in for them.
//! - `console`: a board's log and shell, on a port it gives up to any other action or through the running
//!   gateway.
//! - `flows`: Node-RED, a program of its own for the Flows page, kept running on a thread of its own.
//! - `rules`: the rules file, what can be a rule, and the log of what they did; the hub thread runs the
//!   engine (`tower_rules`).
//! - `history`: what the nodes said, in a file, on a thread of its own, for the charts, the lists, the
//!   export; `radio`: what it keeps of the signals and the noise.
//! - `api`: the local HTTP server (`POST /mcp`, its access policy), which the hub thread owns;
//!   `mcp`: the protocol without I/O, and its tools, which reach the service only through a
//!   [`ServiceHandle`].
//! - `lines`: a log that a front end follows; `files`: how a file of the data folder is written.
//! - `settings`, `lock`, `mqtt_log`, `simulate`: the settings file, the data folder's lock, the
//!   MQTT explorer's feed, the simulated gateway; `scenario`: what the simulated gateway plays,
//!   read from a file.
//!
//! # Who owns what, and for how long
//!
//! - [`Service`] owns the run: the hub thread's join handle. [`Service::shutdown`] stops the
//!   service and waits for the thread; dropping the `Service` stops it without waiting.
//! - [`ServiceHandle`] holds the state and a sender to the hub thread. It keeps nothing running
//!   and holds no lock, so it may outlive its service: its reads give the last state, its
//!   requests answer [`Error::Stopped`].
//! - **The hub thread** is the state's only writer. It owns the data folder's lock, so the
//!   folder is held exactly as long as something may write into it and is free once the thread
//!   ended. It owns the link (dropped, a link stops), the answers still owed and the API server
//!   (started, restarted and stopped as the settings say; its stop never waits for a tool call).
//!   Each request is answered once, by its answer, its timeout or the lost link; one that is
//!   still queued or waiting when the thread ends is dropped with it, which its caller reads as
//!   `Stopped`, and the server is dropped after them, so a tool call's `Stopped` still reaches
//!   its client. So no caller waits forever, after a panic of the hub thread either.
//! - **A call that waits for a node** (a shell line, a set's confirmation) owes the hub thread
//!   nothing: it publishes through it and reads the answer from the MQTT feed on the caller's
//!   thread, until the answer, its bounded wait or the stop flag.
//! - **The supervisor and the link** hold a sender to the hub thread and a stop flag, never the
//!   state. The hub thread starts them, so a service that failed to start left none running. The
//!   supervisor lives as long as the service and owns the gateway and the embedded broker: it stops
//!   the gateway and starts it again when the hub thread sends it new settings. A link lives from
//!   the gateway's start to its stop.
//! - **One stop flag**, in the state ([`ServiceState::stopped`]), set by a guard when the hub
//!   thread ends, however it ends. It ends the supervisor and makes a device action refuse; an
//!   action already running finishes.
//! - **The [`Observer`]** is called on the hub thread: a callback returns soon and never calls a
//!   request of the handle, which would wait for the thread it runs on.
//!
//! The work: TASKS.md (T40 onwards). A library: it never prints, its notices are `tracing`
//! events.

mod api;
pub mod console;
pub mod dashboard;
pub mod devices;
mod error;
mod files;
pub mod flows;
pub mod history;
mod hub;
pub mod lines;
mod link;
pub mod lock;
mod mcp;
pub mod mqtt_log;
mod msg;
pub mod observer;
mod past;
mod ports;
mod property;
pub mod radio;
pub mod rules;
mod said;
pub mod scenario;
mod service;
pub mod settings;
mod shell;
pub mod simulate;
pub mod state;
mod supervisor;
mod usb;

pub use error::Error;
pub use flows::FlowsConfig;
pub use lock::{Holder, InstanceLock};
pub use mqtt_log::{Direction, MqttMessage};
pub use observer::{Observer, Silent};
pub use property::{NotSettable, SetOutcome, settable};
pub use service::{Service, ServiceConfig, ServiceHandle, StartError};
pub use settings::Settings;
pub use shell::{ShellAnswer, ShellLine, ShellRecord};
pub use state::ServiceState;
pub use tower_host::paths::{DIR_ENV, Paths};
/// What the gateway is asked for, and why it did not do it (docs/cli/mqtt-api.md, section 4).
pub use tower_mqtt::api::answer::Network;
pub use tower_mqtt::api::{ErrorCode, NodeCredentials, NodeKey, Request};
/// The MQTT API's payloads, which the state and the Observer carry, and the property tables known.
pub use tower_mqtt::{payload, tables};
/// The radio band of a [`Network`].
pub use tower_protocol::mgmt::Band;
