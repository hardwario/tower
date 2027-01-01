//! The host MQTT bridge of a TOWER radio network, shared by the `tower` CLI and TOWER
//! Playground: the sans-IO bridge engine (`engine`), the threads around it (`serial`, `mqtt`),
//! the embedded rumqttd broker with its TLS front end (`tls_front`, feature `embedded-broker`),
//! the topics and payloads of the MQTT API (`topics`, `payload`; docs/cli/mqtt-api.md, held
//! against the engine by its contract test), the property tables it reads the nodes by (`tables`), the cable-pairing worker (`pair`), the RPC client
//! of `tower nodes` / `tower net` (`client`), and [`gateway::Gateway::start`], which puts the
//! bridge together.
//!
//! A library never prints: its notices are `tracing` events (the CLI shows them as `[tower]
//! <message>`, the app logs them).

pub mod client;
pub mod engine;
pub mod gateway;
pub mod mqtt;
pub mod pair;
pub mod payload;
pub mod serial;
pub mod tables;
pub mod tls;
#[cfg(feature = "embedded-broker")]
pub mod tls_front;
pub mod topics;
