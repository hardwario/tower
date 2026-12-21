//! The service's local HTTP server (`settings.api`): for now one endpoint, `POST /mcp` (MCP's
//! Streamable HTTP, request and answer only: no event stream). Off by default; on loopback unless
//! `allow_lan`, where every request needs the API token (`security`). The hub thread owns it as a
//! [`Host`], which starts, restarts and stops it as the settings say. The REST API (T46) will join
//! it.

mod security;
mod server;

use std::net::{IpAddr, Ipv4Addr};

use server::Server;

use crate::service::ServiceHandle;
use crate::settings::ApiSettings;
use crate::state::ApiState;

/// The API server as the settings want it. The hub thread owns it as it owns the link: dropped,
/// the server stops (without waiting for a tool call, which may be waiting for the hub thread).
#[derive(Default)]
pub(crate) struct Host {
    server: Option<Server>,
    /// What it was last started with, kept after a failure too, so a port that is taken is tried
    /// again only when where it listens changes.
    listen: Option<Listen>,
}

impl Host {
    /// Start, restart or stop the server as `api` says; `handle` makes the handle a new server
    /// calls the service through. The new state when it changed.
    pub(crate) fn sync(
        &mut self,
        api: &ApiSettings,
        handle: impl FnOnce() -> ServiceHandle,
    ) -> Option<ApiState> {
        let listen = Listen::of(api);
        if self.listen == Some(listen) {
            return None;
        }
        self.listen = Some(listen);
        // The old one first: a new one may want its port.
        self.server = None;
        Some(match listen {
            Listen::Off => ApiState::Off,
            Listen::On { port, reach } => match Server::start(port, reach, handle()) {
                Ok(server) => {
                    let addr = server.addr().to_string();
                    self.server = Some(server);
                    ApiState::Listening { addr }
                }
                Err(e) => {
                    tracing::warn!("the API server cannot listen on port {port}: {e}");
                    ApiState::Error {
                        message: format!("port {port}: {e}"),
                    }
                }
            },
        })
    }
}

/// Where the server listens. The token and "Allow control" are read at every request, so only
/// these restart it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listen {
    Off,
    On { port: u16, reach: Reach },
}

impl Listen {
    fn of(api: &ApiSettings) -> Self {
        match api.enabled {
            false => Self::Off,
            true => Self::On {
                port: api.port,
                reach: Reach::of(api.allow_lan),
            },
        }
    }
}

/// Who can reach the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// This computer only.
    Loopback,
    /// The local network too: every request needs the token.
    Lan,
}

impl Reach {
    pub(crate) fn of(allow_lan: bool) -> Self {
        if allow_lan { Self::Lan } else { Self::Loopback }
    }

    fn ip(self) -> IpAddr {
        IpAddr::V4(match self {
            Self::Loopback => Ipv4Addr::LOCALHOST,
            Self::Lan => Ipv4Addr::UNSPECIFIED,
        })
    }
}
