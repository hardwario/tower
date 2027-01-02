//! MQTT topic construction/parsing: the single source of truth for the gateway's
//! topic tree (the public API surface of `tower gateway`). Everything lives under a
//! configurable prefix (default `tower/`); node topics address nodes by **fixed hex
//! addr** (`nodes/0x0000ab12/…`); names are mutable metadata and live only in payloads.
//! The human reference (every topic, payload and RPC op) is `docs/cli/mqtt-api.md`; keep it in step.

use tower_protocol::props::{Access, Prop};

/// Normalize a user-supplied prefix: trailing `/` guaranteed, empty allowed ("" = no
/// prefix). `tower` and `tower/` both become `tower/`.
pub fn normalize_prefix(prefix: &str) -> String {
    let p = prefix.trim_matches('/');
    if p.is_empty() {
        String::new()
    } else {
        format!("{p}/")
    }
}

/// Whether `topic` can be published to: MQTT takes none that is empty, or has a wildcard or a NUL.
pub fn is_publishable(topic: &str) -> bool {
    !topic.is_empty() && !topic.contains(['+', '#', '\0'])
}

/// Refuse a prefix that cannot form valid topics, and a `$` at its head, which marks a broker's own
/// topics (no `#` subscription sees them).
pub fn check_prefix(prefix: &str) -> Result<(), String> {
    let why = if prefix.is_empty() {
        return Ok(());
    } else if prefix.starts_with('$') {
        "topics that start with `$` are the broker's own"
    } else if !is_publishable(prefix) {
        "a topic has no wildcard (`+`, `#`) and no NUL"
    } else {
        return Ok(());
    };
    Err(format!(
        "invalid MQTT topic prefix \"{}\": {why}",
        prefix.escape_debug()
    ))
}

/// Canonical hex form of a node addr, as used in topics: `0x` + 8 lowercase hex digits. (A table's
/// fingerprint has the same form, `tables::hex`.)
pub fn node_hex(addr: u32) -> String {
    format!("0x{addr:08x}")
}

/// Parse the canonical hex form (strict: exactly what [`node_hex`] emits, case-insensitive).
pub fn parse_node_hex(s: &str) -> Option<u32> {
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    let digits = hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()); // no sign
    digits.then(|| u32::from_str_radix(hex, 16).ok()).flatten()
}

