//! `tower nodes values` and `tower nodes set`: a node's properties over MQTT, read from what the
//! bridge retains (`nodes/{addr}/state/...`) and set the way any MQTT client does
//! (`nodes/{addr}/set/{prop}`). The bridge answers no set: it refuses a wrong one in its own log
//! and the node's report confirms a good one, so what can be checked is checked here first, by the
//! same tables and the same parser.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rumqttc::{Event as MqttEvent, Incoming, QoS};
use tower_host::term::sanitize_line;
use tower_mqtt::payload::{self, Node, State};
use tower_mqtt::topics;
use tower_protocol::props::{Access, Prop};
use tower_protocol::table::Table;

use super::Session;
use crate::props::{ordered, parse, takes, text, typed};
use crate::ui::ago;
use crate::{EXIT_DEVICE_TIMEOUT, EXIT_ERROR, EXIT_OK};

/// The node as its owner calls it.
fn called(node: &Node) -> String {
    sanitize_line(if node.name.is_empty() {
        &node.addr
    } else {
        &node.name
    })
    .into_owned()
}

pub(super) fn show(s: &mut Session, node: &str, property: Option<&str>, json: bool) -> Result<u8> {
    let (node, states) = s.read_node(node)?;
    let table = node.known_table();
    let Some(property) = property else {
        if json {
            println!("{}", serde_json::to_string_pretty(&states)?);
        } else if states.is_empty() {
            println!("{} has not reported anything yet", called(&node));
        } else {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            for line in lines(table, &states, now) {
                println!("{line}");
            }
        }
        return Ok(EXIT_OK);
    };
    match states.get(property) {
        Some(state) if json => println!("{}", serde_json::to_string_pretty(state)?),
        Some(state) => {
            let prop = table.and_then(|t| t.prop_named(property));
            println!("{}", sanitize_line(&typed(prop, &state.value)));
        }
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
            return Ok(EXIT_ERROR);
        }
    }
    Ok(EXIT_OK)
}

/// The values as a table, in the order the gateway's screen has them: what the node measures and
/// does, then its settings. What was never reported is left out (a sensor that is not fitted), but
/// for what can be set. A property the node's table does not have (or every one, if the table is not
/// known) comes last, as it is.
fn lines(table: Option<&'static Table>, states: &BTreeMap<String, State>, now: u64) -> Vec<String> {
    let known: Vec<&'static Prop> = table.map(|t| ordered(t).collect()).unwrap_or_default();
    let rows = known
        .iter()
        .filter(|p| p.access.settable_over_radio() || states.contains_key(p.name))
        .map(|p| (p.name, Some(*p)))
        .chain(
            states
                .keys()
                .filter(|name| !known.iter().any(|p| p.name == **name))
                .map(|name| (name.as_str(), None)),
        );
    let mut lines = vec![["PROPERTY", "VALUE", "AGE", "TAKES"].map(String::from)];
    lines.extend(rows.map(|(name, prop)| {
        let state = states.get(name);
        [
            sanitize_line(name).into_owned(),
            state.map_or("-".into(), |s| sanitize_line(&text(prop, &s.value)).into_owned()),
            state.map_or("-".into(), |s| ago(now.saturating_sub(s.ts))),
            prop.map(|p| sanitize_line(&takes_here(p)).into_owned())
                .unwrap_or_default(),
        ]
    }));
    let width = |column: usize| lines.iter().map(|l| l[column].chars().count()).max().unwrap_or(0);
    let [names, values, ages] = [0, 1, 2].map(width);
    lines
        .iter()
        .map(|[name, value, age, takes]| {
            format!("{name:<names$}  {value:<values$}  {age:>ages$}  {takes}")
                .trim_end()
                .to_string()
        })
        .collect()
}

/// What can be set, and to what; nothing for what the node only reports.
fn takes_here(prop: &Prop) -> String {
    match prop.access {
        Access::Control | Access::Param => takes(prop),
        Access::LocalParam => "(over the node's USB cable only)".into(),
        Access::State | Access::Event => String::new(),
    }
}

/// What the bridge would refuse, said here: it answers a set only in its own log.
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
        Access::Control | Access::Param => {}
        Access::LocalParam => bail!(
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
    s.client
        .publish(
            topics::node_set(&s.prefix, addr, prop.name),
            QoS::AtLeastOnce,
            false,
            prop.ty.display(wire).to_string(),
        )
        .context("publishing the value")?;
    if no_wait {
        s.flush()?;
        println!("sent to {}", called(&node));
        return Ok(EXIT_OK);
    }
    eprintln!(
        "[tower] sent; waiting for {} to report it{}…",
        called(&node),
        if node.sleeping {
            " (it takes the value when it next wakes; Ctrl-C to stop waiting)"
        } else {
            ""
        }
    );
    // Read back what the node says, not what was sent: the report may still be one from before.
    let topic = topics::node_state(&s.prefix, addr, prop.name);
    let wanted = payload::prop_value(&prop.ty, wire);
    let deadline = Instant::now() + timeout;
    loop {
        match s
            .connection
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) if p.topic == topic => {
                if let Ok(state) = serde_json::from_slice::<State>(&p.payload)
                    && state.value == wanted
                {
                    println!("{} {}", prop.name, sanitize_line(&text(Some(prop), &state.value)));
                    return Ok(EXIT_OK);
                }
            }
            Ok(Ok(_)) if Instant::now() < deadline => {}
            Ok(Err(e)) => bail!("broker connection lost: {e}"),
            Ok(Ok(_)) | Err(_) => {
                eprintln!(
                    "[tower] {} has not reported it within the wait window. The gateway keeps the value \
                     up to an hour for a node that sleeps or is out of reach; a node without the module \
                     it is for never reports it",
                    called(&node)
                );
                return Ok(EXIT_DEVICE_TIMEOUT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tower_mqtt::tables;

    use super::*;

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
            ("color", 0xff00.into()),
            ("heartbeat", 900.into()),
            ("newer", "than this tower".into()),
            ("power-relay", true.into()),
            ("temperature/system", serde_json::json!(21.5)),
        ]);
        insta::assert_snapshot!(lines(Table::standard_named("control"), &states, 1042).join("\n"));
        // A table this `tower` does not know: as it came.
        insta::assert_snapshot!(lines(None, &states, 900).join("\n"));
    }

    #[test]
    fn what_came_over_the_broker_is_escaped() {
        let states = states(&[("evil\x1b[2J", "a\nb\x07".into())]);
        let text = lines(None, &states, 1000).concat();
        assert!(!text.contains(|c: char| c.is_control()), "{text:?}");
    }

    #[test]
    fn a_node_of_no_known_table_takes_no_set() {
        let node = |kind: &str| Node {
            addr: "0x0000ab12".into(),
            name: String::new(),
            kind: kind.into(),
            table: Table::standard_named(kind).map(|t| tables::hex(t.fingerprint)),
            sleeping: true,
            unnamed: false,
            last_seen: None,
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
