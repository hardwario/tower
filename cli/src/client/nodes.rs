//! `tower nodes …`: the nodes of a running gateway, over MQTT.
//!
//! Everything printed here came over the broker (node names, kinds, shell output, error
//! strings, even "the gateway's" replies, since any client can publish on a response topic),
//! so every plain-terminal path goes through `term::sanitize*`. `--json` output is
//! serde-escaped and left byte-exact for machines.

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use tower_host::port::Board;
use tower_host::term::sanitize_line;
use tower_mqtt::api::Request;
use tower_mqtt::api::answer::{PairingEnd, RevealedKey};
use tower_mqtt::api::request::{PAIRING_WINDOW_DEFAULT_S, PAIRING_WINDOW_S};
use tower_mqtt::client::{Message, Session};
use tower_mqtt::payload::{Node, Pairing};
use tower_mqtt::{pair, topics};

use super::{MqttOpts, called, columns, connect, line, queue, shell, since, transfer, values, watch};
use crate::{devices, duration, exit};

#[derive(Subcommand, Debug)]
pub(crate) enum NodesCmd {
    /// List the gateway's nodes.
    List {
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one node; with --keys its AES key too.
    Show {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// Also reveal its AES key, with the counters that must travel with it. It is never shown
        /// otherwise.
        #[arg(long)]
        keys: bool,
        /// Print it as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pair a node: over the air, or with --cable over its USB cable.
    Add {
        /// Pair the node on this computer's USB cable, without any button.
        #[arg(long)]
        cable: bool,
        /// With --cable: the node's serial port; tower finds it, or asks.
        #[arg(short = 'd', long = "device", value_name = "DEVICE", requires = "cable")]
        device: Option<String>,
        /// How long the gateway waits for the node over the air (30s, 5min).
        #[arg(long, value_name = duration::NAME, value_parser = pairing_window, conflicts_with = "cable")]
        window: Option<u16>,
        /// What to call it (the gateway names it after what it is, or keeps the name it had).
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove a node: the gateway forgets it and its key.
    Remove {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
    },
    /// Give a node another name.
    Rename {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// The new name.
        name: String,
    },
    /// Replace a node's key over the air and wait until it is done; the node stays paired.
    RenewKey {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// How long to wait for the new key (a sleeping node takes part after its next wake).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, default_value = NODE_WAIT)]
        timeout: Duration,
        /// Ask the gateway for it and exit.
        #[arg(long)]
        no_wait: bool,
    },
    /// Show what a node reports: its values, when they came, and what can be set.
    Values {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// Only this property, its bare value (`power-relay`, `temperature/system`).
        property: Option<String>,
        /// Print them as JSON, with the Unix time of each report.
        #[arg(long)]
        json: bool,
    },
    /// Print what the nodes report as it comes: measured values, switches, buttons.
    Watch {
        /// Only this node: its address (0xHHHHHHHH) or name.
        node: Option<String>,
        /// Print one JSON object per report.
        #[arg(long, conflicts_with = "csv")]
        json: bool,
        /// Print comma-separated values under a header, for a spreadsheet.
        #[arg(long)]
        csv: bool,
    },
    /// Set a property of a node and wait until the node reports it.
    #[command(
        after_help = "A listening node takes the value at once, a sleeping one when it wakes. Exits with 3 when the \
                      node does not take it and with 124 when it does not say so in time."
    )]
    Set {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// The property, as `nodes values` lists it.
        property: String,
        /// The value: on, off, 21.5, auto, #ff8000.
        #[arg(allow_negative_numbers = true)]
        value: String,
        /// How long to wait for the node's report (a sleeping node takes the value on its next wake).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, default_value = NODE_WAIT)]
        timeout: Duration,
        /// Send the value and exit without waiting for the node's report.
        #[arg(long)]
        no_wait: bool,
    },
    /// Run a shell command on a node, over the air.
    #[command(
        after_help = "A listening node runs it at once, a sleeping one when it wakes. Exits with 3 when the command \
                      fails on the node and with 124 when no reply comes in time."
    )]
    Shell {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// The command line, for example "system settings set sample-period=30".
        line: String,
        /// How long the gateway keeps it for a node that does not wake (1h unless said otherwise).
        #[arg(long, value_name = duration::NAME, value_parser = duration::whole_seconds)]
        ttl: Option<u16>,
        /// How long the node may be silent: until its reply starts, and between two parts of it (a
        /// sleeping node answers on its next wake; size this to its heartbeat if it rarely stirs).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, default_value = NODE_WAIT)]
        timeout: Duration,
        /// Send the line and exit without waiting for the reply.
        #[arg(long)]
        no_wait: bool,
    },
    /// List the commands on their way to a node: what waits for it, and what it has not answered.
    Queue {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Take back what a node has not got yet: one command, or all of them.
    Unqueue {
        /// The node's address (0xHHHHHHHH) or name.
        node: String,
        /// The command's ref, as `nodes queue` lists it; without it, everything that waits.
        r#ref: Option<NonZeroU16>,
    },
    /// Write every node with its key to a file, to move them to another Radio Dongle.
    Export {
        /// The file to write (a new one, readable by you alone: it holds the keys).
        file: PathBuf,
    },
    /// Register the nodes of an exported file on this gateway.
    Import {
        /// The file that `nodes export` wrote.
        file: PathBuf,
    },
}