pub fn gateway_status(prefix: &str) -> String {
    format!("{prefix}gateway/status")
}
pub fn gateway_stats(prefix: &str) -> String {
    format!("{prefix}gateway/stats")
}
pub fn gateway_pairing(prefix: &str) -> String {
    format!("{prefix}gateway/pairing")
}
pub fn gateway_cmd(prefix: &str) -> String {
    format!("{prefix}gateway/cmd")
}
pub fn gateway_rsp(prefix: &str, rpc_id: &str) -> String {
    format!("{prefix}gateway/rsp/{rpc_id}")
}
/// The one response filter of every client (`gateway/rsp/+`), which matches the responses by their id. It is
/// subscribed once, when the link comes up, so no response can be faster than its subscription.
pub fn gateway_rsp_filter(prefix: &str) -> String {
    format!("{prefix}gateway/rsp/+")
}
/// The gateway's remote-shell request subscription (`nodes/+/shell/req`).
pub fn shell_req_filter(prefix: &str) -> String {
    format!("{prefix}nodes/+/shell/req")
}
pub fn node(prefix: &str, addr: u32) -> String {
    format!("{prefix}nodes/{}", node_hex(addr))
}
/// A property table (`tables/{fingerprint}`), which `nodes/{addr}` names.
pub fn table(prefix: &str, fingerprint: u32) -> String {
    format!("{prefix}tables/{}", crate::tables::hex(fingerprint))
}
/// Every property table, for a client that reads the nodes' values.
pub fn table_filter(prefix: &str) -> String {
    format!("{prefix}tables/+")
}
/// The retained value of a state or a control (`nodes/{addr}/state/{prop}`), named by the node's table
/// (`tower_protocol::table`).
pub fn node_state(prefix: &str, addr: u32, prop: &str) -> String {
    format!("{prefix}nodes/{}/state/{prop}", node_hex(addr))
}
/// The retained value of a setting (`nodes/{addr}/setting/{prop}`).
pub fn node_setting(prefix: &str, addr: u32, prop: &str) -> String {
    format!("{prefix}nodes/{}/setting/{prop}", node_hex(addr))
}
/// Where the value of `prop` is published: an event's, a setting's, or a state's (a control's too).
pub fn node_prop(prefix: &str, addr: u32, prop: &Prop) -> String {
    let topic = match prop.access {
        Access::Event => node_event,
        Access::Setting { .. } | Access::LocalSetting { .. } => node_setting,
        Access::State | Access::Control => node_state,
    };
    topic(prefix, addr, prop.name)
}
/// An event property (`nodes/{addr}/event/{prop}`).
pub fn node_event(prefix: &str, addr: u32, prop: &str) -> String {
    format!("{prefix}nodes/{}/event/{prop}", node_hex(addr))
}
/// A client's set of the property `prop` of `addr` (`nodes/{addr}/set/{prop}`).
pub fn node_set(prefix: &str, addr: u32, prop: &str) -> String {
    format!("{prefix}nodes/{}/set/{prop}", node_hex(addr))
}
/// Why a set of the property `prop` of `addr` will not reach the node (`nodes/{addr}/rejected/{prop}`).
pub fn node_rejected(prefix: &str, addr: u32, prop: &str) -> String {
    format!("{prefix}nodes/{}/rejected/{prop}", node_hex(addr))
}
/// The gateway's property-command subscription (`nodes/+/set/+`).
pub fn set_filter(prefix: &str) -> String {
    format!("{prefix}nodes/+/set/+")
}
pub fn node_uplink(prefix: &str, addr: u32) -> String {
    format!("{prefix}nodes/{}/uplink", node_hex(addr))
}
/// The end of a key renewal (`nodes/{addr}/key-renewed`).
pub fn node_key_renewed(prefix: &str, addr: u32) -> String {
    format!("{prefix}nodes/{}/key-renewed", node_hex(addr))
}
pub fn node_shell_req(prefix: &str, addr: u32) -> String {
    format!("{prefix}nodes/{}/shell/req", node_hex(addr))
}
pub fn node_shell_rsp(prefix: &str, addr: u32) -> String {
    format!("{prefix}nodes/{}/shell/rsp", node_hex(addr))
}
/// The commands on their way to `addr` (`nodes/{addr}/queue`).
pub fn node_queue(prefix: &str, addr: u32) -> String {
    format!("{prefix}nodes/{}/queue", node_hex(addr))
}
/// What Home Assistant is told of `addr` (its MQTT discovery), on a topic of its own: under no prefix of
/// ours.
pub fn home_assistant(addr: u32) -> String {
    format!("homeassistant/device/tower_{addr:08x}/config")
}
/// Everybody's such messages, and the node that one of ours is about.
pub const HOME_ASSISTANT_FILTER: &str = "homeassistant/device/+/config";
pub fn home_assistant_node(topic: &str) -> Option<u32> {
    let id = topic
        .strip_prefix("homeassistant/device/tower_")?
        .strip_suffix("/config")?;
    parse_node_hex(&format!("0x{id}"))
}
pub fn radio_rssi(prefix: &str) -> String {
    format!("{prefix}radio/rssi")
}
pub fn radio_tx(prefix: &str) -> String {
    format!("{prefix}radio/tx")
}

/// Pure radio diagnostics (`radio/rssi|tx` and the raw `nodes/{addr}/uplink` debug feed):
/// high-rate, superseded within a second, worthless once stale. The publisher drops these
/// first when the broker link is down or backlogged; events, replies and retained state are
/// never in this class.
pub fn is_diagnostic(prefix: &str, topic: &str) -> bool {
    let Some(rest) = topic.strip_prefix(prefix) else {
        return false;
    };
    rest.starts_with("radio/") || (rest.starts_with("nodes/") && rest.ends_with("/uplink"))
}

