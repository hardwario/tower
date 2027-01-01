//! The host MQTT bridge of a TOWER radio network and its clients, shared by the `tower` CLI and TOWER
//! Playground.
//!
//! - **The MQTT API** ([docs/cli/mqtt-api.md]): its `topics`, its `payload`s, its requests, answers and
//!   errors (`api`), and the property `tables` the nodes are read by. Its contract test holds the page
//!   against the engine.
//! - **The bridge**: [`bridge::Bridge::start`] puts it together from the sans-IO `engine`, the threads
//!   around it (`serial`, `link` with its `publisher`) and the embedded rmqtt with its TLS front end
//!   (`broker`).
//! - **Its clients**: the `client` session of `tower nodes`, and cable pairing (`pair`).
//! - What both sides share: how a connection is configured (`config`, `login`, `tls`), and who is on a
//!   serial port (`probe`).
//!
//! A library never prints and never names a command line flag: its notices are `tracing` events (the CLI
//! shows them as `[tower] <message>`, the app logs them), its failures typed errors that the front end
//! words its advice for.
//!
//! [docs/cli/mqtt-api.md]: https://github.com/hardwario/tower/blob/main/docs/cli/mqtt-api.md

pub mod api;
pub mod bridge;
pub mod broker;
pub mod client;
pub mod config;
pub mod engine;
pub mod link;
pub mod login;
pub mod pair;
pub mod payload;
pub mod probe;
pub mod publisher;
pub mod serial;
pub mod tables;
pub mod tls;
pub mod topics;
