//! What the tools answer: the service's state as JSON for the model. Pure functions of the
//! state they are given (and of the time, for the ages), so each is tested on its own. Values
//! carry the units of the property tables; times are the computer's local time.

use serde_json::{Map, Value, json};
use tower_gateway::queue::PER_NODE_CAP;
use tower_protocol::props::{Access, Prop, Type};

use crate::devices::{Described, Image};
use crate::history::{EventRecord, Point, Values};
use crate::payload::Class;
use crate::rules::RuleLine;
use crate::settings::GatewayMode;
use crate::state::{GatewayState, LinkState, NodeState, ServiceState, Snapshot};
use crate::{MqttMessage, SetOutcome, ShellAnswer, payload, settable};

/// The lines of the rules' log that `list_rules` shows.
const RULE_LINES: usize = 30;

/// The program, where its gateway is, and the state of its parts.
pub(super) fn app_status(state: &ServiceState, s: &Snapshot) -> Value {
    json!({
        "program": state.program,
        "version": state.version,
        "data_folder": state.paths.root().display().to_string(),
        "simulated": state.simulated,
        "gateway_mode": s.settings.gateway.mode,
        "gateway": s.gateway,
        "link": s.link,
        "broker": s.broker,
        "api": {
            "server": s.api,
            "allow_control": s.settings.api.allow_control,
        },
        "nodes": s.nodes.len(),
        "first_run": s.first_run,
    })
}

/// Why the app does not see the network now, for an answer that depends on it, or `None` when
/// it does (its MQTT link is up, and a gateway on the broker). Without it an empty node list reads as an
/// empty network.
pub(super) fn unseen(s: &Snapshot) -> Option<String> {
    let waits = s.settings.gateway.mode == GatewayMode::Local
        && !matches!(s.gateway, GatewayState::Off | GatewayState::Running { .. });
    // A gateway that runs and lost its dongle still shows its nodes.
    let shown = (s.status.as_ref()).is_some_and(|status| status.state != payload::GatewayState::Offline);
    if matches!(s.link, LinkState::Connected { .. }) && (shown || !waits) {
        return None;
    }
    let why = match (&s.settings.gateway.mode, &s.gateway, &s.link) {
        (_, _, LinkState::SchemaMismatch { theirs, ours }) => {
            format!("the gateway publishes payload schema {theirs}, this app reads {ours}")
        }
        (GatewayMode::Local, GatewayState::Asking { dongles }, _) if dongles.is_empty() => {
            "the gateway is not running: no Radio Dongle for it is on USB, plug one in".to_string()
        }
        (GatewayMode::Local, GatewayState::Asking { dongles }, _) => {
            let numbers: Vec<&str> = dongles.iter().map(|d| d.usb_serial.as_str()).collect();
            format!(
                "the gateway is not running: no plugged-in Radio Dongle is chosen for it. update_settings \
                 can set gateway.dongle to the usb_serial of one ({}), which applies at once",
                numbers.join(", ")
            )
        }
        (GatewayMode::Local, GatewayState::Refused { reason, .. }, _) => {
            format!("the gateway is not running, its port was refused: {reason}")
        }
        (GatewayMode::Local, GatewayState::Flashing { .. }, _) => {
            "the gateway's dongle is being flashed; the gateway goes on right after".to_string()
        }
        (GatewayMode::Local, GatewayState::Busy { error, .. }, _) => {
            format!("the gateway is not running, its port is busy: {error}")
        }
        (GatewayMode::Local, GatewayState::Lost { error, .. }, _) => {
            format!("the gateway is not running: {error}")
        }
        (
            GatewayMode::Local,
            GatewayState::Off | GatewayState::Starting { .. } | GatewayState::Running { .. },
            _,
        ) => "the gateway is starting".to_string(),
        (
            GatewayMode::Remote,
            _,
            LinkState::Connecting {
                target,
                error: Some(error),
            },
        ) => {
            format!("the app cannot reach the remote broker {target}: {error}")
        }
        (GatewayMode::Remote, _, LinkState::Failed { target, error }) => {
            format!("the app cannot connect to the remote broker {target}: {error}")
        }
        (GatewayMode::Remote, _, _) => "the app is connecting to the remote broker".to_string(),
    };
    Some(format!(
        "The app does not see the network now ({why}), so an empty answer does not mean an empty \
         network or no node; get_app_status has the details."
    ))
}