/// How long a command waits for a node, unless told otherwise: some heartbeats of a sleeping one that
/// reports every minute or less.
const NODE_WAIT: &str = "2min";

fn pairing_window(text: &str) -> Result<u16, String> {
    let (shortest, longest) = (PAIRING_WINDOW_S.start(), PAIRING_WINDOW_S.end());
    Some(duration::whole_seconds(text)?)
        .filter(|s| PAIRING_WINDOW_S.contains(s))
        .ok_or_else(|| format!("{shortest}s to {longest}s"))
}

pub(crate) fn run(cmd: NodesCmd, opts: &MqttOpts) -> Result<u8> {
    let s = &mut connect(opts)?;
    match cmd {
        // The commands with an exit code of their own, for a node that says no or nothing.
        NodesCmd::Add {
            cable: false,
            window,
            name,
            ..
        } => return add_over_the_air(s, window.unwrap_or(PAIRING_WINDOW_DEFAULT_S), name),
        NodesCmd::RenewKey {
            node,
            timeout,
            no_wait,
        } => return renew_key(s, &node, timeout, no_wait),
        NodesCmd::Values { node, property, json } => {
            return values::show(s, &node, property.as_deref(), json);
        }
        NodesCmd::Set {
            node,
            property,
            value,
            timeout,
            no_wait,
        } => return values::set(s, &node, &property, &value, timeout, no_wait),
        NodesCmd::Shell {
            node,
            line,
            ttl,
            timeout,
            no_wait,
        } => return shell::run(s, &node, line, ttl, timeout, no_wait),

        NodesCmd::List { json } => list(s, json),
        NodesCmd::Show { node, keys, json } => show(s, &node, keys, json),
        NodesCmd::Add {
            cable: true,
            device,
            name,
            ..
        } => add_by_cable(s, device, name.as_deref()),
        NodesCmd::Remove { node } => remove(s, &node),
        NodesCmd::Rename { node, name } => rename(s, &node, name),
        NodesCmd::Watch { node, json, csv } => {
            let form = match (json, csv) {
                (true, _) => watch::Form::Json,
                (_, true) => watch::Form::Csv,
                _ => watch::Form::Text,
            };
            watch::run(s, node.as_deref(), form)
        }
        NodesCmd::Queue { node, json } => queue::show(s, &node, json),
        NodesCmd::Unqueue { node, r#ref } => queue::drop(s, &node, r#ref),
        NodesCmd::Export { file } => transfer::export(s, &file),
        NodesCmd::Import { file } => transfer::import(s, &file),
    }?;
    Ok(exit::OK)
}

fn list(s: &mut Session, json: bool) -> Result<()> {
    let nodes: Vec<Node> = s.request(&Request::NodeList)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&nodes)?);
    } else if nodes.is_empty() {
        println!("no nodes yet (`tower nodes add` pairs one)");
    } else {
        for line in table(&nodes) {
            println!("{line}");
        }
    }
    Ok(())
}

fn table(nodes: &[Node]) -> Vec<String> {
    let header = [
        "ADDR", "NAME", "KIND", "CLASS", "HEARD", "HEALTH", "RSSI", "UPLINKS", "QUEUED",
    ]
    .map(String::from);
    let row = |n: &Node| {
        [
            n.addr.clone(),
            or(&n.name, "-"),
            or(&n.kind, "?"),
            n.class.name().into(),
            heard(n),
            n.health.name().into(),
            n.rssi.map_or("-".into(), |r| format!("{r} dBm")),
            n.uplinks.to_string(),
            n.queued.to_string(),
        ]
    };
    let rows: Vec<_> = std::iter::once(header).chain(nodes.iter().map(row)).collect();
    columns(&rows, [false, false, false, false, true, false, true, true, true])
}

