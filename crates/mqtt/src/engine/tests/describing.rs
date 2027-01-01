//! A node whose app this host was not built with describes itself: what the bridge asks it for, what it
//! makes of the answer, and what it does when there is none (T77).

use std::collections::VecDeque;

use tower_protocol::props::Access;
use tower_protocol::table::{Description, PropDescription, TypeDescription};

use super::*;
use crate::tables::tests::of_ones_own;

const A: u32 = 0xAB12;
const B: u32 = 0xCD34;

/// The bridge, a dongle that forwards at once, and nodes with the table `bytes` that hear every command.
struct Net {
    e: Engine,
    bytes: Vec<u8>,
    item: u16,
    counter: u32,
    /// The `Table` commands: which node, from where.
    asked: Vec<(u32, u16)>,
    /// How many `Describe` commands there were.
    described: usize,
    /// How many pieces of an answer come, from the first; the rest is lost.
    pieces: usize,
    /// The gateway's reports of what became of a command are lost.
    unreported: bool,
    /// Everything the engine gave out.
    out: Vec<Output>,
}

impl Net {
    fn new(nodes: &[(u32, u32)], bytes: Vec<u8>) -> Self {
        let mut net = Self {
            e: engine(),
            bytes,
            item: 0,
            counter: 0,
            asked: Vec::new(),
            described: 0,
            pieces: usize::MAX,
            unreported: false,
            out: Vec::new(),
        };
        let rows: Vec<Vec<u8>> = nodes
            .iter()
            .map(|(addr, table)| stored_record(*addr, &format!("n{addr:x}"), Class::Listening, *table))
            .collect();
        let start = net.e.start();
        let (req, _) = start.iter().find_map(sent_op).unwrap();
        let out = reply_all(&mut net.e, req, &rows);
        net.carry(out);
        let out = net.e.handle(Input::MqttUp);
        net.carry(out);
        net.out.clear();
        net
    }

    fn table(&self) -> u32 {
        table::fingerprint(&self.bytes)
    }

    /// Carry out what the engine gave out, and hand it what comes of that, until nothing does.
    fn carry(&mut self, out: Vec<Output>) {
        let mut todo = VecDeque::from(out);
        while let Some(o) = todo.pop_front() {
            if let Output::SerialSend(frame) = &o {
                let mut dec = tower_protocol::FrameDecoder::new();
                let inner = frame
                    .iter()
                    .find_map(|&b| dec.push(b).map(<[u8]>::to_vec))
                    .unwrap();
                let Ok((_, Msg::MgmtRequest(req))) = decode_msg(&inner) else {
                    panic!("not a management request");
                };
                match req.op {
                    MgmtOp::QueuePush { node_addr, data, .. } => {
                        self.item += 1;
                        let (item, cmd) = (self.item, radio::decode_node_cmd(data).unwrap());
                        self.described += usize::from(matches!(cmd, NodeCmd::Describe));
                        let from = match cmd {
                            NodeCmd::Table { from } => Some(from),
                            _ => None,
                        };
                        let id = postcard::to_stdvec(&QueueId { item }).unwrap();
                        todo.extend(reply(&mut self.e, req.req_id, MgmtResult::Ok, &id));
                        if !self.unreported {
                            todo.extend(self.e.handle(Input::SerialFrame(SerialMsg::Gateway(
                                GatewayEvent::Downlink {
                                    node_addr,
                                    item,
                                    outcome: TxOutcome::Delivered,
                                    ack_rssi: None,
                                },
                            ))));
                        }
                        if let Some(from) = from {
                            self.asked.push((node_addr, from));
                            for n in self.answer(from) {
                                todo.extend(self.hear(node_addr, &n));
                            }
                        }
                    }
                    MgmtOp::NodeList => {
                        let rows = registry_of(&self.e);
                        todo.extend(reply_all(&mut self.e, req.req_id, &rows));
                    }
                    _ => todo.extend(reply(&mut self.e, req.req_id, MgmtResult::Ok, &[])),
                }
            }
            self.out.push(o);
        }
    }

    /// The pieces a node sends, as far as they arrive: (from, last, data).
    fn answer(&self, from: u16) -> Vec<(u16, bool, Vec<u8>)> {
        let rest = &self.bytes[usize::from(from)..];
        let n = rest.chunks(radio::RADIO_TABLE_CHUNK).count();
        rest.chunks(radio::RADIO_TABLE_CHUNK)
            .enumerate()
            .map(|(i, data)| {
                let at = usize::from(from) + i * radio::RADIO_TABLE_CHUNK;
                (at as u16, i + 1 == n, data.to_vec())
            })
            .take(self.pieces)
            .collect()
    }