/// The gateway: the app's gateway state (as `get_app_status` shows it, with a local dongle's port
/// and USB serial number), the dongle as its bridge describes it (`gateway/status`), the
/// bridge itself (its state, and its counters in `gateway/stats`, which count from its start, not
/// the dongle's), the radio, the pairing window. Each fact once.
pub(super) fn gateway(s: &Snapshot) -> Value {
    let local = s.settings.gateway.mode == GatewayMode::Local;
    let mut out = json!({
        "mode": s.settings.gateway.mode,
        "gateway": s.gateway,
        "link": s.link,
        "pairing": s.pairing,
    });
    let mut dongle = Map::new();
    let mut bridge = Map::new();
    if let Some(st) = &s.status {
        dongle.insert("addr".into(), json!(st.addr));
        dongle.insert("firmware".into(), json!(st.firmware));
        dongle.insert("firmware_version".into(), json!(st.firmware_version));
        if !local {
            // A local gateway's port is the gateway state's.
            dongle.insert("serial_port".into(), json!(st.serial_port));
        }
        dongle.insert("session".into(), json!(st.session_id));
        dongle.insert(
            "session_note".into(),
            json!(
                "A new number after every restart of the dongle (reboot_gateway, a power cut); null \
                 until the bridge has seen one."
            ),
        );
        dongle.insert(
            "matches_this_app".into(),
            json!(st.schema == payload::SCHEMA && st.wire == payload::wire_tags()),
        );
        bridge.insert("state".into(), json!(st.state));
    }
    if !dongle.is_empty() {
        out["dongle"] = Value::Object(dongle);
    }
    if let Some(stats) = &s.stats {
        bridge.insert("uptime_s".into(), json!(stats.uptime));
        bridge.insert("uplinks_since_start".into(), json!(stats.uplinks));
        bridge.insert("nodes".into(), json!(stats.nodes));
        bridge.insert("queued".into(), json!(stats.queued));
        bridge.insert(
            "note".into(),
            json!(
                "The counters are the bridge's, from its start (in local mode, the app's gateway \
                 start); a node's uplinks count from the dongle's."
            ),
        );
        out["radio"] = json!({ "ambient_rssi_dbm": stats.rssi, "channel": stats.channel });
    }
    if !bridge.is_empty() {
        out["bridge"] = Value::Object(bridge);
    }
    out
}

/// A node as `list_nodes` shows it: its registry row, its latest values (what it measures and
/// controls) and its settings, apart, `now` the Unix time.
pub(super) fn node_summary(n: &NodeState, now: u64) -> Value {
    let table = n.node.known_table();
    let mut values = Map::new();
    let mut settings = Map::new();
    for (name, state) in &n.states {
        let prop = table.and_then(|t| t.prop_named(name));
        let mut v = json!({
            "value": state.value,
            "time": local_time(state.ts),
            "age_s": now.saturating_sub(state.ts),
        });
        if let Some(unit) = prop.and_then(unit) {
            v["unit"] = json!(unit);
        }
        let setting = prop.is_some_and(|p| p.access.is_setting());
        if setting { &mut settings } else { &mut values }.insert(name.clone(), v);
    }
    let mut out = json!({
        "addr": n.node.addr,
        "name": n.node.name,
        "kind": if n.node.kind.is_empty() { Value::Null } else { json!(n.node.kind) },
        "class": n.node.class,
        "last_heard": n.heard_ts.and_then(local_time),
        "last_heard_age_s": n.heard_ts.map(|ts| now.saturating_sub(ts)),
        "health": n.node.health,
        "rssi_dbm": n.node.rssi,
        "uplinks": n.node.uplinks,
        "queued": n.node.queued,
        "key_being_replaced": n.node.renewing,
        "values": values,
        "settings": settings,
    });
    if n.node.health == payload::Health::Unknown {
        // A row the dongle keeps for a node it has not heard: asleep, out of reach, without
        // power, or paired elsewhere since. What it said before comes from the history.
        out["heard"] = json!("not since the gateway started; its values are from before, each with its time");
    }
    out
}

