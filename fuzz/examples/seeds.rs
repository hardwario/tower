//! Write the protocol targets' seeds into the corpus: a frame, an envelope, a record and a table of
//! every kind, as the crate's own encoders make them (`just fuzz` runs this first). They are made and
//! not kept in `seeds/`, as their schema tags and layouts are those of one tree: after the next change
//! of the wire, stored ones would only test that a foreign frame is refused.
//!
//! `cargo +nightly run --example seeds -- <corpus dir>`

use std::path::{Path, PathBuf};
use std::{env, fs, io};

use tower_protocol::mgmt::{
    Band, DeviceInfo, DeviceRole, Joined, MgmtOp, MgmtResult, NodeEntry, NodeKey, Paired, Provision,
    Provisioned, QueueEntry, QueueId, TxOutcome,
};
use tower_protocol::props::Class;
use tower_protocol::radio::{
    MAX_RADIO_PAYLOAD, NodeCmd, NodeInfo, NodeMsg, encode_node_cmd, encode_node_msg,
};
use tower_protocol::table::Table;
use tower_protocol::{
    Candidate, CandidateKind, Dropped, Event, GatewayEvent, Hello, Level, Log, MAX_WIRE, MgmtRequest,
    MgmtResponse, MsgType, Print, ShellCommand, ShellComplete, ShellCompletions, ShellResponse, ShellResult,
    Uplink, encode_frame, encode_payload,
};

const NODE: u32 = 0x8f32_1ab4;
const GATEWAY: u32 = 0x4e00_0001;
const KEY: [u8; 16] = *b"\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f";

/// The seeds of one target.
struct Seeds(PathBuf);

