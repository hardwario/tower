//! `tower nodes values` and `tower nodes set`: a node's properties over MQTT, read from what the
//! bridge retains (`nodes/{addr}/state/...` and `setting/...`) and set the way any MQTT client does
//! (`nodes/{addr}/set/{prop}`). A set has no answer of its own: the node's report confirms it, and
//! `nodes/{addr}/rejected/{prop}` says that it will not reach the node. What can be checked is checked
//! here first, by the same tables and the same parser, which can say more.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use tower_host::term::sanitize_line;
use tower_mqtt::client::Session;
use tower_mqtt::payload::{self, Class, Node, Rejected, State};
use tower_mqtt::topics;
use tower_protocol::props::{Access, Prop};
use tower_protocol::table::Table;

use super::{called, columns, since};
use crate::exit;
use crate::props::{ordered, parse, plain, takes, text};

pub(super) fn show(s: &mut Session, node: &str, property: Option<&str>, json: bool) -> Result<u8> {
    let (node, states) = s.read_node(node)?;
    let table = node.known_table();
    let Some(property) = property else {
        if json {
            println!("{}", serde_json::to_string_pretty(&states)?);
        } else if states.is_empty() {
            println!("{} has not reported anything yet", called(&node));
        } else {
            for line in lines(table, &states, since) {
                println!("{line}");
            }
        }
        return Ok(exit::OK);
    };
    match states.get(property) {
        Some(state) if json => println!("{}", serde_json::to_string_pretty(state)?),
        Some(state) => println!("{}", sanitize_line(&plain(&state.value))),
        None => {
            if let Some(table) = table
                && table
                    .prop_named(property)
                    .is_none_or(|p| p.access == Access::Event)
            {
                let known: Vec<&str> = states.keys().map(String::as_str).collect();
                bail!(
                    "{} ({}) has no value \"{}\" (it reports: {})",
                    called(&node),
                    table.name,
                    sanitize_line(property),
                    sanitize_line(&known.join(", "))
                );
            }
            eprintln!(
                "[tower] {} has not reported {} yet",
                called(&node),
                sanitize_line(property)
            );
            return Ok(exit::ERROR);
        }
    }
    Ok(exit::OK)
}

/// The values as a table, in the order the gateway's screen has them: what the node measures and
/// does, then its settings. What was never reported is left out (a sensor that is not fitted), but
/// for what can be set. A property the node's table does not have (or every one, if the table is not
/// known) comes last, as it is.
fn lines(
    table: Option<&'static Table>,
    states: &BTreeMap<String, State>,
    since: impl Fn(u64) -> String,
) -> Vec<String> {
    let known: Vec<&'static Prop> = table.map(|t| ordered(t).collect()).unwrap_or_default();
    let named = known
        .iter()
        .filter(|p| p.access.settable_over_radio() || states.contains_key(p.name))
        .map(|p| (p.name, Some(*p)))
        .chain(
            states
                .keys()
                .filter(|name| !known.iter().any(|p| p.name == **name))
                .map(|name| (name.as_str(), None)),
        );
    let mut rows = vec![["PROPERTY", "VALUE", "AGE", "TAKES"].map(String::from)];
    rows.extend(named.map(|(name, prop)| {
        let state = states.get(name);
        [
            name.to_string(),
            state.map_or("-".into(), |s| text(prop, &s.value)),
            state.map_or("-".into(), |s| since(s.ts)),
            prop.map(takes_here).unwrap_or_default(),
        ]
    }));
    columns(&rows, [false, false, true, false])
}

/// What can be set, and to what; nothing for what the node only reports.
fn takes_here(prop: &Prop) -> String {
    match prop.access {
        Access::Control | Access::Setting { .. } => takes(prop),
        Access::LocalSetting { .. } => "(over the node's USB cable only)".into(),
        Access::State | Access::Event => String::new(),
    }
}

