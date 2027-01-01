//! `protocol_table`: the property table with which a node describes itself (`tower_protocol::table`).
//!
//! The input is such a table, as a host puts it together from what a node sends it: [`check`] is total,
//! and what it lets through reads back whole, is written again as the very same bytes, and says only what
//! the host's screens, topics and parsers can take.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| tower_fuzz::check_table(data));
