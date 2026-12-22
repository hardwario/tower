//! The server: axum on a tokio runtime of its own thread. Only accepting connections and reading
//! requests is async; a tool call is the service's blocking code, run on the runtime's blocking
//! pool (`spawn_blocking`), so a flash or a pairing holds no connection's task.
//!
//! The hub thread owns the server and drops it there (a settings change, the thread's end), while
//! a tool call may be waiting for that very thread: so dropping a server never waits for a tool
//! call. It stops accepting, gives the requests in flight [`STOP_WITHIN`] to be answered (a call
//! the stop itself answered, `Stopped`, reaches its client) and returns; a call still running on
//! the blocking pool then finishes on its own, and its answer goes nowhere.

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Reach;
use super::security;
use crate::mcp::tools::HubTools;
use crate::mcp::{self, ErrorCode, McpError, McpHeader, McpServer, Reply};
use crate::service::ServiceHandle;

/// The largest request body: a JSON-RPC message is small; an MQTT payload of `mqtt_publish` is at
/// most 64 KiB (`tower_mqtt::mqtt::MAX_PAYLOAD`), escaped in JSON.
const BODY_LIMIT: usize = 256 * 1024;
/// Calls in one JSON-RPC batch (the older protocol versions): each may wait for the gateway.
const MAX_BATCH: usize = 32;
/// How long a stopped server lets the requests in flight be answered.
const STOP_WITHIN: Duration = Duration::from_millis(500);

/// The API token in force now, read at every request (a settings change applies at once).
type Token = Arc<dyn Fn() -> String + Send + Sync>;

/// A running server; dropping it stops it, within [`STOP_WITHIN`] and a little.
pub(crate) struct Server {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct Ctx {
    mcp: Arc<McpServer>,
    token: Token,
    reach: Reach,
}

impl Server {
    /// Serve the service's tools on `port` (the port taken is the error), on a thread of its own.
    pub(crate) fn start(port: u16, reach: Reach, handle: ServiceHandle) -> std::io::Result<Self> {
        let tokens = handle.clone();
        let token: Token = Arc::new(move || tokens.state().settings().api.token.clone());
        Self::serve(
            port,
            reach,
            McpServer::new(Box::new(HubTools::new(handle))),
            token,
        )
    }