/// What an inbound (subscribed) topic means to the gateway engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    /// `gateway/cmd`: an RPC request.
    Cmd,
    /// `nodes/{addr}/shell/req`: a remote-shell enqueue for `addr`.
    ShellReq(u32),
    /// `nodes/{addr}/set/{prop}`: set the property `prop` of `addr`.
    Set(u32, String),
    /// Anything else (our own publishes echoed back, foreign topics): ignore.
    Other,
}

/// The node a topic belongs to: `nodes/{addr}` or `nodes/{addr}/…` under `prefix`
/// → that address; anything else (gateway/*, radio/*, foreign) → `None`. Drives the
/// TUI's per-node MQTT-feed filter.
pub fn node_of(prefix: &str, topic: &str) -> Option<u32> {
    let tail = topic.strip_prefix(prefix)?.strip_prefix("nodes/")?;
    let hex = tail.split('/').next()?;
    parse_node_hex(hex)
}

/// Classify an inbound topic (the engine subscribes to `gateway/cmd`, `nodes/+/shell/req` and
/// `nodes/+/set/+`).
pub fn classify(prefix: &str, topic: &str) -> Inbound {
    let Some(rest) = topic.strip_prefix(prefix) else {
        return Inbound::Other;
    };
    if rest == "gateway/cmd" {
        return Inbound::Cmd;
    }
    if let Some(tail) = rest.strip_prefix("nodes/")
        && let Some(hex) = tail.strip_suffix("/shell/req")
        && let Some(addr) = parse_node_hex(hex)
    {
        return Inbound::ShellReq(addr);
    }
    if let Some(tail) = rest.strip_prefix("nodes/")
        && let Some((hex, prop)) = tail.split_once("/set/")
        && let Some(addr) = parse_node_hex(hex)
        && is_publishable(prop) // a refused one is published under `rejected/`
        && !prop.contains('/')
    {
        return Inbound::Set(addr, prop.to_string());
    }
    Inbound::Other
}

/// A radio diagnostic topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Radio {
    Rssi,
    Tx,
}

/// What any topic of the tree means to a client that follows the whole of it (`{prefix}#`, as
/// TOWER Playground's service does): the gateway's publishes and the clients' requests alike.
/// [`classify`] is the gateway's narrower view of what it subscribes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Published {
    /// `gateway/status`: [`payload::Status`](crate::payload::Status).
    Status,
    /// `gateway/stats`: [`payload::Stats`](crate::payload::Stats).
    Stats,
    /// `gateway/pairing`: [`payload::Pairing`](crate::payload::Pairing).
    Pairing,
    /// `gateway/cmd`: a client's RPC request.
    Cmd,
    /// `gateway/rsp/{id}`: [`api::Response`](crate::api::Response) to request `id`.
    Rsp(String),
    /// `nodes/{addr}`: [`payload::Node`](crate::payload::Node); an empty payload = removed.
    Node(u32),
    /// `nodes/{addr}/state/{prop}`: a state's or a control's retained value; `prop` may be grouped
    /// (`temperature/system`); an empty payload = gone.
    State(u32, String),
    /// `nodes/{addr}/setting/{prop}`: a setting's retained value; an empty payload = gone.
    Setting(u32, String),
    /// `nodes/{addr}/event/{prop}`: [`payload::PropEvent`](crate::payload::PropEvent).
    Event(u32, String),
    /// `nodes/{addr}/set/{prop}`: a client's set.
    Set(u32, String),
    /// `nodes/{addr}/rejected/{prop}`: [`payload::Rejected`](crate::payload::Rejected).
    Rejected(u32, String),
    /// `nodes/{addr}/uplink`: the raw envelope (diagnostic).
    Uplink(u32),
    /// `nodes/{addr}/key-renewed`: [`payload::KeyRenewed`](crate::payload::KeyRenewed).
    KeyRenewed(u32),
    /// `nodes/{addr}/shell/req`: a client's remote-shell line.
    ShellReq(u32),
    /// `nodes/{addr}/shell/rsp`: a response chunk.
    ShellRsp(u32),
    /// `nodes/{addr}/queue`: [`payload::Queued`](crate::payload::Queued), a list of them; an empty
    /// payload = the node was removed.
    Queue(u32),
    /// `tables/{fingerprint}`: [`payload::Table`](crate::payload::Table).
    Table(u32),
    /// `radio/rssi|tx`.
    Radio(Radio),
    /// Not a topic of the tree (another prefix, a malformed address, an unknown level).
    Other,
}