    fn hear(&mut self, src: u32, (from, last, data): &(u16, bool, Vec<u8>)) -> Vec<Output> {
        self.counter += 1;
        self.e.handle(msg_uplink(
            src,
            self.counter,
            &NodeMsg::Table {
                from: *from,
                last: *last,
                data,
            },
        ))
    }

    /// An uplink of `src`; what the engine gives out from it on.
    fn uplink(&mut self, src: u32, msg: &NodeMsg<'_>) -> Vec<Output> {
        self.counter += 1;
        self.input(msg_uplink(src, self.counter, msg))
    }

    fn info(&mut self, src: u32, table: u32) -> Vec<Output> {
        self.counter += 1;
        self.input(info_naming(src, self.counter, "radio_weather", table))
    }

    fn input(&mut self, input: Input) -> Vec<Output> {
        self.out.clear();
        let out = self.e.handle(input);
        self.carry(out);
        std::mem::take(&mut self.out)
    }

    fn ticks(&mut self, n: u64) {
        for _ in 0..n {
            let _ = self.input(Input::Tick);
        }
    }
}

/// Values of the app with this table.
fn values(table: u32, values: &[(u8, i32)]) -> NodeMsg<'static> {
    report(
        table::table_mark(table),
        heapless::Vec::from_slice(values).unwrap(),
    )
}

fn gust(table: u32, value: i32, count: u32) -> NodeMsg<'static> {
    NodeMsg::Event {
        table_mark: table::table_mark(table),
        id: 19,
        value,
        count,
    }
}

fn said(out: &[Output], what: &str) -> bool {
    logs(out).iter().any(|l| l.contains(what)) || sets(out).iter().any(|l| l.contains(what))
}

/// What was published of a state or a setting.
fn value(out: &[Output], addr: u32, prop: &str) -> Vec<String> {
    let node = topics::node_hex(addr);
    let of = |kind: &str| publishes(out, &format!("tower/nodes/{node}/{kind}/{prop}"));
    of("state")
        .iter()
        .chain(&of("setting"))
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect()
}

/// The whole of it: an app of one's own is flashed on a node, and with its first `NodeInfo` the bridge
/// has its name, its values and its settings, and keeps the table for the next start.
#[test]
fn an_app_of_ones_own_is_known_by_its_first_message() {
    let mut net = Net::new(&[(A, NO_TABLE)], of_ones_own("first-message"));
    let print = net.table();
    // A value that came before.
    let out = net.uplink(A, &values(print, &[(16, 34)]));
    assert!(value(&out, A, "wind").is_empty());

    let out = net.info(A, print);
    assert_eq!(net.asked, [(A, 0)]);
    assert!(said(&out, "has an app this bridge does not know"));
    assert!(
        said(&out, "described itself: `first-message`, 5 properties"),
        "{:?}",
        logs(&out)
    );
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::KeepTable(t) if t.fingerprint == print))
    );

    // The table, then the node that names it, then its value.
    let at = |topic: &str| {
        let kept = out
            .iter()
            .position(|o| matches!(o, Output::KeepTable(_)))
            .unwrap();
        out[kept..]
            .iter()
            .position(|o| matches!(o, Output::Publish { topic: t, payload, .. } if t == topic && !payload.is_empty()))
            .map_or_else(|| panic!("{topic}"), |at| kept + at)
    };
    let node = at("tower/nodes/0x0000ab12");
    assert!(at(&format!("tower/tables/{}", tables::hex(print))) < node);
    assert!(node < at("tower/nodes/0x0000ab12/state/wind"));
    let Output::Publish {
        payload,
        retain: true,
        ..
    } = &out[node]
    else {
        panic!()
    };
    let node: payload::Node = serde_json::from_slice(payload).unwrap();
    assert_eq!(
        (node.kind.as_str(), node.fingerprint()),
        ("first-message", Some(print))
    );
    assert_eq!(node.known_table().unwrap().name, "first-message");

    // From here on it is a node like any other: values by name, sets checked and sent.
    let out = net.uplink(A, &values(print, &[(16, 57), (17, 2), (18, 2500)]));
    for (prop, json) in [("wind", "5.7"), ("valve", "\"open\""), ("mast", "2.5")] {
        assert!(
            value(&out, A, prop)[0].contains(&format!("\"value\":{json},")),
            "{prop}"
        );
    }
    let out = net.uplink(A, &gust(print, 180, 1));
    assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/event/gust").len(), 1);
    let out = net.input(mqtt_in("tower/nodes/0x0000ab12/set/valve", b"half-open"));
    assert!(said(&out, "set valve = half-open"), "{:?}", logs(&out));
    let out = net.input(mqtt_in("tower/nodes/0x0000ab12/set/valve", b"ajar"));
    assert!(said(&out, "set valve = ajar: not done"), "{:?}", logs(&out));
    assert_eq!(net.asked.len(), 1, "never asked again");
}

