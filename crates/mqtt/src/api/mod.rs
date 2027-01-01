//! The gateway's request API, typed: what a client asks on `gateway/cmd` ([`Request`]), what it gets on
//! `gateway/rsp/{id}` ([`Response`] and the types in [`answer`]), and why not ([`Error`], which a remote
//! shell dialog and a rejected set carry too). The bridge, its clients (`tower nodes`, `tower gateway
//! status`), the terminal screen and TOWER Playground all speak it through these types;
//! docs/cli/mqtt-api.md, section 4, is the reference.

pub mod answer;
pub mod error;
pub mod request;

pub use answer::Response;
pub use error::{Error, ErrorCode};
pub use request::{NodeCredentials, NodeKey, Request};