/// A node as `get_node` shows it: its summary, the commands waiting for it, and its
/// property table (or a note while that is not known).
pub(super) fn node_detail(n: &NodeState, now: u64) -> Value {
    let mut out = node_summary(n, now);
    out["queue"] = json!(n.queue);
    match n.node.known_table() {
        Some(table) => out["properties"] = table.props.iter().map(prop).collect(),
        None => {
            out["properties"] = Value::Null;
            out["note"] = json!(
                "The node's properties are not known yet (it has not described itself to this \
                 gateway): they appear soon after its next message, at the latest after its \
                 heartbeat."
            );
        }
    }
    out
}

/// What a property was over some time, each point as the mean of its stretch of it.
pub(super) fn history(n: &NodeState, p: &Prop, values: &[Values]) -> Value {
    let points = values.iter().flat_map(|v| &v.points);
    let round = |v: f64| match p.ty {
        // One digit more than the node sends, as it is a mean.
        Type::Number { decimals, .. } => {
            let scale = 10f64.powi(i32::from(decimals) + 1);
            json!((v * scale).round() / scale)
        }
        _ => json!(v),
    };
    let over_all =
        |pick: fn(f64, f64) -> f64, of: fn(&Point) -> f64| points.clone().map(of).reduce(pick).map(round);
    json!({
        "addr": n.node.addr,
        "name": n.node.name,
        "property": p.name,
        "unit": unit(p),
        "before": values.iter().find_map(|v| v.before).map(round),
        "min": over_all(f64::min, |p| p.2),
        "max": over_all(f64::max, |p| p.3),
        "points": points.clone().map(|p| json!({
            "time": local_time(p.0),
            "mean": round(p.1),
            "min": round(p.2),
            "max": round(p.3),
        })).collect::<Vec<_>>(),
    })
}

/// When something happened at a node, newest first.
pub(super) fn events(n: &NodeState, p: &Prop, events: &[EventRecord]) -> Value {
    json!({
        "addr": n.node.addr,
        "name": n.node.name,
        "property": p.name,
        "events": events.iter().map(|e| json!({
            "time": local_time(e.event.ts),
            "value": e.event.value,
        })).collect::<Vec<_>>(),
    })
}

/// The rules, the names of the nodes there are, and the newest lines of what the rules did.
pub(super) fn rules(s: &Snapshot, log: &[RuleLine]) -> Value {
    let names = s
        .nodes
        .values()
        .map(|n| (n.node.addr.clone(), json!(n.node.name)));
    let newest = &log[log.len().saturating_sub(RULE_LINES)..];
    json!({
        "rules": s.rules,
        "names": names.collect::<serde_json::Map<_, _>>(),
        "log": newest.iter().map(|line| {
            let mut v = json!(line.what.what);
            v["rule"] = json!(line.what.rule.id);
            v["time"] = json!(local_time_ms(line.ts_ms));
            v
        }).collect::<Vec<_>>(),
    })
}

/// A property's unit, when it has one.
pub(super) fn unit(p: &Prop) -> Option<&'static str> {
    match p.ty {
        Type::Number { unit, .. } if !unit.is_empty() => Some(unit),
        _ => None,
    }
}

