//! The service's local HTTP server (`settings.api`): for now one endpoint, `POST /mcp` (MCP's
//! Streamable HTTP, request and answer only: no event stream). Off by default, on 127.0.0.1 only,
//! and every request needs the API token (`security`). It speaks plain HTTP, so it stays off the
//! network until it has HTTPS (T46): on a network the token and every answer could be read and
//! changed on the way. The hub thread owns it as a [`Host`], which starts, restarts and stops it as
//! the settings say. The REST API (T46) will join it.

mod security;
mod server;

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
            Listen::On { port } => match Server::start(port, handle()) {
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

/// Whether and where the server listens. The token and "Allow control" are read at every request,
/// so only these restart it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listen {
    Off,
    On { port: u16 },
}

impl Listen {
    fn of(api: &ApiSettings) -> Self {
        match api.enabled {
            false => Self::Off,
            true => Self::On { port: api.port },
        }
    }
}