impl Seeds {
    fn of(corpus: &Path, target: &str) -> io::Result<Self> {
        let dir = corpus.join(target);
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn add(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        fs::write(self.0.join(format!("seed-{name}")), bytes)
    }
}

fn main() -> io::Result<()> {
    let corpus = PathBuf::from(env::args_os().nth(1).expect("the corpus directory"));
    frames(&Seeds::of(&corpus, "protocol_frames")?)?;
    radio(&Seeds::of(&corpus, "protocol_radio")?)?;
    let tables = Seeds::of(&corpus, "protocol_table")?;
    for table in Table::standard() {
        tables.add(table.name, table.bytes)?;
    }
    Ok(())
}

/// A console frame of every type, and two streams of them all: one of raw bytes, and one in the form
/// that `protocol_frames` frames by itself.
fn frames(seeds: &Seeds) -> io::Result<()> {
    let mut raw = vec![0u8];
    let mut framed = vec![1u8];
    let mut seq = 0;
    macro_rules! frame {
        ($t:ident, $name:expr, $payload:expr) => {{
            let payload = $payload;
            let mut wire = [0u8; MAX_WIRE];
            let n = encode_frame(MsgType::$t, seq, &payload, &mut wire).expect("a frame");
            let mut one = vec![0u8];
            one.extend_from_slice(&wire[..n]);
            seeds.add($name, &one)?;
            raw.extend_from_slice(&wire[..n]);

            let n = encode_payload(&payload, &mut wire).expect("a payload");
            let index = MsgType::ALL
                .iter()
                .position(|t| *t == MsgType::$t)
                .expect("in the list");
            framed.extend_from_slice(&[index as u8, seq as u8, 0, 0, n as u8]);
            framed.extend_from_slice(&wire[..n]);
            seq += 1;
        }};
    }

    let mut envelope = [0u8; MAX_RADIO_PAYLOAD];
    let report = NodeMsg::Event {
        table_mark: 0x1234,
        id: 2,
        value: 1,
        count: 7,
    };
    let uplink = encode_node_msg(&report, &mut envelope).expect("an envelope");
    let mut command = [0u8; MAX_RADIO_PAYLOAD];
    let downlink = encode_node_cmd(&NodeCmd::Describe, &mut command).expect("an envelope");
    let mut record = [0u8; 128];
    let entry = encode_payload(&node_entry(), &mut record).expect("a record");

    frame!(
        Hello,
        "hello",
        Hello {
            firmware_name: "radio_button",
            firmware_version: "v1.2.0",
            session_id: 7
        }
    );
    frame!(
        Log,
        "log",
        Log {
            level: Level::Info,
            uptime_us: 1_234_567,
            module: "radio",
            message: "20.5 °C"
        }
    );
    frame!(Print, "print", Print { text: "hello\r\n" });
    frame!(
        Event,
        "event",
        Event {
            name: "click",
            fields: [("count", "3"), ("button", "a")].into_iter().collect()
        }
    );
    frame!(
        ShellResponse,
        "shell-response",
        ShellResponse {
            cmd_id: 9,
            chunk: 1,
            end: Some(ShellResult::NotFound),
            text: "no such command\n"
        }
    );
    frame!(
        ShellCompletions,
        "shell-completions",
        ShellCompletions {
            req_id: 4,
            token_start: 7,
            common_prefix: "s",
            candidates: [
                Candidate {
                    text: "status",
                    kind: CandidateKind::Command
                },
                Candidate {
                    text: "stack",
                    kind: CandidateKind::Menu
                },
            ]
            .into_iter()
            .collect(),
            more: false,
        }
    );
    frame!(Dropped, "dropped", Dropped { count: 42 });
    frame!(
        MgmtResponse,
        "mgmt-response",
        MgmtResponse {
            req_id: 3,
            chunk: 0,
            end: Some(MgmtResult::Ok),
            data: &record[..entry]
        }
    );
    frame!(
        Uplink,
        "uplink",
        Uplink {
            node_addr: NODE,
            counter: 300,
            rssi: -71,
            lqi: 12,
            data: &envelope[..uplink]
        }
    );
    for (name, event) in [
        (
            "channel-rssi",
            GatewayEvent::ChannelRssi {
                channel: 3,
                rssi: -110,
            },
        ),
        (
            "downlink",
            GatewayEvent::Downlink {
                node_addr: NODE,
                item: 5,
                outcome: TxOutcome::Delivered,
                ack_rssi: Some(-64),
            },
        ),
        ("key-renewed", GatewayEvent::KeyRenewed { node_addr: NODE }),
        ("join-refused", GatewayEvent::JoinRefused { node_addr: NODE }),
    ] {
        frame!(GatewayEvent, name, event);
    }
    frame!(
        ShellCommand,
        "shell-command",
        ShellCommand {
            cmd_id: 9,
            line: "system status"
        }
    );
    frame!(
        ShellComplete,
        "shell-complete",
        ShellComplete {
            req_id: 4,
            line: "system s",
            cursor: 8
        }
    );
    for (name, op) in ops(&command[..downlink]) {
        frame!(MgmtRequest, name, MgmtRequest { req_id: 3, op });
    }

    seeds.add("stream-raw", &raw)?;
    seeds.add("stream-framed", &framed)
}

/// Every management operation.
fn ops<'a>(downlink: &'a [u8]) -> Vec<(&'static str, MgmtOp<'a>)> {
    vec![
        ("op-describe", MgmtOp::Describe),
        ("op-node-list", MgmtOp::NodeList),
        (
            "op-node-add",
            MgmtOp::NodeAdd {
                addr: NODE,
                key: KEY,
                name: "kitchen",
                class: Class::Sleeping,
                tx_floor: 64,
                rx_floor: 0,
            },
        ),
        ("op-node-remove", MgmtOp::NodeRemove { addr: NODE }),
        (
            "op-node-update",
            MgmtOp::NodeUpdate {
                addr: NODE,
                name: Some("hall"),
                class: Some(Class::Listening),
                table: None,
            },
        ),
        ("op-node-key-reveal", MgmtOp::NodeKeyReveal { addr: NODE }),
        ("op-node-key-renew", MgmtOp::NodeKeyRenew { addr: NODE }),
        ("op-pairing-open", MgmtOp::PairingOpen { window_s: 60 }),
        ("op-pairing-cancel", MgmtOp::PairingCancel),
        (
            "op-queue-push",
            MgmtOp::QueuePush {
                node_addr: NODE,
                ttl_s: 3600,
                data: downlink,
            },
        ),
        (
            "op-queue-list",
            MgmtOp::QueueList {
                node_addr: Some(NODE),
            },
        ),
        (
            "op-queue-drop",
            MgmtOp::QueueDrop {
                node_addr: NODE,
                item: None,
            },
        ),
        ("op-rssi-config", MgmtOp::RssiConfig { period_ms: 1000 }),
        ("op-provision", MgmtOp::Provision(provision())),
        ("op-join-open", MgmtOp::JoinOpen { window_s: 30 }),
    ]
}