fn access(a: Access) -> &'static str {
    match a {
        Access::State => "state",
        Access::Control => "control",
        Access::Event => "event",
        Access::Setting { .. } => "setting",
        Access::LocalSetting { .. } => "local setting",
    }
}

/// One row of a kind's property table: its type, range, unit, default, and whether it can be
/// set over the radio (the service's one rule).
pub(super) fn prop(p: &Prop) -> Value {
    let mut v = json!({
        "name": p.name,
        "access": access(p.access),
        "settable": settable(p).is_ok(),
    });
    match p.ty {
        Type::Bool => v["type"] = json!("bool"),
        Type::Number {
            min, max, decimals, ..
        } => {
            v["type"] = json!("number");
            v["min"] = payload::prop_value(&p.ty, min);
            v["max"] = payload::prop_value(&p.ty, max);
            v["decimals"] = json!(decimals);
            if let Some(unit) = unit(p) {
                v["unit"] = json!(unit);
            }
        }
        Type::Enum(names) => {
            v["type"] = json!("enum");
            v["values"] = json!(names);
        }
        Type::Color => v["type"] = json!("color"),
    }
    if let Some(default) = p.access.default() {
        // Typed as the values are (`900`, `true`).
        v["default"] = payload::prop_value(&p.ty, default);
    }
    v
}

/// A pairing window's answer: the node that joined, or a window that closed without one.
pub(super) fn pairing_outcome(data: &Value) -> Value {
    match data.get("joined").and_then(Value::as_str) {
        Some(joined) => json!({ "state": "joined", "joined": joined }),
        None => json!({ "state": "closed", "joined": null }),
    }
}

/// A pairing window that is still open when `start_pairing` answers, and what to do next.
pub(super) fn pairing_open(window_s: u64, simulated: bool) -> Value {
    if simulated {
        return json!({
            "state": "open",
            "window_s": window_s,
            "next": "The network is simulated: a simulated node joins by itself within seconds, \
                nothing for the user to do. Call get_gateway: pairing.joined is the node's address; \
                get_node with it gives its name and values soon after.",
        });
    }
    json!({
        "state": "open",
        "window_s": window_s,
        "next": "Ask the user to start pairing on the node now. Then call get_gateway: \
            pairing.joined is the node's address. get_node with the address gives its name a few seconds after the join, and its values after \
            its first report (a listening node on US 915: up to 24 s).",
    })
}

/// A set of node `n`'s property, and what became of it.
pub(super) fn set(n: &NodeState, property: &str, outcome: &SetOutcome) -> Value {
    let mut out = json!({
        "node": n.node.addr,
        "property": property,
        "value": outcome.value,
        "confirmed": outcome.confirmed,
    });
    if !outcome.confirmed {
        out["note"] = json!(set_note(n));
    }
    out
}

/// Where an unconfirmed set stands, by the node's class. It says how sets travel, not where this
/// one is: the queue changes under it (a set of the same property replaced, the node took one),
/// so `get_node`'s `queued` is the count to read.
fn set_note(n: &NodeState) -> String {
    if n.node.class == Class::Listening {
        return "Sent; no confirming report yet. get_node shows the property's value and time.".into();
    }
    format!(
        "Queued: the node sleeps and takes it after its next uplink (at the latest after its \
         heartbeat). The gateway holds {PER_NODE_CAP} commands per node; more wait in the app and \
         follow one per uplink, and a newer set of the same property replaces this one. get_node \
         shows the node's queued count, and its next report of the property confirms the set."
    )
}

/// A shell line's answer.
pub(super) fn shell(n: &NodeState, line: &str, answer: &ShellAnswer) -> Value {
    json!({
        "node": n.node.addr,
        "line": line,
        "output": answer.text,
        "ok": answer.error.is_none(),
        "error": answer.error,
        "truncated": answer.truncated,
    })
}

