//! `tower nodes watch`: what the nodes report, as it comes, one line per value or event: to read,
//! as JSON, or as CSV to open in a spreadsheet. It runs until it is stopped (Ctrl-C), and across a
//! broker that goes away and comes back.

use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tower_host::term::sanitize_line;
use tower_mqtt::client::{Heard, Message, Session, take_table};
use tower_mqtt::payload::{Node, PropEvent, State, Status};
use tower_mqtt::topics::{self, Published};

use crate::props::{plain, text, unit};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Text,
    Json,
    Csv,
}

/// One value or event of a node.
struct Report<'a> {
    ts: u64,
    addr: u32,
    node: Option<&'a Node>,
    property: &'a str,
    value: &'a serde_json::Value,
    what: What,
}

/// What a report is, called as its topic is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    State,
    Setting,
    /// With the node's running count of it.
    Event(u32),
}

impl What {
    fn name(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Setting => "setting",
            Self::Event(_) => "event",
        }
    }
}

/// `time` is this computer's, written out for the spreadsheet; the rest is called as in the JSON.
const CSV_HEADER: &str = "time,addr,name,type,property,value,unit";

impl Report<'_> {
    fn line(&self, form: Form) -> String {
        let prop = self
            .node
            .and_then(Node::known_table)
            .and_then(|t| t.prop_named(self.property));
        let name = self.node.map_or("", |n| n.name.as_str());
        let addr = topics::node_hex(self.addr);
        let time = i64::try_from(self.ts)
            .ok()
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .unwrap_or_default()
            .with_timezone(&chrono::Local);
        match form {
            Form::Text => {
                let name = sanitize_line(if name.is_empty() { &addr } else { name });
                let value = text(prop, self.value);
                format!(
                    "{}  {name:<12}  {:<22}  {}",
                    time.format("%H:%M:%S"),
                    sanitize_line(self.property),
                    sanitize_line(&value)
                )
            }
            Form::Json => {
                let mut report = serde_json::json!({
                    "ts": self.ts,
                    "addr": addr,
                    "name": name,
                    "type": self.what.name(),
                    "property": self.property,
                    "value": self.value,
                    "unit": unit(prop),
                });
                if let What::Event(count) = self.what {
                    report["count"] = count.into();
                }
                report.to_string()
            }
            Form::Csv => {
                let value = match self.value {
                    serde_json::Value::Number(n) => n.to_string(),
                    other => field(&plain(other)),
                };
                format!(
                    "{},{addr},{},{},{},{value},{}",
                    time.format("%Y-%m-%d %H:%M:%S"),
                    field(name),
                    self.what.name(),
                    field(self.property),
                    field(unit(prop))
                )
            }
        }
    }
}

/// A CSV field of text that came over the broker: quoted when it holds a comma or a quote, and
/// never a formula to the spreadsheet that opens it.
fn field(text: &str) -> String {
    let mut text = sanitize_line(text).into_owned();
    if text.starts_with(['=', '+', '-', '@']) {
        text.insert(0, '\'');
    }
    if text.contains([',', '"']) {
        text = format!("\"{}\"", text.replace('"', "\"\""));
    }
    text
}

/// What was heard so far: who the nodes are, and the last message of every topic.
struct Watch {
    prefix: String,
    form: Form,
    only: Option<u32>,
    nodes: HashMap<u32, Node>,
    last: HashMap<String, Vec<u8>>,
}