fn provision() -> Provision {
    Provision {
        addr: None,
        gw_addr: GATEWAY,
        key: KEY,
        band: Band::Us915,
        channel: 2,
    }
}

fn node_entry() -> NodeEntry<'static> {
    NodeEntry {
        addr: NODE,
        name: "kitchen",
        class: Class::Sleeping,
        table: 0x0bad_cafe,
        seen_s_ago: Some(12),
        rssi: Some(-71),
        uplinks: 300,
        queued: 1,
        renewing: false,
    }
}

/// A radio envelope of every message and command, and a record of every type.
fn radio(seeds: &Seeds) -> io::Result<()> {
    let table = Table::standard()[0].bytes;
    let mut buf = [0u8; 128];
    for (name, msg) in [
        (
            "msg-info",
            NodeMsg::Info(NodeInfo {
                firmware_name: "radio_climate",
                firmware_version: "v1.2.0",
                session_id: 7,
                class: Class::Sleeping,
                wants_time: true,
                table: 0x0bad_cafe,
            }),
        ),
        (
            "msg-report",
            NodeMsg::Report {
                table_mark: 0x1234,
                values: [(0, 2150), (1, -5), (9, 1)].into_iter().collect(),
            },
        ),
        (
            "msg-event",
            NodeMsg::Event {
                table_mark: 0x1234,
                id: 2,
                value: 1,
                count: 7,
            },
        ),
        (
            "msg-shell",
            NodeMsg::Shell(ShellResponse {
                cmd_id: 9,
                chunk: 0,
                end: Some(ShellResult::Ok),
                text: "ok\n",
            }),
        ),
        (
            "msg-table",
            NodeMsg::Table {
                from: 0,
                last: false,
                data: &table[..32],
            },
        ),
    ] {
        let n = encode_node_msg(&msg, &mut buf).expect("an envelope");
        seeds.add(name, &buf[..n])?;
    }
    for (name, cmd) in [
        (
            "cmd-shell",
            NodeCmd::Shell {
                epoch: 0xdead_beef,
                cmd_id: 9,
                line: "system status",
            },
        ),
        (
            "cmd-set",
            NodeCmd::Set {
                table_mark: 0x1234,
                id: 5,
                value: -40,
            },
        ),
        (
            "cmd-time",
            NodeCmd::Time {
                unix: 1_798_761_600,
                utc_offset_min: 60,
            },
        ),
        ("cmd-describe", NodeCmd::Describe),
        ("cmd-table", NodeCmd::Table { from: 64 }),
    ] {
        let n = encode_node_cmd(&cmd, &mut buf).expect("an envelope");
        seeds.add(name, &buf[..n])?;
    }
    macro_rules! record {
        ($name:expr, $record:expr) => {{
            let n = encode_payload(&$record, &mut buf).expect("a record");
            seeds.add(concat!("record-", $name), &buf[..n])?;
        }};
    }
    for (name, role) in [
        (
            "record-device-gateway",
            DeviceRole::Gateway {
                capacity: 32,
                nodes: 3,
            },
        ),
        (
            "record-device-node",
            DeviceRole::Node {
                gw_addr: Some(GATEWAY),
            },
        ),
    ] {
        let info = DeviceInfo {
            role,
            addr: NODE,
            band: Band::Eu868,
            channel: 0,
            firmware_name: "radio_button",
            firmware_version: "v1.2.0",
        };
        let n = encode_payload(&info, &mut buf).expect("a record");
        seeds.add(name, &buf[..n])?;
    }
    record!("node-entry", node_entry());
    record!(
        "node-key",
        NodeKey {
            addr: NODE,
            key: KEY,
            tx_floor: 64,
            rx_floor: 300
        }
    );
    record!("paired", Paired { addr: NODE });
    record!("queue-id", QueueId { item: 5 });
    record!(
        "queue-entry",
        QueueEntry {
            node_addr: NODE,
            item: 5,
            age_s: 1,
            ttl_s: 3600,
            data: b"\x12\x34\x03"
        }
    );
    record!("provisioned", Provisioned { addr: NODE });
    record!("joined", Joined { gw_addr: GATEWAY });
    record!("provision", provision());
    Ok(())
}
