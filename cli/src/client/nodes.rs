//! `tower nodes …`: node management against a running gateway, over MQTT.
//!
//! Everything printed here came over the broker (node names, kinds, shell output, error
//! strings, even "the gateway's" replies, since any client can publish on a response topic),
//! so every plain-terminal path goes through `term::sanitize*`. `--json` output is
//! serde-escaped and left byte-exact for machines.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use rumqttc::{Event as MqttEvent, Incoming, QoS};

use crate::render::device_text;
use crate::{EXIT_DEVICE_TIMEOUT, EXIT_ERROR, EXIT_OK};
use tower_host::term::sanitize_line;
use tower_mqtt::engine::PAIRING_SLACK_S;
use tower_mqtt::payload::{Node, Pairing, PendingEntry, ShellReq, ShellRsp};
use tower_mqtt::topics;

use super::{MqttOpts, RESPONSE_TIMEOUT_MS, Session, connect};

#[derive(Subcommand, Debug)]
pub(crate) enum NodesCmd {
    /// List the gateway's registered nodes.
    List {
        /// Emit the raw JSON registry instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Show one node (add --keys to reveal its AES key).
    Show {
        /// Node id (0xHHHHHHHH) or name.
        node: String,
        /// Also reveal the node's AES key (it is never shown otherwise).
        #[arg(long)]
        keys: bool,
        #[arg(long)]
        json: bool,
    },
    /// Pair a new node: over the air (--ota) or over its USB cable (--port).
    Add {
        /// Open the gateway's pairing window, then hold the node's button for 5 s.
        #[arg(long, conflicts_with = "port")]
        ota: bool,
        /// Cable pairing: the serial port of the NODE to provision.
        #[arg(long, value_name = "SERIAL")]
        port: Option<String>,
        /// OTA window length in seconds.
        #[arg(long, value_name = "S", default_value_t = 60, requires = "ota")]
        window: u16,
        /// Friendly name to assign (default: auto-named from the node's firmware).
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove (unpair) a node.
    Remove { node: String },
    /// Rename a node.
    Rename { node: String, name: String },
    /// Replace a node's link key over the air and wait until it is done; the node stays paired.
    RenewKey {
        /// Node id (0xHHHHHHHH) or name.
        node: String,
        /// How long to wait for the new key in ms (a sleeping node takes part after its next wake).
        #[arg(long, value_name = "MS", default_value_t = 120_000)]
        timeout: u64,
        /// Ask the gateway for it and exit.
        #[arg(long)]
        no_wait: bool,
    },
    /// Show what a node reports: its values, when they came, and what can be set.
    Values {
        /// Node id (0xHHHHHHHH) or name.
        node: String,
        /// Only this property, its bare value (`power-relay`, `temperature/system`).
        property: Option<String>,
        /// Emit the values as JSON, with the Unix time of each report.
        #[arg(long)]
        json: bool,
    },
    /// Print what the nodes report as it comes: measured values, switches, buttons.
    Watch {
        /// Only this node: its id (0xHHHHHHHH) or name.
        node: Option<String>,
        /// Print one JSON object per report.
        #[arg(long, conflicts_with = "csv")]
        json: bool,
        /// Print comma-separated values under a header, for a spreadsheet.
        #[arg(long)]
        csv: bool,
    },
    /// Set a property of a node and wait until the node reports it (a listening node takes it at once, a sleeping one when it wakes).
    Set {
        /// Node id (0xHHHHHHHH) or name.
        node: String,
        /// The property, as `nodes values` lists it.
        property: String,
        /// The value: on, off, 21.5, auto, 0xff8000.
        #[arg(allow_negative_numbers = true)]
        value: String,
        /// How long to wait for the node's report in ms (a sleeping node takes the value on its next wake).
        #[arg(long, value_name = "MS", default_value_t = 120_000)]
        timeout: u64,
        /// Send the value and exit without waiting for the node's report.
        #[arg(long)]
        no_wait: bool,
    },
    /// Run a remote shell command on a node (a listening node runs it at once, a sleeping one when it wakes).
    Shell {
        node: String,
        /// The command line, e.g. "system settings set therm-period=30".
        line: String,
        /// Queue TTL in seconds (0 = gateway default, 1 h).
        #[arg(long, value_name = "S", default_value_t = 0)]
        ttl: u16,
        /// How long the node may be silent, in ms: until its reply starts, and between two parts of
        /// it (a sleeping node answers on its next wake; size this to its heartbeat if it rarely
        /// stirs).
        #[arg(long, value_name = "MS", default_value_t = 120_000)]
        timeout: u64,
        /// Enqueue and exit without waiting for the reply.
        #[arg(long)]
        no_wait: bool,
    },
    /// List a node's pending remote commands (queued on the gateway, or delivered and awaiting the
    /// node's reply).
    Pending {
        node: String,
        #[arg(long)]
        json: bool,
    },
    /// Drop a queued remote command by its ref (see `nodes pending`).
    Dequeue { node: String, r#ref: u16 },
}

pub(crate) fn run(cmd: NodesCmd, opts: MqttOpts) -> Result<u8> {
    dispatch(cmd, &opts).or_else(|e| Ok(super::report(&e)))
}

fn dispatch(cmd: NodesCmd, opts: &MqttOpts) -> Result<u8> {
    let mut opts = opts.clone();
    if matches!(
        cmd,
        NodesCmd::Shell { .. } | NodesCmd::Set { .. } | NodesCmd::RenewKey { .. }
    ) {
        // Their own `--timeout` is the wait for the NODE, but one name is one flag to clap: the
        // value comes here too. A gateway that is not there must not be waited for as long as a
        // node that sleeps.
        opts.timeout = RESPONSE_TIMEOUT_MS;
    }
    let mut s = connect(&opts)?;
    match cmd {
        NodesCmd::List { json } => {
            let nodes = node_list(&mut s)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&nodes)?);
            } else {
                print_table(&nodes);
            }
            Ok(EXIT_OK)
        }
        NodesCmd::Show { node, keys, json } => {
            let id = s.resolve_node(&node)?;
            let nodes = node_list(&mut s)?;
            let Some(n) = nodes.iter().find(|n| n.addr == topics::node_hex(id)) else {
                bail!("node vanished from the registry");
            };
            // The key with the counter floors that must travel with it (a `node_add` of this key
            // on another gateway passes them back: without them that gateway could repeat the
            // key's nonces). A snapshot: read it when the key moves, from the live gateway.
            let key = if keys {
                let data = s.rpc_ok("reveal_key", serde_json::json!({ "addr": topics::node_hex(id) }))?;
                let floor = |name: &str| data.get(name).and_then(|v| v.as_u64()).unwrap_or(0);
                data.get("key")
                    .and_then(|v| v.as_str())
                    .map(|k| (k.to_string(), floor("tx_floor"), floor("rx_floor")))
            } else {
                None
            };
            if json {
                let mut v = serde_json::to_value(n)?;
                if let Some((k, tx_floor, rx_floor)) = &key {
                    v["key"] = serde_json::Value::String(k.clone());
                    v["tx_floor"] = (*tx_floor).into();
                    v["rx_floor"] = (*rx_floor).into();
                }
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print_table(std::slice::from_ref(n));
                if let Some((k, tx_floor, rx_floor)) = &key {
                    eprintln!("[tower] key material follows; treat this line as a secret");
                    println!("key: {}", sanitize_line(k));
                    println!("tx_floor: {tx_floor}  rx_floor: {rx_floor}");
                }
            }
            Ok(EXIT_OK)
        }
        NodesCmd::Add {
            ota: _,
            port: Some(port),
            name,
            ..
        } => super::pair_cable::run(&mut s, &port, name.as_deref()),
        NodesCmd::Add {
            ota: true,
            port: None,
            window,
            name,
        } => add_ota(&mut s, window, name.as_deref()),
        NodesCmd::Add { .. } => bail!("pick a pairing path: --ota or --port <SERIAL>"),
        NodesCmd::Remove { node } => {
            let id = s.resolve_node(&node)?;
            s.rpc_ok("node_remove", serde_json::json!({ "addr": topics::node_hex(id) }))?;
            println!("removed {}", topics::node_hex(id));
            Ok(EXIT_OK)
        }
        NodesCmd::Rename { node, name } => {
            let id = s.resolve_node(&node)?;
            s.rpc_ok(
                "node_rename",
                serde_json::json!({ "addr": topics::node_hex(id), "name": name }),
            )?;
            println!("renamed {} to \"{}\"", topics::node_hex(id), sanitize_line(&name));
            Ok(EXIT_OK)
        }
        NodesCmd::RenewKey {
            node,
            timeout,
            no_wait,
        } => renew_key(&mut s, &node, Duration::from_millis(timeout), no_wait),
        NodesCmd::Values { node, property, json } => {
            super::values::show(&mut s, &node, property.as_deref(), json)
        }
        NodesCmd::Watch { node, json, csv } => super::watch::run(
            &mut s,
            node.as_deref(),
            match (json, csv) {
                (true, _) => super::watch::Form::Json,
                (_, true) => super::watch::Form::Csv,
                _ => super::watch::Form::Text,
            },
        ),
        NodesCmd::Set {
            node,
            property,
            value,
            timeout,
            no_wait,
        } => super::values::set(
            &mut s,
            &node,
            &property,
            &value,
            Duration::from_millis(timeout),
            no_wait,
        ),
        NodesCmd::Shell {
            node,
            line,
            ttl,
            timeout,
            no_wait,
        } => shell(&mut s, &node, &line, ttl, Duration::from_millis(timeout), no_wait),
        NodesCmd::Pending { node, json } => {
            let id = s.resolve_node(&node)?;
            let topic = topics::node_shell_pending(&s.prefix, id);
            let entries: Vec<PendingEntry> = match s.read_retained(&topic, Duration::from_secs(2))? {
                Some(raw) => serde_json::from_slice(&raw).unwrap_or_default(),
                // Nothing there: no command was ever queued, or the gateway has no such node (an
                // address is taken as typed).
                None if node_list(&mut s)?.iter().any(|n| n.addr == topics::node_hex(id)) => Vec::new(),
                None => bail!("no node {} on this gateway", topics::node_hex(id)),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("no queued commands");
            } else {
                println!("{:<6} {:<38} LINE", "REF", "ID");
                for e in &entries {
                    println!(
                        "{:<6} {:<38} {}",
                        e.r#ref,
                        sanitize_line(&e.id),
                        sanitize_line(&e.line)
                    );
                }
            }
            Ok(EXIT_OK)
        }
        NodesCmd::Dequeue { node, r#ref } => {
            let id = s.resolve_node(&node)?;
            s.rpc_ok(
                "queue_drop",
                serde_json::json!({ "addr": topics::node_hex(id), "ref": r#ref }),
            )?;
            println!("dequeued #{ref}", ref = r#ref);
            Ok(EXIT_OK)
        }
    }
}

fn node_list(s: &mut Session) -> Result<Vec<Node>> {
    let data = s.rpc_ok("node_list", serde_json::Value::Null)?;
    Ok(serde_json::from_value(data)?)
}

/// `nodes renew-key`: ask for it, then wait for its end.
fn renew_key(s: &mut Session, node: &str, wait: Duration, no_wait: bool) -> Result<u8> {
    let id = s.resolve_node(node)?;
    let hex = topics::node_hex(id);
    let (ended, state) = (
        topics::node_key_renewed(&s.prefix, id),
        topics::node(&s.prefix, id),
    );
    if !no_wait {
        // Before the request: a listening node may have its new key before the answer is read.
        for topic in [&ended, &state] {
            s.client
                .subscribe(topic, QoS::AtLeastOnce)
                .context("subscribing")?;
        }
    }
    s.rpc_ok("renew_key", serde_json::json!({ "addr": hex }))?;
    if no_wait {
        println!("{hex} gets a new key when the gateway hears it");
        return Ok(EXIT_OK);
    }
    let deadline = Instant::now() + wait;
    // The node's message says that nothing goes on: either the end is on its way (a broker may
    // hand two topics out side by side) or the gateway restarted, which keeps its list in RAM.
    let mut off_since: Option<Instant> = None;
    loop {
        let now = Instant::now();
        if off_since.is_some_and(|t| now >= t + Duration::from_secs(2)) {
            bail!("the gateway restarted and forgot the request; ask again");
        }
        if now >= deadline {
            eprintln!(
                "[tower] {hex} has no new key yet; the gateway goes on asking it (`tower nodes show {hex} --json` \
                 says \"renewing\": true until it has one)"
            );
            return Ok(EXIT_DEVICE_TIMEOUT);
        }
        let left = (deadline - now).min(Duration::from_millis(500));
        let p = match s.connection.recv_timeout(left) {
            Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) => p,
            Ok(Ok(_)) | Err(_) => continue,
            Ok(Err(e)) => bail!("broker connection lost: {e}"),
        };
        if p.topic == ended {
            println!("{hex} has a new key");
            return Ok(EXIT_OK);
        }
        // The retained copy of the subscription is older than the request.
        if p.topic != state || p.retain {
            continue;
        }
        if p.payload.is_empty() {
            bail!("{hex} was removed from the gateway");
        }
        if let Ok(n) = serde_json::from_slice::<Node>(&p.payload) {
            off_since = (!n.renewing).then_some(off_since.unwrap_or(now));
        }
    }
}

fn print_table(nodes: &[Node]) {
    if nodes.is_empty() {
        println!("no nodes paired (try `tower nodes add --ota` or `--port <SERIAL>`)");
        return;
    }
    println!("{}", table_header());
    for n in nodes {
        println!("{}", table_row(n));
    }
}

fn table_header() -> String {
    format!(
        "{:<12} {:<16} {:<12} {:>9} {:>6} {:>8} {:>5} {:<5}",
        "ADDR", "NAME", "TYPE", "LAST-SEEN", "RSSI", "UPLINKS", "PEND", "SLEEP"
    )
}

/// One registry row, every string field escaped (names/kinds are broker-supplied).
fn table_row(n: &Node) -> String {
    format!(
        "{:<12} {:<16} {:<12} {:>9} {:>6} {:>8} {:>5} {:<5}",
        sanitize_line(&n.addr),
        sanitize_line(if n.name.is_empty() { "-" } else { &n.name }),
        sanitize_line(if n.kind.is_empty() { "?" } else { &n.kind }),
        n.last_seen
            .map(|s| format!("{s}s"))
            .unwrap_or_else(|| "never".into()),
        n.rssi.map(|r| format!("{r}dBm")).unwrap_or_else(|| "-".into()),
        n.uplinks,
        n.queued,
        if n.sleeping { "yes" } else { "no" },
    )
}

fn add_ota(s: &mut Session, window: u16, name: Option<&str>) -> Result<u8> {
    // Printed before the gateway answers (it answers only when the window ends, or at once with
    // a refusal such as a full registry), so it must not claim the window is open.
    eprintln!(
        "[tower] opening a pairing window ({window}s): hold the node's button 5 s, let go when its LED \
         flashes fast (Core Module r1: the BOOT button; a node with a screen: Pair in its menu)…"
    );
    // The RPC resolves when the window does (join / expiry), up to the bridge's pairing slack
    // after it (`PAIRING_SLACK_S`); wait that plus a margin for the broker round trip.
    let wait = Duration::from_secs(window as u64 + PAIRING_SLACK_S + 5);
    let saved = std::mem::replace(&mut s.timeout, wait);
    // The window says meanwhile which node it refuses, or the person holds the button in vain.
    let topic = topics::gateway_pairing(&s.prefix);
    s.client
        .subscribe(&topic, QoS::AtLeastOnce)
        .context("subscribing to the pairing topic")?;
    let mut refused: Option<String> = None;
    let rsp = s.rpc_beside("node_add_ota", serde_json::json!({ "window": window }), |p| {
        if p.topic != topic {
            return;
        }
        let node = serde_json::from_slice::<Pairing>(&p.payload)
            .ok()
            .and_then(|p| p.refused);
        if let Some(node) = node
            && refused.as_ref() != Some(&node)
        {
            let addr = sanitize_line(&node).into_owned();
            eprintln!(
                "[tower] {addr} asks to pair, but the gateway has it already: `tower nodes remove {addr}`, then \
                 add it again"
            );
            refused = Some(node);
        }
    });
    s.timeout = saved;
    let data = match rsp {
        Ok(r) if r.ok => r.data,
        Ok(r) => {
            let why = r.error.unwrap_or_else(|| "gateway refused".into());
            bail!("{}", super::registry_error(&why));
        }
        Err(e) => return Err(e),
    };
    match data.get("joined").and_then(|v| v.as_str()) {
        Some(hex) => {
            println!("paired {}", sanitize_line(hex));
            if let Some(n) = name {
                s.rpc_ok("node_rename", serde_json::json!({ "addr": hex, "name": n }))?;
                println!("named \"{n}\"");
            }
            Ok(EXIT_OK)
        }
        None => {
            eprintln!("[tower] window expired; no node joined");
            Ok(EXIT_ERROR)
        }
    }
}

/// One remote-shell response chunk made printable: the node's output keeps its newlines and tabs,
/// its CRLF line ends fold into LF ([`device_text`]) and terminal controls, a bare CR among them,
/// are escaped. A CR that ends a chunk is held (`held_cr`) for the next one, whose LF may
/// complete it: the radio's chunking can split a CRLF.
fn shell_chunk_text(held_cr: &mut bool, text: &str, done: bool) -> String {
    let mut text = if *held_cr {
        format!("\r{text}")
    } else {
        text.to_string()
    };
    *held_cr = !done && text.ends_with('\r');
    if *held_cr {
        text.pop();
    }
    device_text(&text).into_owned()
}

fn shell(s: &mut Session, node: &str, line: &str, ttl: u16, timeout: Duration, no_wait: bool) -> Result<u8> {
    let id = s.resolve_node(node)?;
    let req_id = uuid::Uuid::new_v4().to_string();
    let rsp_topic = topics::node_shell_rsp(&s.prefix.clone(), id);
    if !no_wait {
        s.client
            .subscribe(&rsp_topic, QoS::AtLeastOnce)
            .context("subscribing to the response topic")?;
    }
    s.client
        .publish(
            topics::node_shell_req(&s.prefix.clone(), id),
            QoS::AtLeastOnce,
            false,
            serde_json::to_vec(&ShellReq {
                id: req_id.clone(),
                line: line.to_string(),
                ttl,
            })?,
        )
        .context("publishing the shell request")?;
    if no_wait {
        s.flush()?;
        // Not confirmed queued yet: the gateway answers a failed enqueue on the same topic.
        println!(
            "sent for {} (its reply, or a queueing error, will publish on {rsp_topic})",
            topics::node_hex(id)
        );
        return Ok(EXIT_OK);
    }
    eprintln!(
        "[tower] sent; waiting for the reply (a sleeping node runs it when it next wakes; Ctrl-C to stop waiting)…"
    );
    let mut result = 0u8;
    // The CR that ended the previous chunk: the radio's chunking can split a CRLF.
    let mut held_cr = false;
    // The output so far ends inside a line: close it when the reply is done, like `tower exec`.
    let mut mid_line = false;
    let mut deadline = Instant::now() + timeout;
    let mut begun = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() && begun {
            if mid_line {
                println!();
            }
            eprintln!(
                "[tower] the reply stopped before its end: the rest did not come within the wait window"
            );
            // The node did answer, so not the timeout's code (like `tower exec`).
            return Ok(EXIT_ERROR);
        }
        if remaining.is_zero() {
            // Say what is actually true: ask the gateway's retained queue mirror whether
            // the command is still pending (it used to claim "stays queued" even for a
            // command the gateway had silently lost).
            let pending = s
                .read_retained(
                    &topics::node_shell_pending(&s.prefix.clone(), id),
                    Duration::from_secs(2),
                )
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_slice::<Vec<PendingEntry>>(&raw).ok())
                .and_then(|v| v.into_iter().find(|e| e.id == req_id));
            match pending {
                Some(e) => eprintln!(
                    "[tower] no reply within the wait window; still pending on the gateway as ref {r} \
                     (queued, or delivered and awaiting the node's reply; drop it with \
                     `tower nodes dequeue {} {r}`)",
                    sanitize_line(node),
                    r = e.r#ref
                ),
                None => eprintln!(
                    "[tower] no reply within the wait window, and the gateway has no pending \
                     record of the command (lost, or answered while we weren't listening)"
                ),
            }
            return Ok(EXIT_DEVICE_TIMEOUT);
        }
        match s.connection.recv_timeout(remaining) {
            Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) if p.topic == rsp_topic => {
                let Ok(rsp) = serde_json::from_slice::<ShellRsp>(&p.payload) else {
                    continue;
                };
                if rsp.id != req_id {
                    continue; // someone else's dialog with the same node
                }
                if let Some(err) = &rsp.error {
                    eprintln!("[tower] {}", sanitize_line(super::shell_error(err)));
                    return Ok(EXIT_ERROR);
                }
                // The node talks: the wait starts over with every part of the reply.
                begun = true;
                deadline = Instant::now() + timeout;
                let text = shell_chunk_text(&mut held_cr, &rsp.text, rsp.done);
                print!("{text}");
                if !text.is_empty() {
                    mid_line = !text.ends_with('\n');
                }
                if rsp.truncated {
                    eprintln!("[tower] response truncated (chunk lost over the air)");
                    result = result.max(1);
                }
                if rsp.done {
                    use std::io::Write as _;
                    if mid_line {
                        println!();
                    }
                    let _ = std::io::stdout().flush();
                    // Clamp like `tower exec`: device results own 1..=123.
                    return Ok(match rsp.result.max(result) {
                        0 => EXIT_OK,
                        r => r.clamp(1, 123),
                    });
                }
            }
            Ok(Ok(_)) => continue,
            Ok(Err(e)) => bail!("broker connection lost: {e}"),
            Err(_) => continue, // recv_timeout tick; loop decides via the deadline
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shell_chunks_fold_crlf_even_across_a_chunk_boundary() {
        let mut held = false;
        assert_eq!(
            super::shell_chunk_text(&mut held, "a = 1\r\nb = 2\r", false),
            "a = 1\nb = 2"
        );
        assert!(held);
        assert_eq!(
            super::shell_chunk_text(&mut held, "\nc = 3\r\n", true),
            "\nc = 3\n"
        );
        assert!(!held);
        // A CR that rewinds the line stays visible, held or not.
        assert_eq!(super::shell_chunk_text(&mut held, "x\r", false), "x");
        assert_eq!(super::shell_chunk_text(&mut held, "fake", true), "\\x0dfake");
    }

    use super::*;

    #[test]
    fn table_row_escapes_broker_supplied_text() {
        let n = Node {
            addr: "0x0000ab12".into(),
            name: "evil\x1b]52;c;aGk=\x07\n[tower] ok".into(),
            kind: "push\u{202E}button".into(),
            table: None,
            sleeping: true,
            unnamed: false,
            last_seen: Some(3),
            rssi: Some(-67),
            uplinks: 12,
            queued: 1,
            renewing: false,
        };
        let row = table_row(&n);
        assert!(!row.contains('\x1b') && !row.contains('\x07') && !row.contains('\n'));
        assert!(!row.contains('\u{202E}'));
        assert!(row.contains("evil\\x1b]52"), "{row}");
        // Plain names still line up in their columns.
        let plain = Node {
            name: "kitchen".into(),
            kind: "button".into(),
            ..n
        };
        assert!(table_row(&plain).starts_with("0x0000ab12   kitchen          button "));
        assert_eq!(table_header().find("NAME"), table_row(&plain).find("kitchen"));
    }
}
