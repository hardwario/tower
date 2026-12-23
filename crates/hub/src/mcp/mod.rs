//! MCP (Model Context Protocol): what lets an AI assistant read and drive the network the service
//! sees, as a person does in the app. Lifted from tower-bridge's `api/mcp.rs`.
//!
//! Both eras of the protocol: the stateless one (`2026-07-28`: `_meta` in every request,
//! `server/discover`) and the older `initialize` handshake (`2025-11-25` and before). This module
//! is the JSON-RPC side only, without I/O: [`McpServer::handle`] answers one message, which the
//! HTTP server (`api`) carries. The tools are [`tools`]: a thin layer over the service's own
//! methods, so they check what the app's commands check.

pub(crate) mod tools;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

pub(crate) const MODERN_VERSIONS: &[&str] = &["2026-07-28"];
pub(crate) const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub(crate) const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub(crate) const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub(crate) const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// What the protocol serves: who the server is, and its tools.
pub(crate) trait Tools: Send + Sync {
    /// `serverInfo`: the name, a title for people, the version.
    fn info(&self) -> ServerInfo;
    /// What the model reads first: what the tools reach and how to use them.
    fn instructions(&self) -> String;
    /// The tools a client may use now (`tools/list`).
    fn list(&self) -> Vec<Value>;
    fn call(&self, name: &str, args: &Value) -> Called;
}

/// What became of a tool call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Called {
    /// No such tool for this client. A hidden tool is unknown too, so a client learns nothing
    /// from its name.
    Unknown,
    Done(Value),
    /// The failure a person reads.
    Failed(String),
}

pub(crate) struct ServerInfo {
    pub name: String,
    pub title: String,
    pub version: String,
}

/// The JSON-RPC error codes this server answers with (MCP's own are -32020 and -32022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorCode {
    ParseError = -32700,
    InvalidRequest = -32600,
    MethodNotFound = -32601,
    InvalidParams = -32602,
    InternalError = -32603,
    HeaderMismatch = -32020,
    UnsupportedProtocolVersion = -32022,
}

impl ErrorCode {
    pub(crate) fn code(self) -> i64 {
        self as i64
    }

    /// The older era answers every JSON-RPC error with 200; the stateless one by its kind.
    fn status(self, era: Era) -> StatusCode {
        match (era, self) {
            (Era::Legacy, _) => StatusCode::OK,
            (Era::Modern, Self::MethodNotFound) => StatusCode::NOT_FOUND,
            (Era::Modern, Self::InternalError) => StatusCode::INTERNAL_SERVER_ERROR,
            (Era::Modern, _) => StatusCode::BAD_REQUEST,
        }
    }
}

/// A JSON-RPC error.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct McpError {
    pub code: ErrorCode,
    pub message: String,
    pub data: Option<Value>,
}

impl McpError {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn to_json(&self) -> Value {
        let mut e = json!({ "code": self.code.code(), "message": self.message });
        if let Some(d) = &self.data {
            e["data"] = d.clone();
        }
        e
    }
}

/// The answer to one message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Reply {
    /// A notification or a response: nothing to answer.
    Accepted,
    Answer {
        status: StatusCode,
        body: Value,
    },
}

impl Reply {
    fn error(status: StatusCode, id: Value, err: &McpError) -> Self {
        Self::Answer {
            status,
            body: error_response(id, err),
        }
    }

    /// The body, for a batch's answer.
    pub(crate) fn into_body(self) -> Option<Value> {
        match self {
            Self::Accepted => None,
            Self::Answer { body, .. } => Some(body),
        }
    }
}

pub(crate) fn error_response(id: Value, err: &McpError) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": err.to_json() })
}

/// The methods this server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Initialize,
    Discover,
    Ping,
    ListTools,
    CallTool,
}

impl Method {
    const ALL: [Self; 5] = [
        Self::Initialize,
        Self::Discover,
        Self::Ping,
        Self::ListTools,
        Self::CallTool,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::Discover => "server/discover",
            Self::Ping => "ping",
            Self::ListTools => "tools/list",
            Self::CallTool => "tools/call",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }
}