impl Watch {
    /// The line to print for `p`; `None` for what is no news: a message that repeats the last one
    /// of its topic (a value the broker retained, given again after a reconnect; a redelivery).
    fn hear(&mut self, p: &Message) -> Option<String> {
        if self.last.get(&p.topic).is_some_and(|last| *last == p.payload) {
            return None;
        }
        self.last.insert(p.topic.clone(), p.payload.clone());
        let wanted = |addr| self.only.is_none_or(|only| only == addr);
        let report = |addr, property: &str, ts, value: &serde_json::Value, what| {
            Report {
                ts,
                addr,
                node: self.nodes.get(&addr),
                property,
                value,
                what,
            }
            .line(self.form)
        };
        match topics::classify_published(&self.prefix, &p.topic) {
            Published::Node(addr) => {
                match serde_json::from_slice(&p.payload) {
                    Ok(node) => self.nodes.insert(addr, node),
                    Err(_) => self.nodes.remove(&addr),
                };
                None
            }
            Published::State(addr, prop) if wanted(addr) => {
                let state: State = serde_json::from_slice(&p.payload).ok()?;
                Some(report(addr, &prop, state.ts, &state.value, What::State))
            }
            Published::Setting(addr, prop) if wanted(addr) => {
                let state: State = serde_json::from_slice(&p.payload).ok()?;
                Some(report(addr, &prop, state.ts, &state.value, What::Setting))
            }
            Published::Event(addr, prop) if wanted(addr) => {
                let event: PropEvent = serde_json::from_slice(&p.payload).ok()?;
                Some(report(
                    addr,
                    &prop,
                    event.ts,
                    &event.value,
                    What::Event(event.count),
                ))
            }
            // Of a node whose app the bridge did not know until now.
            Published::Table(_) => {
                take_table(&self.prefix, p);
                None
            }
            Published::Status => {
                let status: Status = serde_json::from_slice(&p.payload).ok()?;
                eprintln!("[tower] the gateway is {}", status.state.name());
                None
            }
            _ => None,
        }
    }
}