/// Classify any topic under `prefix` (see [`Published`]). Strict like [`classify`]: a node
/// address is [`parse_node_hex`]'s, a property one level (two for a grouped state), an RPC id
/// one level.
pub fn classify_published(prefix: &str, topic: &str) -> Published {
    let Some(rest) = topic.strip_prefix(prefix) else {
        return Published::Other;
    };
    let one = |s: &str| !s.is_empty() && !s.contains('/');
    match rest {
        "gateway/status" => return Published::Status,
        "gateway/stats" => return Published::Stats,
        "gateway/pairing" => return Published::Pairing,
        "gateway/cmd" => return Published::Cmd,
        "radio/rssi" => return Published::Radio(Radio::Rssi),
        "radio/tx" => return Published::Radio(Radio::Tx),
        _ => {}
    }
    if let Some(id) = rest.strip_prefix("gateway/rsp/") {
        return if one(id) {
            Published::Rsp(id.to_string())
        } else {
            Published::Other
        };
    }
    if let Some(hex) = rest.strip_prefix("tables/") {
        return parse_node_hex(hex).map_or(Published::Other, Published::Table);
    }
    let Some(tail) = rest.strip_prefix("nodes/") else {
        return Published::Other;
    };
    let (hex, sub) = tail.split_once('/').unwrap_or((tail, ""));
    let Some(addr) = parse_node_hex(hex) else {
        return Published::Other;
    };
    if !tail.contains('/') {
        return Published::Node(addr);
    }
    match sub {
        "uplink" => Published::Uplink(addr),
        "key-renewed" => Published::KeyRenewed(addr),
        "shell/req" => Published::ShellReq(addr),
        "shell/rsp" => Published::ShellRsp(addr),
        "queue" => Published::Queue(addr),
        _ => match sub.split_once('/') {
            Some(("state", prop))
                if one(prop) || prop.split_once('/').is_some_and(|(a, b)| one(a) && one(b)) =>
            {
                Published::State(addr, prop.to_string())
            }
            Some(("setting", prop)) if one(prop) => Published::Setting(addr, prop.to_string()),
            Some(("event", prop)) if one(prop) => Published::Event(addr, prop.to_string()),
            Some(("rejected", prop)) if one(prop) => Published::Rejected(addr, prop.to_string()),
            Some(("set", prop)) if one(prop) => Published::Set(addr, prop.to_string()),
            _ => Published::Other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_protocol::props;

    #[test]
    fn every_topic_of_the_tree_is_classified() {
        let p = "tower/";
        let a = "0x0000ab12";
        let c = |rel: &str| classify_published(p, &format!("{p}{rel}"));
        assert_eq!(c("gateway/status"), Published::Status);
        assert_eq!(c("gateway/stats"), Published::Stats);
        assert_eq!(c("gateway/pairing"), Published::Pairing);
        assert_eq!(c("gateway/cmd"), Published::Cmd);
        assert_eq!(c("gateway/rsp/u-1"), Published::Rsp("u-1".into()));
        assert_eq!(c(&format!("nodes/{a}")), Published::Node(0xAB12));
        assert_eq!(
            c(&format!("nodes/{a}/state/temperature/system")),
            Published::State(0xAB12, "temperature/system".into())
        );
        assert_eq!(
            c(&format!("nodes/{a}/state/setpoint")),
            Published::State(0xAB12, "setpoint".into())
        );
        assert_eq!(
            c(&format!("nodes/{a}/setting/heartbeat")),
            Published::Setting(0xAB12, "heartbeat".into())
        );
        assert_eq!(
            c(&format!("nodes/{a}/rejected/setpoint")),
            Published::Rejected(0xAB12, "setpoint".into())
        );
        assert_eq!(
            c(&format!("nodes/{a}/event/button")),
            Published::Event(0xAB12, "button".into())
        );
        assert_eq!(
            c(&format!("nodes/{a}/set/power-relay")),
            Published::Set(0xAB12, "power-relay".into())
        );
        assert_eq!(c(&format!("nodes/{a}/uplink")), Published::Uplink(0xAB12));
        assert_eq!(
            c(&format!("nodes/{a}/key-renewed")),
            Published::KeyRenewed(0xAB12)
        );
        assert_eq!(c(&format!("nodes/{a}/shell/req")), Published::ShellReq(0xAB12));
        assert_eq!(c(&format!("nodes/{a}/shell/rsp")), Published::ShellRsp(0xAB12));
        assert_eq!(c(&format!("nodes/{a}/queue")), Published::Queue(0xAB12));
        assert_eq!(c("tables/0x1234abcd"), Published::Table(0x1234_ABCD));
        assert_eq!(c(&table("", 7)), Published::Table(7));
        assert_eq!(c("radio/rssi"), Published::Radio(Radio::Rssi));
        assert_eq!(c("radio/tx"), Published::Radio(Radio::Tx));
        // What is not of the tree.
        for rel in [
            "gateway",
            "gateway/rsp/",
            "gateway/rsp/a/b",
            "nodes/0xab12",
            "nodes/garbage/state/x",
            &format!("nodes/{a}/state/"),
            &format!("nodes/{a}/state/a/b/c"),
            &format!("nodes/{a}/event/a/b"),
            &format!("nodes/{a}/setting/a/b"),
            &format!("nodes/{a}/set/a/b"),
            &format!("nodes/{a}/other"),
            "radio/rx",
        ] {
            assert_eq!(c(rel), Published::Other, "{rel}");
        }
        assert_eq!(classify_published(p, "other/gateway/status"), Published::Other);
        assert_eq!(
            classify_published("", "gateway/status"),
            Published::Status,
            "no prefix"
        );
    }

    #[test]
    fn prefix_normalization() {
        assert_eq!(normalize_prefix("tower"), "tower/");
        assert_eq!(normalize_prefix("tower/"), "tower/");
        assert_eq!(normalize_prefix("a/b"), "a/b/");
        assert_eq!(normalize_prefix(""), "");
        assert_eq!(normalize_prefix("/"), "");
    }

    #[test]
    fn node_hex_roundtrip() {
        assert_eq!(node_hex(0xAB12), "0x0000ab12");
        assert_eq!(parse_node_hex("0x0000ab12"), Some(0xAB12));
        assert_eq!(parse_node_hex("0X0000AB12"), Some(0xAB12));
        assert_eq!(parse_node_hex("0xab12"), None, "must be 8 digits");
        assert_eq!(parse_node_hex("0000ab12"), None, "must carry 0x");
        assert_eq!(parse_node_hex("0x0000zz12"), None);
    }

    #[test]
    fn topic_shapes() {
        let p = "tower/";
        assert_eq!(gateway_status(p), "tower/gateway/status");
        assert_eq!(node(p, 1), "tower/nodes/0x00000001");
        assert_eq!(node_shell_req(p, 0xAB), "tower/nodes/0x000000ab/shell/req");
        assert_eq!(node_set(p, 0xAB, "led"), "tower/nodes/0x000000ab/set/led");
        assert_eq!(gateway_rsp(p, "xyz"), "tower/gateway/rsp/xyz");
        // A property is where its access says.
        let common = |name| props::COMMON.iter().find(|p| p.name == name).unwrap();
        for (name, topic) in [
            ("temperature/system", "nodes/0x000000ab/state/temperature/system"),
            ("heartbeat", "nodes/0x000000ab/setting/heartbeat"),
            ("band", "nodes/0x000000ab/setting/band"),
            ("button", "nodes/0x000000ab/event/button"),
        ] {
            assert_eq!(node_prop("", 0xAB, common(name)), topic);
        }
        // No prefix works too (empty prefix = broker root).
        assert_eq!(gateway_cmd(""), "gateway/cmd");
    }

    #[test]
    fn node_of_extracts_the_node_topics_only() {
        let p = "tower/";
        assert_eq!(node_of(p, "tower/nodes/0x0000ab12"), Some(0xAB12));
        assert_eq!(node_of(p, "tower/nodes/0x0000ab12/event/button"), Some(0xAB12));
        assert_eq!(node_of(p, "tower/nodes/0x0000ab12/shell/req"), Some(0xAB12));
        assert_eq!(node_of(p, "tower/gateway/status"), None);
        assert_eq!(node_of(p, "tower/radio/rssi"), None);
        assert_eq!(node_of(p, "other/nodes/0x0000ab12"), None);
        assert_eq!(node_of(p, "tower/nodes/garbage"), None);
    }

    #[test]
    fn prefix_check_and_shared_filters() {
        assert!(check_prefix("tower/").is_ok());
        assert!(check_prefix("").is_ok());
        assert!(check_prefix("a/+/").is_err());
        assert!(check_prefix("a/#").is_err());
        assert!(check_prefix("$SYS/").is_err());
        assert!(check_prefix("čidla/").is_ok());
        assert_eq!(gateway_rsp_filter("tower/"), "tower/gateway/rsp/+");
        assert_eq!(shell_req_filter("tower/"), "tower/nodes/+/shell/req");
    }

    #[test]
    fn diagnostics_classification() {
        let p = "tower/";
        assert!(is_diagnostic(p, "tower/radio/rssi"));
        assert!(is_diagnostic(p, "tower/radio/tx"));
        assert!(is_diagnostic(p, "tower/nodes/0x0000ab12/uplink"));
        assert!(!is_diagnostic(p, "tower/nodes/0x0000ab12/event/button"));
        assert!(!is_diagnostic(p, "tower/gateway/rsp/u1"));
        assert!(!is_diagnostic(p, "tower/nodes/0x0000ab12"));
    }

    #[test]
    fn classify_inbound() {
        let p = "tower/";
        assert_eq!(classify(p, "tower/gateway/cmd"), Inbound::Cmd);
        assert_eq!(
            classify(p, "tower/nodes/0x0000ab12/shell/req"),
            Inbound::ShellReq(0xAB12)
        );
        assert_eq!(classify(p, "tower/nodes/0x0000ab12/shell/rsp"), Inbound::Other);
        assert_eq!(classify(p, "other/gateway/cmd"), Inbound::Other);
        assert_eq!(classify(p, "tower/nodes/garbage/shell/req"), Inbound::Other);
        assert_eq!(
            classify(p, "tower/nodes/0x0000ab12/set/power-relay"),
            Inbound::Set(0xAB12, "power-relay".to_string())
        );
        // A set is one level deep: nothing settable is grouped (`temperature/system` is a
        // state), so a deeper topic is not a set.
        assert_eq!(
            classify(p, "tower/nodes/0x0000ab12/set/temperature/system"),
            Inbound::Other
        );
        for no_prop in ["", "a+b", "#", "a\0"] {
            let topic = format!("tower/nodes/0x0000ab12/set/{no_prop}");
            assert_eq!(classify(p, &topic), Inbound::Other, "{topic:?}");
        }
    }
}