/// The headers a stateless request repeats its body in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpHeader {
    ProtocolVersion,
    Method,
    Name,
}

impl McpHeader {
    /// As the protocol spells it; header names ignore case.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ProtocolVersion => "MCP-Protocol-Version",
            Self::Method => "Mcp-Method",
            Self::Name => "Mcp-Name",
        }
    }
}

fn server_info(info: &ServerInfo) -> Value {
    json!({ "name": info.name, "title": info.title, "version": info.version })
}

fn all_versions() -> Vec<&'static str> {
    MODERN_VERSIONS.iter().chain(LEGACY_VERSIONS).copied().collect()
}

/// The protocol era of a request, from `params._meta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Era {
    Modern,
    Legacy,
}

fn request_era(params: &Value) -> Result<Era, McpError> {
    let meta = params.get("_meta");
    let Some(version) = meta.and_then(|m| m.get(META_VERSION)).and_then(Value::as_str) else {
        return Ok(Era::Legacy);
    };
    if !MODERN_VERSIONS.contains(&version) {
        return Err(McpError {
            code: ErrorCode::UnsupportedProtocolVersion,
            message: "Unsupported protocol version".into(),
            data: Some(json!({ "supported": all_versions(), "requested": version })),
        });
    }
    if meta.and_then(|m| m.get(META_CLIENT_CAPABILITIES)).is_none() {
        return Err(McpError::new(
            ErrorCode::InvalidParams,
            format!("missing _meta field {META_CLIENT_CAPABILITIES}"),
        ));
    }
    Ok(Era::Modern)
}

pub(crate) struct McpServer {
    tools: Box<dyn Tools>,
}

impl McpServer {
    pub(crate) fn new(tools: Box<dyn Tools>) -> Self {
        Self { tools }
    }

    /// Answer one JSON-RPC message (a request, a notification or a response). A tool call may
    /// block (an RPC to the gateway, a flash): call it off an async runtime's threads.
    pub(crate) fn handle(&self, msg: &Value) -> Reply {
        let invalid = |id: Value, why: &str| {
            let err = McpError::new(ErrorCode::InvalidRequest, why);
            Reply::error(StatusCode::BAD_REQUEST, id, &err)
        };
        let Some(obj) = msg.as_object() else {
            return invalid(Value::Null, "expected a JSON-RPC object");
        };
        let id = obj.get("id").cloned();
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return invalid(id.unwrap_or(Value::Null), "jsonrpc must be \"2.0\"");
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response to a server request; this server sends none.
            return Reply::Accepted;
        };
        let Some(id) = id else {
            // A notification (notifications/initialized) needs no answer.
            return Reply::Accepted;
        };
        // MCP wants a string or an integer; a null id is no request to run.
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return invalid(Value::Null, "id must be a string or an integer");
        }
        let params = obj.get("params").unwrap_or(&Value::Null);
        let era = match request_era(params) {
            Ok(era) => era,
            Err(e) => return Reply::error(StatusCode::BAD_REQUEST, id, &e),
        };
        match self.call(method, params) {
            Ok(mut result) => {
                if era == Era::Modern {
                    self.decorate(&mut result);
                }
                Reply::Answer {
                    status: StatusCode::OK,
                    body: json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                }
            }
            Err(e) => Reply::error(e.code.status(era), id, &e),
        }
    }

    fn decorate(&self, result: &mut Value) {
        let Some(obj) = result.as_object_mut() else {
            return;
        };
        obj.entry("resultType")
            .or_insert_with(|| Value::String("complete".into()));
        let meta = obj.entry("_meta").or_insert_with(|| Value::Object(Map::new()));
        if let Some(meta) = meta.as_object_mut() {
            meta.entry(META_SERVER_INFO)
                .or_insert_with(|| server_info(&self.tools.info()));
        }
    }

    fn call(&self, method: &str, params: &Value) -> Result<Value, McpError> {
        let Some(known) = Method::named(method) else {
            return Err(McpError::new(
                ErrorCode::MethodNotFound,
                format!("method not found: {method}"),
            ));
        };
        match known {
            Method::Initialize => {
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let version = requested
                    .filter(|v| LEGACY_VERSIONS.contains(v))
                    .unwrap_or(LEGACY_VERSIONS[0]);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": server_info(&self.tools.info()),
                    "instructions": self.tools.instructions(),
                }))
            }
            Method::Discover => Ok(json!({
                "resultType": "complete",
                "supportedVersions": all_versions(),
                "capabilities": { "tools": { "listChanged": false } },
                "_meta": { META_SERVER_INFO: server_info(&self.tools.info()) },
                "instructions": self.tools.instructions(),
                // Short: the tool list changes with the "Allow control" setting.
                "ttlMs": 60_000,
                "cacheScope": "private",
            })),
            Method::Ping => Ok(json!({})),
            Method::ListTools => Ok(json!({ "tools": self.tools.list() })),
            Method::CallTool => self.call_tool(params),
        }
    }

    fn call_tool(&self, params: &Value) -> Result<Value, McpError> {
        let invalid = |why: String| McpError::new(ErrorCode::InvalidParams, why);
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("missing tool name".into()))?;
        // No arguments reach the tool as null, which answers `get` as an empty object does.
        let args = match params.get("arguments") {
            None => &Value::Null,
            Some(args) if args.is_object() => args,
            Some(_) => return Err(invalid("arguments must be an object".into())),
        };
        match self.tools.call(name, args) {
            Called::Unknown => Err(invalid(format!("unknown tool: {name}"))),
            Called::Done(data) => Ok(json!({
                "content": [{ "type": "text", "text": data.to_string() }],
                "structuredContent": data,
                "isError": false,
            })),
            Called::Failed(message) => Ok(json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true,
            })),
        }
    }
}