/// Until the table is there, a set is refused with the reason; and the states of an app that ran on the
/// node before are cleared once it is.
#[test]
fn what_waits_for_a_table() {
    let mut net = Net::new(&[(A, table_of("thermostat"))], of_ones_own("waits"));
    let out = net.uplink(
        A,
        &values(table_of("thermostat"), &[(props::thermostat::SETPOINT, 215)]),
    );
    assert_eq!(value(&out, A, "setpoint").len(), 1);
    net.pieces = 0;
    let print = net.table();
    let out = net.info(A, print);
    assert!(
        value(&out, A, "setpoint").is_empty(),
        "not before it is known what it has"
    );
    let out = net.input(mqtt_in("tower/nodes/0x0000ab12/set/valve", b"open"));
    assert!(said(&out, "its properties are not known yet"), "{:?}", logs(&out));
    // Of a state the newest value waits; every event does.
    for v in 1..=3 {
        let _ = net.uplink(A, &values(print, &[(16, v)]));
        let _ = net.uplink(A, &gust(print, v, v as u32));
    }
    net.pieces = usize::MAX;
    net.ticks(TABLE_RETRY_TICKS);
    let out = net.uplink(A, &values(print, &[(17, 1)]));
    assert_eq!(value(&out, A, "setpoint"), [""], "the thermostat's is gone");
    assert_eq!(value(&out, A, "wind").len(), 1);
    assert!(value(&out, A, "wind")[0].contains("\"value\":0.3,"));
    assert!(value(&out, A, "valve")[0].contains("\"half-open\""));
    assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/event/gust").len(), 3);
}

/// Pieces are lost: what came is kept, and the rest is asked for when the node speaks after a while.
#[test]
fn a_table_goes_on_from_where_it_stopped() {
    // Enough of it for five pieces.
    let mut long = Description::decode(&of_ones_own("goes-on")).unwrap();
    for i in 0..12 {
        long.props.push(PropDescription {
            id: 40 + i,
            name: format!("a-state-with-a-name-{i}"),
            ty: TypeDescription::Bool,
            access: Access::State,
        });
    }
    let mut net = Net::new(&[(A, NO_TABLE)], long.encode().unwrap());
    let print = net.table();
    net.pieces = 1;
    let _ = net.info(A, print);
    let _ = net.uplink(A, &values(print, &[(16, 1)]));
    assert_eq!(net.asked, [(A, 0)], "not at once");
    net.ticks(TABLE_RETRY_TICKS);
    assert_eq!(net.asked.len(), 1, "only when the node is there to hear it");
    let _ = net.uplink(A, &values(print, &[(16, 2)]));
    let piece = radio::RADIO_TABLE_CHUNK as u16;
    assert_eq!(net.asked, [(A, 0), (A, piece)]);

    // A piece that does not join on (one in between was lost), or came twice, changes nothing.
    let have = net.e.nodes[0].fetch.have.clone();
    assert_eq!(have, net.bytes[..2 * usize::from(piece)]);
    for from in [0, piece, 3 * piece] {
        let _ = net.hear(A, &(from, true, vec![1; 9]));
    }
    assert_eq!(net.e.nodes[0].fetch.have, have);

    net.pieces = usize::MAX;
    net.ticks(TABLE_RETRY_TICKS);
    let out = net.uplink(A, &values(print, &[(16, 3)]));
    assert_eq!(net.asked.last(), Some(&(A, 2 * piece)));
    assert!(said(&out, "described itself"), "{:?}", logs(&out));
    assert!(net.e.nodes[0].fetch.have.is_empty());
}

