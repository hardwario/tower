//! `protocol_radio`: the radio application schema and the management records.
//!
//! * The whole input is decoded as a `NodeMsg` envelope (what the host does with a forwarded
//!   `Uplink.data`) and as a `NodeCmd` envelope (what a node does with a downlink), and as the
//!   record of a management reply, of every type. Decodes must be total, fail with the documented
//!   error, and round-trip whatever they accept.
//! * The same bytes also drive [`arbitrary`] to BUILD `NodeMsg` / `NodeCmd` values the way node
//!   firmware and the host do, checking the encoders never emit an over-MTU envelope and that
//!   everything they emit decodes back to the same value.
#![no_main]

use arbitrary::{Arbitrary, Unstructured};
use libfuzzer_sys::fuzz_target;
use tower_fuzz::{
    check_encode_node_cmd, check_encode_node_msg, check_node_cmd, check_node_msg, check_record,
};
use tower_protocol::ShellResponse;
use tower_protocol::ShellResult;
use tower_protocol::props::Class;
use tower_protocol::radio::{MAX_REPORT, NodeCmd, NodeInfo, NodeMsg};

const RESULTS: [ShellResult; 7] = [
    ShellResult::Ok,
    ShellResult::NotFound,
    ShellResult::BadArgument,
    ShellResult::Storage,
    ShellResult::Denied,
    ShellResult::Busy,
    ShellResult::Failed,
];

#[derive(Arbitrary, Debug)]
enum MsgSpec<'a> {
    Info {
        firmware_name: &'a str,
        firmware_version: &'a str,
        session_id: u32,
        table: u32,
        sleeping: bool,
        wants_time: bool,
    },
    Report {
        table_mark: u16,
        values: Vec<(u8, i32)>,
    },
    Event {
        table_mark: u16,
        id: u8,
        value: i32,
        count: u32,
    },
    Shell {
        cmd_id: u16,
        chunk: u16,
        end: Option<u8>,
        text: &'a str,
    },
    Table {
        from: u16,
        last: bool,
        data: &'a [u8],
    },
}

impl<'a> MsgSpec<'a> {
    fn build(&self) -> NodeMsg<'a> {
        match *self {
            MsgSpec::Info {
                firmware_name,
                firmware_version,
                session_id,
                table,
                sleeping,
                wants_time,
            } => NodeMsg::Info(NodeInfo {
                firmware_name,
                firmware_version,
                session_id,
                table,
                class: if sleeping {
                    Class::Sleeping
                } else {
                    Class::Listening
                },
                wants_time,
            }),
            // A node never packs more than MAX_REPORT values into one Report.
            MsgSpec::Report {
                table_mark,
                ref values,
            } => NodeMsg::Report {
                table_mark,
                values: values.iter().copied().take(MAX_REPORT).collect(),
            },
            MsgSpec::Event {
                table_mark,
                id,
                value,
                count,
            } => NodeMsg::Event {
                table_mark,
                id,
                value,
                count,
            },
            MsgSpec::Shell {
                cmd_id,
                chunk,
                end,
                text,
            } => NodeMsg::Shell(ShellResponse {
                cmd_id,
                chunk,
                end: end.map(|code| RESULTS[code as usize % RESULTS.len()]),
                text,
            }),
            MsgSpec::Table { from, last, data } => NodeMsg::Table { from, last, data },
        }
    }
}

#[derive(Arbitrary, Debug)]
enum CmdSpec<'a> {
    Shell { epoch: u32, cmd_id: u16, line: &'a str },
    Set { table_mark: u16, id: u8, value: i32 },
    Time { unix: u32, utc_offset_min: i16 },
    Describe,
    Table { from: u16 },
}

impl<'a> CmdSpec<'a> {
    fn build(&self) -> NodeCmd<'a> {
        match *self {
            CmdSpec::Shell { epoch, cmd_id, line } => NodeCmd::Shell { epoch, cmd_id, line },
            CmdSpec::Set {
                table_mark,
                id,
                value,
            } => NodeCmd::Set {
                table_mark,
                id,
                value,
            },
            CmdSpec::Time { unix, utc_offset_min } => NodeCmd::Time { unix, utc_offset_min },
            CmdSpec::Describe => NodeCmd::Describe,
            CmdSpec::Table { from } => NodeCmd::Table { from },
        }
    }
}

fuzz_target!(|data: &[u8]| {
    // Decoder side: the same bytes under every interpretation a consumer may apply.
    check_node_msg(data);
    check_node_cmd(data);
    check_record(data);

    // Encoder side: values built from the bytes.
    let mut u = Unstructured::new(data);
    while let Ok(spec) = MsgSpec::arbitrary(&mut u) {
        check_encode_node_msg(&spec.build());
        let Ok(cmd) = CmdSpec::arbitrary(&mut u) else {
            break;
        };
        check_encode_node_cmd(&cmd.build());
        if u.is_empty() {
            break;
        }
    }
});