/// Decode an `Mcp-Name` header value, which may use the Base64 form `=?base64?<data>?=` (a name
/// that is not plain ASCII).
fn decode_header_value(v: &str) -> Option<String> {
    match v.strip_prefix("=?base64?").and_then(|s| s.strip_suffix("?=")) {
        Some(b64) => STANDARD.decode(b64).ok().and_then(|b| String::from_utf8(b).ok()),
        None => Some(v.to_string()),
    }
}

/// The Streamable HTTP header rules for one message (the stateless era repeats the version, the
/// method and the tool's name in headers). `header` looks a request header up.
pub(crate) fn validate_http_headers(
    msg: &Value,
    header: impl Fn(McpHeader) -> Option<String>,
) -> Result<(), McpError> {
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return Ok(());
    };
    let params = msg.get("params").unwrap_or(&Value::Null);
    let body_version = params
        .get("_meta")
        .and_then(|m| m.get(META_VERSION))
        .and_then(Value::as_str);
    let header_version = header(McpHeader::ProtocolVersion);
    let Some(body_version) = body_version else {
        if let Some(v) = &header_version
            && MODERN_VERSIONS.contains(&v.as_str())
            && msg.get("id").is_some()
        {
            return Err(McpError::new(
                ErrorCode::InvalidParams,
                format!("missing _meta field {META_VERSION}"),
            ));
        }
        return Ok(());
    };
    let mismatch = |h: McpHeader| {
        McpError::new(
            ErrorCode::HeaderMismatch,
            format!("Header mismatch: {}", h.name()),
        )
    };
    if header_version.as_deref() != Some(body_version) {
        return Err(mismatch(McpHeader::ProtocolVersion));
    }
    if header(McpHeader::Method).as_deref() != Some(method) {
        return Err(mismatch(McpHeader::Method));
    }
    // Of the methods served, only a tool call names something (the spec's prompts/get and
    // resources/read are unknown methods here).
    let named = (Method::named(method) == Some(Method::CallTool)).then(|| params.get("name"));
    if let Some(expected) = named.flatten().and_then(Value::as_str) {
        let got = header(McpHeader::Name).and_then(|v| decode_header_value(&v));
        if got.as_deref() != Some(expected) {
            return Err(mismatch(McpHeader::Name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tools, one of them listed only when control is allowed.
    struct Fake {
        allow_control: bool,
    }

    impl Tools for Fake {
        fn info(&self) -> ServerInfo {
            ServerInfo {
                name: "tower".into(),
                title: "TOWER Playground".into(),
                version: "1.2.0".into(),
            }
        }

        fn instructions(&self) -> String {
            "a test".into()
        }

        fn list(&self) -> Vec<Value> {
            let mut tools = vec![json!({ "name": "read" })];
            if self.allow_control {
                tools.push(json!({ "name": "write" }));
            }
            tools
        }

        fn call(&self, name: &str, args: &Value) -> Called {
            match name {
                "read" if args.get("fail").is_some() => Called::Failed("it failed".into()),
                "read" => Called::Done(json!({ "value": 1 })),
                "write" if self.allow_control => Called::Done(json!({ "done": true })),
                _ => Called::Unknown,
            }
        }
    }

    fn server(allow_control: bool) -> McpServer {
        McpServer::new(Box::new(Fake { allow_control }))
    }

    fn modern_meta() -> Value {
        json!({ META_VERSION: "2026-07-28", META_CLIENT_CAPABILITIES: {} })
    }

    fn status(reply: &Reply) -> u16 {
        match reply {
            Reply::Accepted => StatusCode::ACCEPTED.as_u16(),
            Reply::Answer { status, .. } => status.as_u16(),
        }
    }

    fn body(reply: &Reply) -> &Value {
        match reply {
            Reply::Accepted => &Value::Null,
            Reply::Answer { body, .. } => body,
        }
    }

    fn result(reply: &Reply) -> &Value {
        body(reply).get("result").unwrap_or(&Value::Null)
    }

    fn error_code(reply: &Reply) -> Option<Value> {
        body(reply).get("error").map(|e| e["code"].clone())
    }

    #[test]
    fn legacy_initialize_negotiates_the_version() {
        let s = server(false);
        let r = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}));
        assert_eq!(status(&r), 200);
        assert_eq!(result(&r)["protocolVersion"], "2025-06-18");
        assert_eq!(result(&r)["serverInfo"]["name"], "tower");
        assert_eq!(result(&r)["instructions"], "a test");
        let r = s.handle(
            &json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}),
        );
        assert_eq!(result(&r)["protocolVersion"], LEGACY_VERSIONS[0]);
        assert!(result(&r).get("resultType").is_none());
    }

    #[test]
    fn notifications_and_responses_get_no_answer() {
        let s = server(false);
        assert_eq!(
            s.handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
            Reply::Accepted
        );
        assert_eq!(
            s.handle(&json!({"jsonrpc":"2.0","id":7,"result":{}})),
            Reply::Accepted
        );
    }

    #[test]
    fn malformed_messages() {
        let s = server(false);
        assert_eq!(status(&s.handle(&json!([1]))), 400);
        assert_eq!(
            error_code(&s.handle(&json!({"jsonrpc":"1.0","id":1,"method":"ping"}))),
            Some(json!(ErrorCode::InvalidRequest.code()))
        );
        assert_eq!(
            error_code(&s.handle(&json!({"jsonrpc":"2.0","id":null,"method":"ping"}))),
            Some(json!(ErrorCode::InvalidRequest.code()))
        );
    }

    #[test]
    fn modern_discover_and_decoration() {
        let s = server(false);
        let r = s.handle(
            &json!({"jsonrpc":"2.0","id":"d","method":"server/discover","params":{"_meta": modern_meta()}}),
        );
        assert_eq!(status(&r), 200);
        let res = result(&r);
        assert_eq!(res["resultType"], "complete");
        assert!(
            res["supportedVersions"]
                .as_array()
                .is_some_and(|v| v.contains(&json!("2026-07-28")))
        );
        assert_eq!(res["_meta"][META_SERVER_INFO]["name"], "tower");

        let r = s
            .handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta": modern_meta()}}));
        assert_eq!(result(&r)["resultType"], "complete");
        assert_eq!(result(&r)["_meta"][META_SERVER_INFO]["title"], "TOWER Playground");
    }

    #[test]
    fn modern_version_errors() {
        let s = server(false);
        let r = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list",
            "params":{"_meta":{META_VERSION:"1900-01-01", META_CLIENT_CAPABILITIES:{}}}}));
        assert_eq!(status(&r), 400);
        let err = &body(&r)["error"];
        assert_eq!(err["code"], ErrorCode::UnsupportedProtocolVersion.code());
        assert_eq!(err["data"]["requested"], "1900-01-01");

        let r = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list",
            "params":{"_meta":{META_VERSION:"2026-07-28"}}}));
        assert_eq!(status(&r), 400);
        assert_eq!(error_code(&r), Some(json!(ErrorCode::InvalidParams.code())));
    }

    #[test]
    fn an_unknown_method_answers_by_era() {
        let s = server(false);
        let legacy = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"resources/list"}));
        assert_eq!(status(&legacy), 200);
        let modern = s.handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"resources/list","params":{"_meta": modern_meta()}}),
        );
        assert_eq!(status(&modern), 404);
        assert_eq!(error_code(&modern), Some(json!(ErrorCode::MethodNotFound.code())));
    }

    #[test]
    fn tool_results_and_hidden_tools() {
        let call = |s: &McpServer, name: &str, args: Value| {
            s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name": name, "arguments": args}}))
        };
        let s = server(false);
        let r = call(&s, "read", json!({}));
        assert_eq!(result(&r)["isError"], false);
        assert_eq!(result(&r)["structuredContent"]["value"], 1);
        assert_eq!(result(&r)["content"][0]["text"], r#"{"value":1}"#);
        let r = call(&s, "read", json!({"fail": true}));
        assert_eq!(result(&r)["isError"], true);
        assert_eq!(result(&r)["content"][0]["text"], "it failed");

        // A hidden tool is as unknown as a misspelt one.
        let hidden = call(&s, "write", json!({}));
        let misspelt = call(&s, "wirte", json!({}));
        assert_eq!(error_code(&hidden), Some(json!(ErrorCode::InvalidParams.code())));
        assert_eq!(
            error_code(&misspelt),
            Some(json!(ErrorCode::InvalidParams.code()))
        );
        let listed = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
        assert_eq!(result(&listed)["tools"].as_array().map(Vec::len), Some(1));

        let s = server(true);
        assert_eq!(result(&call(&s, "write", json!({})))["isError"], false);
        assert_eq!(
            error_code(&call(&s, "read", json!([]))),
            Some(json!(ErrorCode::InvalidParams.code())),
            "arguments are an object"
        );
    }

    #[test]
    fn stateless_requests_repeat_themselves_in_headers() {
        let msg = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"read","_meta": modern_meta()}});
        fn headers<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(McpHeader) -> Option<String> + 'a {
            move |h: McpHeader| {
                pairs
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(h.name()))
                    .map(|(_, v)| v.to_string())
            }
        }
        let all = [
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "read"),
        ];
        assert_eq!(validate_http_headers(&msg, headers(&all)), Ok(()));
        // The name may come Base64-encoded ("read").
        let encoded = [
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "=?base64?cmVhZA==?="),
        ];
        assert_eq!(validate_http_headers(&msg, headers(&encoded)), Ok(()));
        let without_name = [
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
        ];
        assert_eq!(
            validate_http_headers(&msg, headers(&without_name)).map_err(|e| e.code),
            Err(ErrorCode::HeaderMismatch)
        );
        // A legacy message needs none.
        let legacy = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        assert_eq!(validate_http_headers(&legacy, headers(&[])), Ok(()));
    }
}