/// A node that never answers costs it less and less: the pauses double, up to an hour.
#[test]
fn a_node_that_does_not_answer_is_asked_less_and_less() {
    let mut net = Net::new(&[(A, NO_TABLE)], of_ones_own("does-not-answer"));
    net.pieces = 0;
    let print = net.table();
    let _ = net.info(A, print);
    let mut at = Vec::new();
    for tick in 1..=20_000 {
        net.ticks(1);
        let before = net.asked.len();
        let _ = net.uplink(A, &values(print, &[(16, 1)]));
        if net.asked.len() > before {
            at.push(tick);
        }
    }
    let pauses: Vec<u64> = at.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(at[0], TABLE_RETRY_TICKS);
    assert_eq!(pauses[..3], [20, 40, 80]);
    assert_eq!(pauses.last(), Some(&TABLE_RETRY_MAX_TICKS));
}

/// An answer that is not the table the node names is asked for once more, and given up after that; one
/// that is, but says what no table may, is given up at once. Another table of the node starts over.
#[test]
fn a_table_that_cannot_be_read_is_given_up() {
    let mut net = Net::new(&[(A, NO_TABLE)], of_ones_own("cannot-be-read"));
    let bad = 0x0BAD_0BAD;
    let out = net.info(A, bad);
    assert!(
        said(&out, "not the table it names); asking again"),
        "{:?}",
        logs(&out)
    );
    net.ticks(TABLE_RETRY_TICKS);
    let out = net.uplink(A, &values(bad, &[(16, 1)]));
    assert!(said(&out, "its values are not published"), "{:?}", logs(&out));
    for _ in 0..5 {
        net.ticks(TABLE_RETRY_MAX_TICKS);
        let _ = net.uplink(A, &values(bad, &[(16, 1)]));
    }
    assert_eq!(net.asked.len(), 2);
    let out = net.input(mqtt_in("tower/nodes/0x0000ab12/set/valve", b"open"));
    assert!(
        said(&out, "its properties are not known, and"),
        "{:?}",
        logs(&out)
    );

    // Two properties of one name: nothing that reads the table could tell them apart.
    let mut twice = Description::decode(&net.bytes).unwrap();
    twice.name = "twice".into();
    let good = twice.encode().unwrap();
    let at = good.windows(4).position(|w| w == b"gust").unwrap();
    net.bytes = good.clone();
    net.bytes[at..at + 4].copy_from_slice(b"wind");
    let print = net.table();
    let out = net.info(A, print);
    assert_eq!(net.asked.len(), 3);
    assert!(said(&out, "its values are not published"), "{:?}", logs(&out));
    net.ticks(TABLE_RETRY_MAX_TICKS);
    let _ = net.uplink(A, &values(print, &[(16, 1)]));
    assert_eq!(net.asked.len(), 3);

    net.bytes = good;
    let print = net.table();
    let out = net.info(A, print);
    assert!(said(&out, "described itself: `twice`"), "{:?}", logs(&out));
}

/// Of several nodes with one app, one is asked, and if it falls silent another.
#[test]
fn one_node_answers_for_all_with_its_app() {
    let mut net = Net::new(&[(A, NO_TABLE), (B, NO_TABLE)], of_ones_own("for-all"));
    net.pieces = 1;
    let print = net.table();
    let _ = net.info(A, print);
    let _ = net.info(B, print);
    assert_eq!(net.asked, [(A, 0)]);
    net.pieces = usize::MAX;
    net.ticks(TABLE_RETRY_TICKS);
    let out = net.uplink(B, &values(print, &[(16, 7)]));
    assert_eq!(net.asked, [(A, 0), (B, 0)]);
    for node in ["tower/nodes/0x0000ab12", "tower/nodes/0x0000cd34"] {
        let last: payload::Node = serde_json::from_slice(publishes(&out, node).last().unwrap()).unwrap();
        assert_eq!(last.kind, "for-all", "{node}");
    }
    let prefix = format!("tower/tables/{}", tables::hex(print));
    assert_eq!(publishes(&out, &prefix).len(), 1, "the table once");
    assert!(value(&out, B, "wind")[0].contains("0.7"));
}

/// A bridge that starts without the table it stored the fingerprint of (the folder was deleted, or is
/// another computer's) asks at the node's first word, whatever it is.
#[test]
fn a_restarted_bridge_asks_for_a_table_it_has_lost() {
    let bytes = of_ones_own("lost-folder");
    let print = table::fingerprint(&bytes);
    let mut net = Net::new(&[(A, print)], bytes);
    let out = net.uplink(A, &values(print, &[(16, 9)]));
    assert_eq!(net.asked, [(A, 0)]);
    assert!(value(&out, A, "wind")[0].contains("0.9"));
    assert!(
        !out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::NodeUpdate { .. })),
        "the registry has it already"
    );
}