    fn serve(port: u16, reach: Reach, mcp: McpServer, token: Token) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind(SocketAddr::new(reach.ip(), port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = Ctx {
            mcp: Arc::new(mcp),
            token,
            reach,
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("hub-api".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let listener = match tokio::net::TcpListener::from_std(listener) {
                        Ok(listener) => listener,
                        Err(e) => {
                            tracing::warn!("the API server cannot listen: {e}");
                            return;
                        }
                    };
                    // The stop begins a graceful shutdown (no new connection, no new request on an
                    // open one), which has `STOP_WITHIN` to end.
                    let (begun, stopping) = oneshot::channel::<()>();
                    let signal = async move {
                        let _ = stopped.await;
                        let _ = begun.send(());
                    };
                    let serve = axum::serve(listener, router(ctx)).with_graceful_shutdown(signal);
                    let deadline = async move {
                        let _ = stopping.await;
                        tokio::time::sleep(STOP_WITHIN).await;
                    };
                    tokio::select! {
                        served = serve.into_future() => if let Err(e) = served {
                            tracing::warn!("the API server stopped: {e}");
                        },
                        () = deadline => {}
                    }
                });
                // What is left (a connection still waiting for a tool call) ends with the runtime;
                // a call running on the blocking pool is not waited for.
                runtime.shutdown_background();
            })?;
        tracing::info!("API server on http://{addr}/mcp");
        Ok(Self {
            addr,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Waited for, so the port is free for a server started next on it; bounded by the
        // runtime's shutdown, never by a tool call.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn router(ctx: Ctx) -> Router {
    Router::new()
        .route("/mcp", post(mcp_post).get(not_allowed).delete(not_allowed))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(ctx)
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not found")
}

/// No event stream: this server sends nothing of its own accord.
async fn not_allowed(State(ctx): State<Ctx>, headers: HeaderMap) -> Response {
    if let Some(denied) = deny(&ctx, &headers) {
        return denied;
    }
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

/// The access policy, with the token in force now (`settings.api.token`). A request refused for
/// its token is told how to authenticate (RFC 9110: a 401 names its scheme).
fn deny(ctx: &Ctx, headers: &HeaderMap) -> Option<Response> {
    let denial = security::check(headers, &(ctx.token)(), ctx.reach).err()?;
    let mut refused = error(denial.status(), denial.message());
    if denial.status() == StatusCode::UNAUTHORIZED {
        refused
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    Some(refused)
}

fn rpc_error(status: StatusCode, id: Value, err: &McpError) -> Response {
    (status, Json(mcp::error_response(id, err))).into_response()
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        match self {
            Self::Accepted => StatusCode::ACCEPTED.into_response(),
            Self::Answer { status, body } => (status, Json(body)).into_response(),
        }
    }
}

async fn mcp_post(State(ctx): State<Ctx>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(denied) = deny(&ctx, &headers) {
        return denied;
    }
    let header = |h: McpHeader| {
        headers
            .get(h.name())
            .and_then(|v| v.to_str().ok())
            .map(String::from)
    };
    match serde_json::from_slice(&body) {
        Ok(Value::Array(batch)) => post_batch(ctx.mcp, batch, header).await,
        Ok(msg) => post_one(ctx.mcp, msg, header).await,
        Err(e) => {
            let err = McpError::new(ErrorCode::ParseError, format!("parse error: {e}"));
            rpc_error(StatusCode::BAD_REQUEST, Value::Null, &err)
        }
    }
}

async fn post_one(
    server: Arc<McpServer>,
    msg: Value,
    header: impl Fn(McpHeader) -> Option<String>,
) -> Response {
    if let Err(e) = mcp::validate_http_headers(&msg, header) {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        return rpc_error(StatusCode::BAD_REQUEST, id, &e);
    }
    match tokio::task::spawn_blocking(move || server.handle(&msg)).await {
        Ok(reply) => reply.into_response(),
        Err(e) => panicked(&e),
    }
}

/// A batch (the older protocol versions): one answer holding every request's answer.
async fn post_batch(
    server: Arc<McpServer>,
    batch: Vec<Value>,
    header: impl Fn(McpHeader) -> Option<String>,
) -> Response {
    let invalid = |why: &str| {
        let err = McpError::new(ErrorCode::InvalidRequest, why);
        rpc_error(StatusCode::BAD_REQUEST, Value::Null, &err)
    };
    if batch.is_empty() {
        return invalid("empty batch");
    }
    if batch.len() > MAX_BATCH {
        return invalid("batch too long");
    }
    if let Err(e) = batch
        .iter()
        .try_for_each(|m| mcp::validate_http_headers(m, &header))
    {
        return rpc_error(StatusCode::BAD_REQUEST, Value::Null, &e);
    }
    let answers = tokio::task::spawn_blocking(move || {
        batch
            .iter()
            .filter_map(|m| server.handle(m).into_body())
            .collect::<Vec<_>>()
    });
    match answers.await {
        Ok(answers) if answers.is_empty() => Reply::Accepted.into_response(),
        Ok(answers) => Json(Value::Array(answers)).into_response(),
        Err(e) => panicked(&e),
    }
}

/// A call that panicked on the blocking pool.
fn panicked(e: &tokio::task::JoinError) -> Response {
    let err = McpError::new(ErrorCode::InternalError, e.to_string());
    rpc_error(StatusCode::INTERNAL_SERVER_ERROR, Value::Null, &err)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::{Mutex, mpsc};
    use std::time::Instant;

    use super::*;
    use crate::mcp::{Called, ServerInfo, Tools};

    /// The API token of these servers.
    const TOKEN: &str = "a-token-of-the-server-tests";

    /// One tool, `wait`, which tells it started and then waits as long as its sender lives.
    struct Waits {
        started: mpsc::Sender<()>,
        until: Mutex<mpsc::Receiver<()>>,
    }

    impl Tools for Waits {
        fn info(&self) -> ServerInfo {
            ServerInfo {
                name: "test".into(),
                title: "test".into(),
                version: "0".into(),
            }
        }

        fn instructions(&self) -> String {
            String::new()
        }

        fn list(&self) -> Vec<Value> {
            vec![json!({ "name": "wait" })]
        }

        fn call(&self, _name: &str, _args: &Value) -> Called {
            let _ = self.started.send(());
            let _ = self.until.lock().unwrap().recv();
            Called::Failed("stopped".into())
        }
    }

    /// A server whose `wait` tool runs, called by a client on a thread of its own (which gets
    /// the raw answer, empty when the connection closed without one); the tool waits until the
    /// sender returned is dropped.
    fn waiting_call() -> (Server, std::thread::JoinHandle<String>, mpsc::Sender<()>) {
        let (started, call_started) = mpsc::channel();
        let (release, until) = mpsc::channel::<()>();
        let tools = Waits {
            started,
            until: Mutex::new(until),
        };
        let server = Server::serve(
            0,
            Reach::Loopback,
            McpServer::new(Box::new(tools)),
            Arc::new(|| TOKEN.to_string()),
        )
        .unwrap();
        let port = server.addr().port();
        let client = std::thread::spawn(move || {
            let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"wait"}}"#;
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n\
                 {body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).unwrap();
            let mut answer = String::new();
            let _ = stream.read_to_string(&mut answer);
            answer
        });
        call_started
            .recv_timeout(Duration::from_secs(10))
            .expect("the call started");
        (server, client, release)
    }

    #[test]
    fn a_server_stops_without_waiting_for_a_tool_call() {
        let (server, client, release) = waiting_call();
        let port = server.addr().port();
        // The call waits (for the hub thread, in the service); the stop does not wait for it.
        let dropped = Instant::now();
        drop(server);
        let took = dropped.elapsed();
        assert!(
            took >= STOP_WITHIN && took < STOP_WITHIN + Duration::from_secs(1),
            "{took:?}"
        );
        // The port is free, and the client's connection ended without an answer.
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
        assert_eq!(client.join().unwrap(), "");
        drop(release);
    }

    #[test]
    fn an_answer_given_at_the_stop_reaches_its_client() {
        let (server, client, release) = waiting_call();
        // The stop answers the call soon after the server began to stop (as the hub thread's end
        // answers a call waiting for it): the answer gets out, and the stop ends with it.
        let answers = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(release);
        });
        let dropped = Instant::now();
        drop(server);
        assert!(dropped.elapsed() < STOP_WITHIN, "{:?}", dropped.elapsed());
        answers.join().unwrap();
        let answer = client.join().unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains(r#""isError":true"#), "{answer}");
    }
}