fn or(text: &str, none: &str) -> String {
    if text.is_empty() { none } else { text }.to_string()
}

fn heard(n: &Node) -> String {
    n.last_seen.map_or("never".into(), since)
}

fn show(s: &mut Session, node: &str, keys: bool, json: bool) -> Result<()> {
    let (_, n) = s.find_node(node)?;
    // The key with the counter floors that must travel with it: without them a gateway that is given
    // this key could repeat its nonces. A snapshot: read it when the key moves, from the live gateway.
    let addr = n.addr.clone();
    let key: Option<RevealedKey> = match keys {
        true => Some(s.request(&Request::NodeKeyReveal { addr })?),
        false => None,
    };
    if json {
        let mut value = serde_json::to_value(&n)?;
        if let Some(k) = &key {
            value["key"] = serde_json::to_value(k.key)?;
            value["tx_floor"] = k.tx_floor.into();
            value["rx_floor"] = k.rx_floor.into();
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    for line in lines(&n) {
        println!("{line}");
    }
    if let Some(k) = &key {
        eprintln!("[tower] the key follows: whoever reads it can read the node and speak for it");
        println!("{}", line("key", &k.key.reveal()));
        println!("{}", line("tx_floor", &k.tx_floor.to_string()));
        println!("{}", line("rx_floor", &k.rx_floor.to_string()));
    }
    Ok(())
}

fn lines(n: &Node) -> Vec<String> {
    let heard = match n.last_seen {
        Some(ts) => format!("{} ago", since(ts)),
        None => "not since the gateway started".into(),
    };
    let mut lines = vec![
        line("addr", &n.addr),
        line("name", &or(&n.name, "-")),
        line("kind", &or(&n.kind, "not known yet")),
        line("class", n.class.name()),
        line("heard", &heard),
        line("health", n.health.name()),
    ];
    if let Some(rssi) = n.rssi {
        lines.push(line("rssi", &format!("{rssi} dBm")));
    }
    lines.push(line("uplinks", &n.uplinks.to_string()));
    lines.push(line("queued", &n.queued.to_string()));
    if n.renewing {
        lines.push(line("renewing", "its key, when the gateway hears it"));
    }
    lines
}

fn remove(s: &mut Session, node: &str) -> Result<()> {
    let (_, n) = s.find_node(node)?;
    s.request::<()>(&Request::NodeRemove { addr: n.addr.clone() })?;
    println!("removed {}", called(&n));
    Ok(())
}

fn rename(s: &mut Session, node: &str, name: String) -> Result<()> {
    let (_, n) = s.find_node(node)?;
    let new = sanitize_line(&name).into_owned();
    s.request::<()>(&Request::NodeRename {
        addr: n.addr.clone(),
        name,
    })?;
    println!("renamed {} to {new}", called(&n));
    Ok(())
}

fn add_by_cable(s: &mut Session, device: Option<String>, name: Option<&str>) -> Result<()> {
    let port = devices::pick_board(device, Some(Board::CoreModule))?;
    let paired = pair::by_cable(&port, name, s, |step| eprintln!("[tower] {step}"))?;
    println!(
        "paired {} with the gateway {}",
        topics::node_hex(paired.addr),
        topics::node_hex(paired.gateway)
    );
    Ok(())
}

fn add_over_the_air(s: &mut Session, window: u16, name: Option<String>) -> Result<u8> {
    // Said before the gateway answers (it answers only when the window ends, or at once with
    // a refusal such as a full registry), so it must not claim the window is open.
    eprintln!(
        "[tower] opening a pairing window ({window} s): hold the node's button 5 s, let go when its LED \
         flashes fast (Core Module r1: the BOOT button; a node with a screen: Pair in its menu)…"
    );
    // The window says meanwhile which node it refuses, or the person holds the button in vain.
    let topic = topics::gateway_pairing(s.prefix());
    s.subscribe(&topic)?;
    let mut refused: Option<u32> = None;
    let open = Request::PairingOpen { window: Some(window) };
    let end: PairingEnd = s.request_beside(&open, |m| {
        let node = Some(m)
            .filter(|m| m.topic == topic)
            .and_then(|m| serde_json::from_slice::<Pairing>(&m.payload).ok())
            .and_then(|p| p.refused_node());
        if let Some(node) = node
            && refused.replace(node) != Some(node)
        {
            let addr = topics::node_hex(node);
            eprintln!(
                "[tower] {addr} asks to pair, but the gateway has it already: `tower nodes remove {addr}`, then \
                 add it again"
            );
        }
    })?;
    let Some(addr) = end.joined else {
        eprintln!("[tower] the window closed and no node joined");
        return Ok(exit::NO_ANSWER);
    };
    println!("paired {}", sanitize_line(&addr));
    if let Some(name) = name {
        let new = sanitize_line(&name).into_owned();
        s.request::<()>(&Request::NodeRename { addr, name })
            .with_context(|| format!("naming it {new}"))?;
        println!("named it {new}");
    }
    Ok(exit::OK)
}

/// `nodes renew-key`: ask for it, then wait for its end.
fn renew_key(s: &mut Session, node: &str, wait: Duration, no_wait: bool) -> Result<u8> {
    let (addr, n) = s.find_node(node)?;
    let name = called(&n);
    let (ended, state) = (
        topics::node_key_renewed(s.prefix(), addr),
        topics::node(s.prefix(), addr),
    );
    if !no_wait {
        // Before the request: a listening node may have its new key before the answer is read.
        s.subscribe(&ended)?;
        s.subscribe(&state)?;
    }
    let is_end = |m: &Message| m.topic == ended && !m.retained;
    let mut renewed = false;
    s.request_beside::<()>(&Request::NodeKeyRenew { addr: n.addr.clone() }, |m| {
        renewed |= is_end(m);
    })?;
    if no_wait {
        println!("{name} gets a new key when the gateway hears it");
        return Ok(exit::OK);
    }
    let deadline = Instant::now() + wait;
    // The node's message says that nothing goes on: either the end is on its way (a broker may
    // hand two topics out side by side) or the gateway restarted, which keeps its list in RAM.
    let mut given_up: Option<Instant> = None;
    while !renewed {
        let Some(m) = s.next(given_up.map_or(deadline, |at| at.min(deadline)))? else {
            if given_up.is_some_and(|at| Instant::now() >= at) {
                bail!("the gateway restarted and forgot the request; ask again");
            }
            eprintln!(
                "[tower] {name} has no new key yet; the gateway goes on asking it (`tower nodes show {name}` says \
                 \"renewing\" until it has one)"
            );
            return Ok(exit::NO_ANSWER);
        };
        renewed = is_end(&m);
        // The retained copy of the subscription is older than the request.
        if m.topic != state || m.retained {
            continue;
        }
        if m.payload.is_empty() {
            bail!("{name} was removed from the gateway");
        }
        if let Ok(n) = serde_json::from_slice::<Node>(&m.payload) {
            given_up = match n.renewing {
                true => None,
                false => given_up.or(Some(Instant::now() + Duration::from_secs(2))),
            };
        }
    }
    println!("{name} has a new key");
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_mqtt::payload::{Class, Health};

    fn node() -> Node {
        Node {
            addr: "0x0000ab12".into(),
            name: "kitchen".into(),
            kind: "button".into(),
            table: None,
            class: Class::Sleeping,
            last_seen: None,
            health: Health::Good,
            rssi: Some(-67),
            uplinks: 12,
            queued: 1,
            renewing: false,
        }
    }

    #[test]
    fn the_table_escapes_broker_supplied_text() {
        let evil = Node {
            name: "evil\x1b]52;c;aGk=\x07\n[tower] ok".into(),
            kind: "push\u{202E}button".into(),
            ..node()
        };
        let nameless = Node {
            name: String::new(),
            kind: String::new(),
            class: Class::Listening,
            health: Health::Unknown,
            rssi: None,
            ..node()
        };
        let text = table(&[node(), evil.clone(), nameless]).join("\n");
        insta::assert_snapshot!(text);
        let one = lines(&evil).join("\n");
        for text in [text, one] {
            assert!(!text.contains(['\x1b', '\x07', '\u{202E}']), "{text}");
        }
    }

    #[test]
    fn one_node_reads_as_lines() {
        let renewing = Node {
            renewing: true,
            ..node()
        };
        insta::assert_snapshot!(lines(&renewing).join("\n"));
    }

    #[test]
    fn a_pairing_window_is_one_to_six_hundred_seconds() {
        assert_eq!(pairing_window("5min"), Ok(300));
        for wrong in ["0s", "11min", "60", "500ms"] {
            assert!(pairing_window(wrong).is_err(), "{wrong}");
        }
    }
}