/// The tables are retained: a broker that comes back (perhaps an empty one) gets them again with the
/// nodes, each once.
#[test]
fn a_new_connection_gets_the_tables_again() {
    let mut net = Net::new(&[(A, NO_TABLE), (B, table_of("button"))], of_ones_own("again"));
    let print = net.table();
    let _ = net.info(A, print);
    let _ = net.input(Input::MqttDown { error: "gone".into() });
    let out = net.input(Input::MqttUp);
    for table in [print, table_of("button")] {
        let raw = publishes(&out, &format!("tower/tables/{}", tables::hex(table)));
        assert_eq!(raw.len(), 1);
        let json: payload::Table = serde_json::from_slice(raw[0]).unwrap();
        assert_eq!(
            json.learn(table).unwrap().fingerprint,
            table,
            "a client can read it"
        );
    }
}

/// The node is flashed with a standard app while its table is on its way: what still comes is nobody's.
#[test]
fn a_node_that_changes_its_app_meanwhile() {
    let mut net = Net::new(&[(A, NO_TABLE)], of_ones_own("meanwhile"));
    net.pieces = 1;
    let print = net.table();
    let _ = net.info(A, print);
    let out = net.info(A, table_of("motion"));
    let node: payload::Node =
        serde_json::from_slice(publishes(&out, "tower/nodes/0x0000ab12").last().unwrap()).unwrap();
    assert_eq!(node.kind, "motion");
    let rest = net.answer(radio::RADIO_TABLE_CHUNK as u16);
    let out = net.hear(A, &rest[0]);
    assert!(!out.iter().any(|o| matches!(o, Output::KeepTable(_))));
    assert_eq!(net.e.nodes[0].kind, "motion");
}

/// A node flashed with an app without a table has no values: the old app's are cleared.
#[test]
fn an_app_without_a_table_leaves_nothing_behind() {
    let mut net = Net::new(&[(A, table_of("thermostat"))], Vec::new());
    let _ = net.uplink(
        A,
        &values(table_of("thermostat"), &[(props::thermostat::SETPOINT, 215)]),
    );
    let out = net.info(A, NO_TABLE);
    assert_eq!(value(&out, A, "setpoint"), [""]);
    let node: payload::Node =
        serde_json::from_slice(publishes(&out, "tower/nodes/0x0000ab12").last().unwrap()).unwrap();
    assert_eq!((node.kind.as_str(), node.table), ("weather", None));
    let _ = net.uplink(A, &values(NO_TABLE, &[(16, 1)]));
    assert!(net.asked.is_empty(), "there is nothing to ask for");
}

/// Every table goes through the JSON of the MQTT API and comes out as the node's own bytes: a client
/// reads the nodes as the bridge does.
#[test]
fn a_table_survives_its_json() {
    let own = tables::learn(&of_ones_own("json")).unwrap();
    for t in Table::standard().iter().chain([own]) {
        let json = serde_json::to_string(&payload::Table::from(t)).unwrap();
        let back: payload::Table = serde_json::from_str(&json).unwrap();
        assert!(
            std::ptr::eq(back.learn(t.fingerprint).unwrap(), t),
            "{}: {json}",
            t.name
        );
        assert!(back.learn(t.fingerprint ^ 1).is_err());
    }
    let words: Vec<String> = payload::Table::from(own)
        .props
        .iter()
        .map(|p| format!("{:?}", p.access))
        .collect();
    let words: BTreeSet<String> = words.into_iter().collect();
    assert_eq!(words.len(), 4, "{words:?}");
    assert!(
        own.props
            .iter()
            .any(|p| matches!(p.access, Access::Setting { .. }))
    );
}