pub(super) fn run(s: &mut Session, node: Option<&str>, form: Form) -> Result<()> {
    let only = match node {
        Some(node) => Some(s.find_node(node)?.0),
        None => None,
    };
    let prefix = s.prefix().to_string();
    let nodes = match only {
        Some(addr) => topics::node(&prefix, addr),
        None => format!("{prefix}nodes/+"),
    };
    let filters = [
        nodes.clone(),
        format!("{nodes}/state/#"),
        format!("{nodes}/setting/#"),
        format!("{nodes}/event/+"),
        topics::gateway_status(&prefix),
    ];
    let mut watch = Watch {
        prefix,
        form,
        only,
        nodes: HashMap::new(),
        last: HashMap::new(),
    };
    let mut out = std::io::stdout();
    let mut print = |line: &str| match writeln!(out, "{line}") {
        // Nobody reading on (`| head`): done.
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(false),
        done => done.map(|()| true).context("writing the report"),
    };
    if form == Form::Csv && !print(CSV_HEADER)? {
        return Ok(());
    }
    // What the broker holds is from before: remembered, not printed.
    let registry = s.gather(&filters, |p| {
        watch.last.insert(p.topic.clone(), p.payload.clone());
    })?;
    for node in registry {
        if let Some(addr) = topics::parse_node_hex(&node.addr) {
            watch.nodes.insert(addr, node);
        }
    }
    eprintln!("[tower] watching; Ctrl-C ends it…");
    let mut lost = false;
    loop {
        match s.listen(Instant::now() + Duration::from_secs(60)) {
            Heard::Message(m) => {
                if let Some(line) = watch.hear(&m)
                    && !print(&line)?
                {
                    return Ok(());
                }
            }
            Heard::Silence => {}
            // Listening on connects again.
            Heard::Lost(why) => {
                if !lost {
                    eprintln!(
                        "[tower] broker connection lost, reconnecting: {}",
                        sanitize_line(&why)
                    );
                }
                lost = true;
                std::thread::sleep(Duration::from_secs(1));
            }
            Heard::Back => {
                eprintln!("[tower] connected again");
                lost = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tower_mqtt::payload::{Class, Health};
    use tower_mqtt::tables;
    use tower_protocol::table::Table;

    use super::*;

    const NODE: &str = "tower/nodes/0x0000ab12";

    fn table_of(kind: &str) -> Option<String> {
        Table::standard_named(kind).map(|t| tables::hex(t.fingerprint))
    }

    fn watch(form: Form) -> Watch {
        let node = Node {
            addr: "0x0000ab12".into(),
            name: "=hall, \"north\"\x1b[2J".into(),
            kind: "climate".into(),
            table: table_of("climate"),
            class: Class::Sleeping,
            last_seen: None,
            health: Health::Unknown,
            rssi: None,
            uplinks: 0,
            queued: 0,
            renewing: false,
        };
        Watch {
            prefix: "tower/".into(),
            form,
            only: None,
            nodes: HashMap::from([(0xAB12, node)]),
            last: HashMap::new(),
        }
    }

    fn publish(topic: &str, payload: &str) -> Message {
        Message {
            topic: topic.into(),
            payload: payload.into(),
            retained: false,
        }
    }

    /// The line without its time, which is this computer's.
    fn untimed(line: Option<String>) -> String {
        let line = line.expect("a line");
        line.split_once([',', ' ']).unwrap().1.to_string()
    }

    #[test]
    fn a_report_is_a_line_in_each_form() {
        let state = publish(
            &format!("{NODE}/state/temperature/climate"),
            r#"{"value":21.5,"ts":1700000000}"#,
        );
        let event = publish(
            &format!("{NODE}/event/button"),
            r#"{"value":"click","count":7,"counter":9,"ts":1700000000}"#,
        );
        assert_eq!(
            untimed(watch(Form::Text).hear(&state)).trim_start(),
            "=hall, \"north\"\\x1b[2J  temperature/climate     21.5 °C"
        );
        let mut csv = watch(Form::Csv);
        assert!(
            csv.hear(&state)
                .unwrap()
                .ends_with(",0x0000ab12,\"'=hall, \"\"north\"\"\\x1b[2J\",state,temperature/climate,21.5,°C")
        );
        assert!(csv.hear(&event).unwrap().ends_with(",event,button,click,"));
        let setting = publish(
            &format!("{NODE}/setting/sample-period"),
            r#"{"value":60,"ts":1700000000}"#,
        );
        assert!(
            csv.hear(&setting)
                .unwrap()
                .ends_with(",setting,sample-period,60,s")
        );
        let json =
            |p| serde_json::from_str::<serde_json::Value>(&watch(Form::Json).hear(p).unwrap()).unwrap();
        assert_eq!(
            json(&event),
            serde_json::json!({
                "ts": 1_700_000_000, "addr": "0x0000ab12", "name": "=hall, \"north\"\u{1b}[2J", "type": "event",
                "property": "button", "value": "click", "unit": "", "count": 7
            })
        );
        assert_eq!(
            (&json(&state)["value"], json(&state).get("count")),
            (&21.5.into(), None)
        );
    }

    #[test]
    fn only_news_is_printed() {
        let mut watch = watch(Form::Text);
        let topic = format!("{NODE}/state/led");
        let first = publish(&topic, r#"{"value":true,"ts":1700000000}"#);
        assert!(watch.hear(&first).is_some());
        assert_eq!(watch.hear(&first), None, "retained, given again");
        assert!(
            watch
                .hear(&publish(&topic, r#"{"value":true,"ts":1700000060}"#))
                .is_some()
        );
        for (topic, payload) in [
            (topic.as_str(), ""), // the property is gone
            ("tower/nodes/0x0000ab12/uplink", "{}"),
            ("elsewhere/nodes/0x0000ab12/state/led", r#"{"value":true,"ts":1}"#),
        ] {
            assert_eq!(watch.hear(&publish(topic, payload)), None, "{topic}");
        }

        // Of one node only; a node's new name counts from its next report on.
        watch.only = Some(0xCD34);
        assert_eq!(
            watch.hear(&publish(&topic, r#"{"value":false,"ts":1700000120}"#)),
            None
        );
        let lamp = format!(
            r#"{{"addr":"0x0000cd34","name":"lamp","kind":"actuator","table":"{}","class":"listening","last_seen":null,"health":"good","rssi":-60,"uplinks":1,"queued":0,"renewing":false}}"#,
            table_of("actuator").unwrap()
        );
        assert_eq!(watch.hear(&publish("tower/nodes/0x0000cd34", &lamp)), None);
        let line = untimed(watch.hear(&publish(
            "tower/nodes/0x0000cd34/state/strip-color",
            r##"{"value":"#00ff00","ts":1700000000}"##,
        )));
        assert!(line.contains("lamp ") && line.ends_with("#00ff00"), "{line}");
    }
}