/// A shell line still queued after `wait_s`: where its answer will appear.
pub(super) fn shell_pending(n: &NodeState, line: &str, id: &str, wait_s: u64) -> Value {
    let sleeps = if n.node.class == Class::Sleeping {
        " (the node sleeps until its next uplink)"
    } else {
        ""
    };
    json!({
        "node": n.node.addr,
        "line": line,
        "id": id,
        "pending": true,
        "note": format!(
            "No answer within {wait_s} s{sleeps}. The line stays queued on the gateway; once the \
             node answers, get_node shows its output joined under recent_shell (id {id}). Do not \
             send it again."
        ),
    })
}

/// Which topics `get_mqtt_log` answers: those containing `topic`, without `exclude`.
pub(super) struct TopicFilter {
    pub topic: String,
    pub exclude: Option<String>,
}

impl TopicFilter {
    fn takes(&self, topic: &str) -> bool {
        topic.contains(&self.topic) && !self.exclude.as_ref().is_some_and(|x| topic.contains(x.as_str()))
    }
}

/// An image of the firmware set, its time local.
pub(super) fn firmware_image(i: &Image) -> Value {
    json!({
        "name": i.name,
        "firmware": i.firmware,
        "board": i.board,
        "size": i.size,
        "modified": i.modified_ms.and_then(local_time_ms),
    })
}

/// What a board answered, and what it means when it is not TOWER firmware of this build.
pub(super) fn described(d: &Described) -> Value {
    let mut out = json!(d);
    let note = match d {
        Described::Silent => Some(
            "No TOWER firmware answered: not a TOWER board, or one that runs other firmware, none, \
             or sits in its bootloader. flash_firmware gives it TOWER firmware.",
        ),
        Described::Bootloader => Some("It waits in its bootloader: flash_firmware gives it TOWER firmware."),
        Described::Mismatch { .. } => {
            Some("TOWER firmware of another version: flash_firmware puts this app's on it.")
        }
        _ => None,
    };
    if let Some(note) = note {
        out["note"] = json!(note);
    }
    out
}

/// A page of the MQTT feed: of `all` (the feed after `after`, oldest first), the messages the
/// filter takes, at most `limit`: the oldest when `forward` (paging on from `after`), else the
/// newest. `last_seq` is where the next page starts: the last message answered while more
/// follow, else the last one scanned, so a page the filter thinned still moves on.
pub(super) fn mqtt_page(all: &[MqttMessage], forward: bool, filter: &TopicFilter, limit: usize) -> Value {
    let matching: Vec<&MqttMessage> = all.iter().filter(|m| filter.takes(&m.topic)).collect();
    let (page, more) = if forward {
        (&matching[..limit.min(matching.len())], matching.len() > limit)
    } else {
        (&matching[matching.len().saturating_sub(limit)..], false)
    };
    let last_seq = if more { page.last().copied() } else { all.last() }.map(|m| m.seq);
    json!({
        "messages": page.iter().map(|m| mqtt_message(m)).collect::<Vec<_>>(),
        "last_seq": last_seq,
        "more": more,
    })
}

pub(super) fn mqtt_message(m: &MqttMessage) -> Value {
    json!({
        "seq": m.seq,
        "time": local_time_ms(m.ts_ms),
        "topic": m.topic,
        "payload": m.payload,
        "retained": m.retained,
        "qos": m.qos,
        "direction": m.direction,
        "ours": m.ours,
    })
}

/// Unix seconds as the computer's local time (RFC 3339).
fn local_time(ts: u64) -> Option<String> {
    chrono::DateTime::from_timestamp(i64::try_from(ts).ok()?, 0).map(|t| {
        t.with_timezone(&chrono::Local)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    })
}