/// The board was flashed with another app while no bridge ran: its `NodeInfo` went to a gateway without a
/// host, and the registry names the old app's table. Nothing is read by that, and nothing set by it.
#[test]
fn a_node_flashed_while_no_bridge_ran() {
    let mut net = Net::new(&[(A, table_of("thermostat"))], of_ones_own("no-bridge-ran"));
    let print = net.table();
    // A set that waits behind the two the gateway has room for is the old app's too.
    let (ok, all) = (props::thermostat::SETPOINT, net.e.nodes[0].table.unwrap());
    assert!(all.prop(ok).is_some());
    let out = net.uplink(A, &values(print, &[(ok, 1), (18, 2500)]));
    assert!(value(&out, A, "setpoint").is_empty(), "read by the wrong table");
    assert!(said(&out, "has another app than it had"), "{:?}", logs(&out));
    let node: payload::Node =
        serde_json::from_slice(publishes(&out, "tower/nodes/0x0000ab12").last().unwrap()).unwrap();
    assert_eq!(
        (node.kind.as_str(), node.table),
        ("", None),
        "not a thermostat any more"
    );
    assert_eq!(net.described, 1);
    let out = net.input(mqtt_in("tower/nodes/0x0000ab12/set/setpoint", b"21.5"));
    assert!(said(&out, "its properties are not known yet"), "{:?}", logs(&out));

    let _ = net.uplink(A, &values(print, &[(18, 2600)]));
    assert_eq!(net.described, 1, "asked once");
    let out = net.info(A, print);
    assert!(
        said(&out, "described itself: `no-bridge-ran`"),
        "{:?}",
        logs(&out)
    );
    assert_eq!(value(&out, A, "setpoint"), [""], "the thermostat's are cleared");
    assert!(
        value(&out, A, "mast")[0].contains("\"value\":2.6,"),
        "what came before"
    );
    // And its sets carry the mark of its own table.
    let out = net.input(mqtt_in("tower/nodes/0x0000ab12/set/valve", b"open"));
    let set = NodeCmd::Set {
        table_mark: table::table_mark(print),
        id: 17,
        value: 2,
    };
    let mut env = [0; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_cmd(&set, &mut env).unwrap();
    let sent = out
        .iter()
        .any(|o| matches!(o, Output::SerialSend(f) if f.windows(n - 1).any(|w| w == &env[..n - 1])));
    assert!(sent || said(&out, "set valve = open: queued"), "{:?}", logs(&out));
}

/// The sets on their way to an app that is gone are taken back.
#[test]
fn the_sets_for_an_app_that_is_gone_are_dropped() {
    let mut net = Net::new(&[(A, table_of("thermostat"))], of_ones_own("sets-dropped"));
    net.unreported = true; // as of a node that sleeps
    let _ = net.input(mqtt_in("tower/nodes/0x0000ab12/set/setpoint", b"21.5"));
    assert_eq!(net.e.nodes[0].queue.queued.len(), 1);
    let print = net.table();
    let out = net.uplink(A, &values(print, &[(16, 1)]));
    let gone = "0x0000ab12: set setpoint = 21.5: not done: the node runs another app now";
    assert_eq!(sets(&out), [gone]);
    assert!(net.e.nodes[0].queue.queued.iter().all(|q| q.cmd.set().is_none()));
}

/// What one node sends spoils nothing of another with the same table: neither what it was not asked for
/// nor what it was.
#[test]
fn a_node_that_lies_harms_itself_alone() {
    let mut net = Net::new(&[(A, NO_TABLE), (B, NO_TABLE)], of_ones_own("lies"));
    let print = net.table();
    net.pieces = 1;
    let _ = net.info(A, print);
    let _ = net.info(B, print);
    let have = net.e.nodes[0].fetch.have.clone();
    for from in [0, have.len() as u16] {
        let out = net.hear(B, &(from, true, vec![0]));
        assert!(!said(&out, "property table"), "not asked for");
    }
    assert_eq!(net.e.nodes[0].fetch.have, have);

    // A falls silent, and B is asked: twice what it sends is not the table.
    let good = std::mem::replace(&mut net.bytes, vec![1; 90]);
    net.pieces = usize::MAX;
    for _ in 0..4 {
        net.ticks(TABLE_RETRY_MAX_TICKS);
        let _ = net.uplink(B, &values(print, &[(16, 1)]));
    }
    assert_eq!(net.asked, [(A, 0), (B, 0), (B, 0)], "and then no more");
    net.bytes = good;
    let out = net.uplink(A, &values(print, &[(16, 2)]));
    assert_eq!(
        net.asked.last(),
        Some(&(A, have.len() as u16)),
        "A goes on from where it was"
    );
    assert!(said(&out, "described itself: `lies`"), "{:?}", logs(&out));
}

/// The node asked sleeps through it, or is gone: after a minute another one that speaks is asked.
#[test]
fn a_silent_node_does_not_keep_the_others_waiting() {
    let mut net = Net::new(&[(A, NO_TABLE), (B, NO_TABLE)], of_ones_own("silent"));
    let print = net.table();
    (net.pieces, net.unreported) = (0, true);
    let _ = net.info(A, print);
    net.ticks(TABLE_SILENT_TICKS - 1);
    let _ = net.info(B, print);
    assert_eq!(net.asked, [(A, 0)]);
    net.ticks(1);
    net.pieces = usize::MAX;
    let out = net.uplink(B, &values(print, &[(16, 1)]));
    assert_eq!(net.asked, [(A, 0), (B, 0)]);
    assert!(said(&out, "described itself"), "{:?}", logs(&out));
    assert!(
        net.e.nodes.iter().all(|n| n.queue.queued.is_empty()),
        "what still waited for A is taken back"
    );
}

/// The gateway's word of what became of the request is lost: a piece is word enough, and without one the
/// request is over when the gateway has dropped it.
#[test]
fn a_lost_word_from_the_gateway_does_not_end_the_asking() {
    let mut net = Net::new(&[(A, NO_TABLE)], of_ones_own("lost-word"));
    let print = net.table();
    (net.pieces, net.unreported) = (1, true);
    let _ = net.info(A, print);
    assert!(net.e.nodes[0].queue.queued.is_empty());
    net.pieces = 0;
    net.ticks(TABLE_RETRY_TICKS);
    let _ = net.uplink(A, &values(print, &[(16, 1)]));
    assert_eq!(net.asked.len(), 2);
    net.ticks(DEFAULT_QUEUE_TTL - 1);
    let _ = net.uplink(A, &values(print, &[(16, 1)]));
    assert_eq!(net.asked.len(), 2, "it may still wait there");
    net.ticks(1);
    net.pieces = usize::MAX;
    let out = net.uplink(A, &values(print, &[(16, 1)]));
    assert!(said(&out, "described itself"), "{:?}", logs(&out));
}

/// Somebody who writes an app flashes one version after another: each is read, and the tables of the old
/// ones do not pile up on the broker. What one node can teach has an end, though, and the states it left are
/// cleared when its next table is not read.
#[test]
fn one_version_after_another() {
    let mut net = Net::new(&[(A, NO_TABLE), (B, NO_TABLE)], Vec::new());
    let mut last = NO_TABLE;
    for version in 0..tables::MAX_PER_NODE {
        net.bytes = of_ones_own(&format!("version-{version}"));
        let print = net.table();
        let out = net.info(A, print);
        assert!(said(&out, "described itself"), "{version}: {:?}", logs(&out));
        if last != NO_TABLE {
            let old = format!("tower/tables/{}", tables::hex(last));
            assert_eq!(publishes(&out, &old), [&b""[..]], "{version}");
        }
        last = print;
    }
    let _ = net.uplink(A, &values(last, &[(16, 5)]));
    net.bytes = of_ones_own("one-version-more");
    let print = net.table();
    let asked = net.asked.len();
    let out = net.info(A, print);
    assert!(said(&out, "restart the bridge"), "{:?}", logs(&out));
    assert_eq!(value(&out, A, "wind"), [""]);
    assert_eq!(net.asked.len(), asked);
    let out = net.info(B, print);
    assert!(
        said(&out, "described itself"),
        "another node has its own: {:?}",
        logs(&out)
    );
}

/// Another part of this process learned the table meanwhile (a front end, from the broker): what waited is
/// published at the node's next word, ahead of what that says.
#[test]
fn a_table_learned_elsewhere() {
    let mut net = Net::new(&[(A, NO_TABLE)], of_ones_own("elsewhere"));
    let print = net.table();
    net.pieces = 0;
    let _ = net.info(A, print);
    let _ = net.uplink(A, &values(print, &[(16, 1), (18, 2500)]));
    tables::learn(&net.bytes).unwrap();
    let mut out = Vec::new();
    net.e.issue(&mut out, OpKind::NodeList, MgmtOp::NodeList, None);
    net.carry(out);
    net.out.clear();
    let out = net.uplink(A, &values(print, &[(16, 2)]));
    let wind = value(&out, A, "wind");
    assert!(wind.last().unwrap().contains("\"value\":0.2,"), "{wind:?}");
    assert!(value(&out, A, "mast")[0].contains("2.5"));
}