/// What the bridge would reject, said here with what the node does take.
fn check(node: &Node, property: &str, value: &str) -> Result<(&'static Prop, i32)> {
    let Some(table) = node.known_table() else {
        if node.kind.is_empty() {
            bail!(
                "the gateway does not know yet what {} is: it says so at its next contact",
                called(node)
            );
        }
        if node.fingerprint().is_some() {
            bail!(
                "the gateway does not know yet what can be set on {}: it has asked it, and a node that \
                 sleeps answers at its next contact",
                called(node)
            );
        }
        bail!(
            "{} is a \"{}\", which has no properties to set (try `tower nodes shell`)",
            called(node),
            sanitize_line(&node.kind)
        );
    };
    let settable = || {
        ordered(table)
            .filter(|p| p.access.settable_over_radio())
            .map(|p| p.name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let Some(prop) = table.prop_named(property) else {
        bail!(
            "{} ({}) has no property \"{}\" (it takes: {})",
            called(node),
            table.name,
            sanitize_line(property),
            settable()
        );
    };
    match prop.access {
        Access::Control | Access::Setting { .. } => {}
        Access::LocalSetting { .. } => bail!(
            "{property} is set over the node's USB cable only: `tower exec \"system settings set {property}=...\"`"
        ),
        Access::State | Access::Event => bail!(
            "{property} is what the node reports, not a setting (it takes: {})",
            settable()
        ),
    }
    match parse(prop, value) {
        Some(wire) => Ok((prop, wire)),
        None => bail!(
            "{property} takes {}, not \"{}\"",
            takes(prop),
            sanitize_line(value)
        ),
    }
}

pub(super) fn set(
    s: &mut Session,
    node: &str,
    property: &str,
    value: &str,
    timeout: Duration,
    no_wait: bool,
) -> Result<u8> {
    let (node, _) = s.read_node(node)?;
    let (prop, wire) = check(&node, property, value)?;
    let Some(addr) = topics::parse_node_hex(&node.addr) else {
        bail!("the gateway's registry has a malformed address");
    };
    let wanted = payload::prop_value(&prop.ty, wire);
    let rejections = topics::node_rejected(s.prefix(), addr, prop.name);
    if !no_wait {
        s.subscribe(&rejections)?;
    }
    let value = wanted.to_string().into_bytes();
    s.publish(&topics::node_set(s.prefix(), addr, prop.name), value)?;
    if no_wait {
        println!("sent to {}", called(&node));
        return Ok(exit::OK);
    }
    eprintln!(
        "[tower] sent; waiting for {} to report it{}…",
        called(&node),
        if node.class == Class::Sleeping {
            " (it takes the value when it next wakes; Ctrl-C to stop waiting)"
        } else {
            ""
        }
    );
    // Read back what the node says, not what was sent: the report may still be one from before.
    let reports = topics::node_prop(s.prefix(), addr, prop);
    let deadline = Instant::now() + timeout;
    while let Some(m) = s.next(deadline)? {
        if m.topic == reports
            && let Ok(state) = serde_json::from_slice::<State>(&m.payload)
            && state.value == wanted
        {
            println!("{} {}", prop.name, sanitize_line(&text(Some(prop), &state.value)));
            return Ok(exit::OK);
        }
        if m.topic == rejections
            && !m.retained
            && let Ok(rejected) = serde_json::from_slice::<Rejected>(&m.payload)
            && rejected.value == wanted
        // not another client's
        {
            let why = rejected.error.to_string();
            eprintln!(
                "[tower] {} did not get it: {}",
                called(&node),
                sanitize_line(&why)
            );
            return Ok(exit::of_node(rejected.error.code));
        }
    }
    eprintln!(
        "[tower] {} has not reported it in time. The gateway keeps the value up to an hour for a node that \
         sleeps or is out of reach; a node without the module it is for never reports it",
        called(&node)
    );
    Ok(exit::NO_ANSWER)
}

#[cfg(test)]
mod tests {
    use tower_mqtt::payload::Health;
    use tower_mqtt::tables;

    use super::*;

    /// [`since`] as it is at `now`.
    fn at(now: u64) -> impl Fn(u64) -> String {
        move |ts| crate::ui::ago(now.saturating_sub(ts))
    }

    fn states(values: &[(&str, serde_json::Value)]) -> BTreeMap<String, State> {
        values
            .iter()
            .map(|(name, value)| {
                let state = State {
                    value: value.clone(),
                    ts: 1000,
                };
                (name.to_string(), state)
            })
            .collect()
    }

    #[test]
    fn the_table_reads_as_the_screen_does() {
        let states = states(&[
            ("band", "eu868".into()),
            ("strip-color", "#00ff00".into()),
            ("heartbeat", 900.into()),
            ("newer", "than this tower".into()),
            ("power-relay", true.into()),
            ("temperature/system", serde_json::json!(21.5)),
        ]);
        insta::assert_snapshot!(lines(Table::standard_named("actuator"), &states, at(1042)).join("\n"));
        // A table this `tower` does not know: as it came.
        insta::assert_snapshot!(lines(None, &states, at(900)).join("\n"));
    }

    #[test]
    fn what_came_over_the_broker_is_escaped() {
        let states = states(&[("evil\x1b[2J", "a\nb\x07".into())]);
        let text = lines(None, &states, at(1000)).concat();
        assert!(!text.contains(|c: char| c.is_control()), "{text:?}");
    }

    #[test]
    fn a_node_of_no_known_table_takes_no_set() {
        let node = |kind: &str| Node {
            addr: "0x0000ab12".into(),
            name: String::new(),
            kind: kind.into(),
            table: Table::standard_named(kind).map(|t| tables::hex(t.fingerprint)),
            class: Class::Sleeping,
            last_seen: None,
            health: Health::Unknown,
            rssi: None,
            uplinks: 0,
            queued: 0,
            renewing: false,
        };
        let why = |kind: &str| check(&node(kind), "led", "on").unwrap_err().to_string();
        assert!(why("").contains("does not know yet what 0x0000ab12 is"));
        assert!(why("custom").contains("is a \"custom\", which has no properties to set"));
        let asked = Node {
            table: Some("0x00000bad".into()),
            ..node("custom")
        };
        let why = check(&asked, "led", "on").unwrap_err().to_string();
        assert!(
            why.contains("does not know yet what can be set on 0x0000ab12"),
            "{why}"
        );
        assert_eq!(check(&node("climate"), "led", "on").unwrap().1, 1);
    }
}