/// Unix milliseconds as the computer's local time (RFC 3339).
fn local_time_ms(ts_ms: u64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(i64::try_from(ts_ms).ok()?).map(|t| {
        t.with_timezone(&chrono::Local)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tower_mqtt::{tables, topics};
    use tower_protocol::table::Table;

    use super::*;
    use crate::ErrorCode;
    use crate::payload::Class::{Listening, Sleeping};
    use crate::state::RefusedWhy;

    fn node(kind: &str, class: Class) -> NodeState {
        NodeState {
            node: payload::Node {
                addr: topics::node_hex(7),
                name: "hall".into(),
                kind: kind.into(),
                table: Table::standard_named(kind).map(|t| tables::hex(t.fingerprint)),
                class,
                last_seen: Some(1_000),
                health: payload::Health::Good,
                rssi: Some(-70),
                uplinks: 12,
                queued: 1,
                renewing: false,
            },
            addr_num: 7,
            queue: Vec::new(),
            states: BTreeMap::from([(
                "temperature/system".to_string(),
                payload::State {
                    value: json!(21.5),
                    ts: 1_000,
                },
            )]),
            heard_ts: Some(1_000),
        }
    }

    #[test]
    fn a_node_with_its_values_and_their_units() {
        let summary = node_summary(&node("button", Sleeping), 1_030);
        assert_eq!(summary["addr"], "0x00000007");
        assert_eq!(
            (&summary["class"], &summary["health"]),
            (&json!("sleeping"), &json!("good"))
        );
        assert_eq!(summary["last_heard_age_s"], 30);
        let value = &summary["values"]["temperature/system"];
        assert_eq!(
            (&value["value"], &value["unit"], &value["age_s"]),
            (&json!(21.5), &json!("°C"), &json!(30))
        );
        assert!(value["time"].is_string());
        assert!(summary.get("heard").is_none());

        // A setting apart from the values.
        let mut button = node("button", Sleeping);
        button.states.insert(
            "heartbeat".into(),
            payload::State {
                value: json!(900),
                ts: 1_000,
            },
        );
        let summary = node_summary(&button, 1_030);
        assert_eq!(summary["settings"]["heartbeat"]["value"], 900);
        assert!(summary["values"].get("heartbeat").is_none());
        assert!(summary["values"].get("temperature/system").is_some());

        // A row the dongle keeps for a node it has not heard, with what the node said before.
        assert!(summary.get("heard").is_none());
        button.node.health = payload::Health::Unknown;
        let stale = node_summary(&button, 1_030);
        assert!(
            stale["heard"]
                .as_str()
                .unwrap()
                .starts_with("not since the gateway started")
        );
        assert_eq!(stale["settings"]["heartbeat"]["value"], 900);

        // Not introduced yet: no kind, the class from the registry, no property table.
        let unknown = node_detail(&node("", Listening), 1_030);
        assert_eq!(
            (&unknown["kind"], &unknown["class"]),
            (&Value::Null, &json!("listening"))
        );
        assert_eq!(unknown["properties"], Value::Null);
        assert!(unknown["note"].is_string());
        let known = node_detail(&node("actuator", Listening), 1_030);
        assert!(known.get("note").is_none());
        let props = known["properties"].as_array().unwrap();
        assert!(
            props
                .iter()
                .any(|p| p["name"] == "power-relay" && p["settable"] == true)
        );
    }

    #[test]
    fn a_property_row_says_what_can_be_set() {
        let p = |kind: &str, name: &str| prop(Table::standard_named(kind).unwrap().prop_named(name).unwrap());
        let setpoint = p("thermostat", "setpoint");
        assert_eq!(
            (
                &setpoint["type"],
                &setpoint["min"],
                &setpoint["max"],
                &setpoint["unit"]
            ),
            (&json!("number"), &json!(5.0), &json!(30.0), &json!("°C"))
        );
        assert_eq!(setpoint["settable"], true);
        assert_eq!(p("button", "temperature/system")["settable"], false);
        assert_eq!(p("button", "heartbeat")["access"], "setting");
        // Defaults typed as the values are.
        assert!(p("button", "heartbeat")["default"].is_number());
        assert!(p("button", "led")["default"].is_boolean());
        assert_eq!(p("button", "tilt-sensitivity")["type"], "enum");
        assert!(
            p("button", "tilt-sensitivity")["values"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        );
    }

    #[test]
    fn what_the_control_tools_answer() {
        assert_eq!(
            pairing_outcome(&json!({ "joined": "0x00000009" })),
            json!({ "state": "joined", "joined": "0x00000009" })
        );
        assert_eq!(
            pairing_outcome(&json!({ "joined": null })),
            json!({ "state": "closed", "joined": null })
        );
        assert_eq!(pairing_open(30, false)["window_s"], 30);
        assert!(
            pairing_open(30, false)["next"]
                .as_str()
                .unwrap()
                .starts_with("Ask the user")
        );
        assert!(
            pairing_open(30, true)["next"]
                .as_str()
                .unwrap()
                .contains("simulated")
        );

        let unconfirmed = SetOutcome {
            value: json!(600),
            confirmed: false,
        };
        let queued = set(&node("button", Sleeping), "heartbeat", &unconfirmed);
        let note = queued["note"].as_str().unwrap();
        assert!(note.starts_with("Queued: the node sleeps"), "{queued}");
        assert!(note.contains("2 commands per node"), "{queued}");
        let sent = set(&node("actuator", Listening), "power-relay", &unconfirmed);
        assert!(sent["note"].as_str().unwrap().starts_with("Sent"), "{sent}");
        let confirmed = SetOutcome {
            value: json!(true),
            confirmed: true,
        };
        assert!(
            set(&node("actuator", Listening), "power-relay", &confirmed)
                .get("note")
                .is_none()
        );

        let answer = ShellAnswer {
            text: "denied".into(),
            error: Some(ErrorCode::Denied.into()),
            truncated: false,
        };
        let shown = shell(&node("actuator", Listening), "system eeprom wipe", &answer);
        assert_eq!(
            (&shown["error"]["code"], &shown["ok"]),
            (&json!("denied"), &json!(false))
        );
        let pending = shell_pending(&node("button", Sleeping), "node status", "shell-42c6e8-2", 30);
        assert_eq!(pending["id"], "shell-42c6e8-2");
        let note = pending["note"].as_str().unwrap();
        assert!(note.contains("sleeps"), "{pending}");
        assert!(
            note.contains("get_node shows its output joined under recent_shell (id shell-42c6e8-2)"),
            "{pending}"
        );
    }

    /// The feed of seq 1 to `n`, every second message the ambient RSSI.
    fn feed(after: u64, n: u64) -> Vec<MqttMessage> {
        (after + 1..=n)
            .map(|seq| MqttMessage {
                seq,
                ts_ms: 0,
                topic: if seq % 2 == 0 {
                    "tower/radio/rssi"
                } else {
                    "tower/nodes/0x00000001"
                }
                .into(),
                payload: None,
                size: 0,
                truncated: false,
                retained: false,
                qos: 0,
                direction: crate::Direction::FromGateway,
                ours: false,
            })
            .collect()
    }

    /// Paging forward from `after: 0` answers every message once, in order, and says when it
    /// is done; a filter thins the pages but does not stop them.
    #[test]
    fn the_mqtt_log_pages_forward_without_gaps() {
        let page = |after: Option<u64>, filter: &TopicFilter| {
            mqtt_page(&feed(after.unwrap_or(0), 100), after.is_some(), filter, 25)
        };
        let seqs = |page: &Value| -> Vec<u64> {
            page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["seq"].as_u64().unwrap())
                .collect()
        };
        let all = TopicFilter {
            topic: String::new(),
            exclude: None,
        };
        let mut seen = Vec::new();
        let mut after = 0;
        loop {
            let p = page(Some(after), &all);
            seen.extend(seqs(&p));
            after = p["last_seq"].as_u64().unwrap();
            if p["more"] == false {
                break;
            }
        }
        assert_eq!(seen, (1..=100).collect::<Vec<_>>());
        assert_eq!(after, 100);

        // Without the RSSI: the 50 node messages, in pages of 25.
        let no_rssi = TopicFilter {
            topic: String::new(),
            exclude: Some("radio/rssi".into()),
        };
        let first = page(Some(0), &no_rssi);
        assert_eq!(seqs(&first), (1..=49).step_by(2).collect::<Vec<_>>());
        assert_eq!(
            (first["last_seq"].clone(), first["more"].clone()),
            (json!(49), json!(true))
        );
        let second = page(Some(49), &no_rssi);
        assert_eq!(seqs(&second), (51..=99).step_by(2).collect::<Vec<_>>());
        assert_eq!(
            (second["last_seq"].clone(), second["more"].clone()),
            (json!(100), json!(false))
        );

        // Without `after`: the newest, nothing to page on to.
        let newest = page(None, &no_rssi);
        assert_eq!(seqs(&newest), (51..=99).step_by(2).collect::<Vec<_>>());
        assert_eq!(
            (newest["last_seq"].clone(), newest["more"].clone()),
            (json!(100), json!(false))
        );
    }

    /// The state of a service that never ran.
    fn nowhere() -> ServiceState {
        let config = crate::ServiceConfig::test(crate::Paths::at("/nowhere"));
        let usb = std::sync::Arc::new(crate::usb::Computer);
        ServiceState::new(config, usb, crate::Settings::default(), false)
    }

    #[test]
    fn the_gateway_names_its_dongle() {
        let state = nowhere();
        let mut s = state.snapshot();
        s.gateway = GatewayState::Running {
            port: "/dev/ttyUSB0".into(),
            usb_serial: "bc-usb-dongle-1".into(),
            addr: "0x00000001".into(),
        };
        assert_eq!(gateway(&s)["gateway"]["usb_serial"], "bc-usb-dongle-1");
        assert!(gateway(&s).get("dongle").is_none(), "nothing from its bridge yet");
        let status = app_status(&state, &s);
        assert_eq!(status["api"]["server"]["state"], "off");
        assert_eq!(status["nodes"], 0);
    }

    #[test]
    fn an_answer_says_when_the_app_does_not_see_the_network() {
        let state = nowhere();
        let mut s = state.snapshot();
        s.link = LinkState::Connected {
            target: "mqtt://127.0.0.1:1883".into(),
        };
        assert_eq!(unseen(&s), None, "the link is up");

        // The broker runs without a gateway.
        s.gateway = GatewayState::Asking { dongles: vec![] };
        assert!(unseen(&s).unwrap().contains("no Radio Dongle for it is on USB"));

        s.link = LinkState::Disconnected;
        s.gateway = GatewayState::Asking {
            dongles: vec![crate::state::SeenDongle {
                port: "/dev/a".into(),
                usb_serial: "bc-usb-dongle-1".into(),
            }],
        };
        let note = unseen(&s).unwrap();
        assert!(
            note.contains(
                "set gateway.dongle to the usb_serial of one (bc-usb-dongle-1), which applies at once"
            ),
            "{note}"
        );
        assert!(
            note.contains("an empty answer does not mean an empty network"),
            "{note}"
        );

        s.gateway = GatewayState::Refused {
            port: None,
            why: RefusedWhy::OtherBoard,
            reason: "a node".into(),
        };
        assert!(unseen(&s).unwrap().contains("its port was refused: a node"));

        let mut remote = (*s.settings).clone();
        remote.gateway.mode = GatewayMode::Remote;
        s.settings = std::sync::Arc::new(remote);
        s.gateway = GatewayState::Off;
        s.link = LinkState::Connecting {
            target: "mqtt://hub:1883".into(),
            error: Some("refused".into()),
        };
        assert!(
            unseen(&s)
                .unwrap()
                .contains("cannot reach the remote broker mqtt://hub:1883: refused")
        );
    }
}
