//! What the nodes are: the property table each has, asked for over the radio where nobody here knows it,
//! and what has to go when a node runs another app.

use std::collections::BTreeSet;

use tower_protocol::radio::NodeCmd;
use tower_protocol::table::{self, MAX_TABLE, NO_TABLE, Table};

use super::queue::{Cmd, CmdKind, DEFAULT_QUEUE_TTL};
use super::{Engine, Output, log};
use crate::api::{Error, ErrorCode};
use crate::{tables, topics};

/// Ticks after the last sign of a property table on its way until a node is asked for it again: a piece
/// comes every second or so, on US 915 with retries every few.
pub(super) const TABLE_RETRY_TICKS: u64 = 10;
/// The longest pause between two requests for a table that does not come: each costs the node an uplink.
pub(super) const TABLE_RETRY_MAX_TICKS: u64 = 3600;
/// So long after the request another node with the same table is asked when it speaks: the first one sleeps
/// through it, or is gone. (A node that hears the request answers within seconds.)
pub(super) const TABLE_SILENT_TICKS: u64 = 60;

/// A node's property table that no one here knows, on its way from the node ([`Engine::want_table`]). Each
/// node has its own: what one sends can spoil nothing that another does.
#[derive(Debug, Clone, Default)]
pub(super) struct Fetch {
    /// It was asked for: a piece nobody asked for is not taken.
    pub(super) asked: bool,
    /// What came so far, from the start: the next request goes on from there.
    pub(super) have: Vec<u8>,
    /// Not asked again before this tick, and then for how long not.
    pub(super) not_before: u64,
    pub(super) pause: u64,
    /// Until this tick the other nodes with the same table need not be asked.
    pub(super) answers_until: u64,
    /// After this tick a request the gateway reported nothing about is not waiting there any more.
    pub(super) lapses: u64,
    /// How often what came was not the table that the node names. (Once may be chance: the node was
    /// flashed with another app in between.) One that says what no table may counts as [`SPOILT`]: it
    /// would come again.
    pub(super) spoilt: u8,
}

/// So many spoilt answers, and the node is not asked again until it names another table or the bridge
/// restarts.
pub(super) const SPOILT: u8 = 2;

impl Engine {
    /// Node `i` runs another app than the one it was read by: it names the table `fingerprint` now, or a
    /// value of it says that the one this host has is not its own (`NO_TABLE`). What was made for the old
    /// one goes: the sets, here and on the gateway (the node would ignore those). The states published by
    /// it go once it is known what the node has instead.
    pub(super) fn app_changed(&mut self, i: usize, fingerprint: u32, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        let src = node.entry.addr;
        node.changed = true;
        node.fingerprint = fingerprint;
        node.before = node.table.take().or(node.before);
        node.fetch = Fetch::default();
        if fingerprint != NO_TABLE {
            node.props
                .stash
                .retain(|v| v.mark == table::table_mark(fingerprint));
        }
        let why = Error::new(ErrorCode::NodeGone, "the node runs another app now");
        let of_the_old = |cmd: &Cmd| cmd.set().is_some() || cmd.kind == CmdKind::Table;
        for item in self.take_back(out, i, None, of_the_old, &why) {
            self.drop_stale(out, src, item);
        }
    }

    /// Read node `i` by the table it names, if that is known: from now on its values are published under
    /// the names of this table, and every state that is not one of them goes. The report that follows a
    /// `NodeInfo` publishes the node's own.
    pub(super) fn read_by_table(&mut self, i: usize, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        let Some(table) = tables::get(node.fingerprint) else {
            return;
        };
        node.table = Some(table);
        node.kind = table.name.to_string();
        node.fetch = Fetch::default();
        self.clear_values(i, out);
    }

    /// Clear the published tables that no node names any more: with every change of an app that is being
    /// written comes another one.
    pub(super) fn clear_tables(&mut self, out: &mut Vec<Output>) {
        let named: BTreeSet<u32> = self
            .nodes
            .iter()
            .flat_map(|n| [n.table, n.before])
            .flatten()
            .map(|t| t.fingerprint)
            .collect();
        let gone: Vec<u32> = self.published_tables.difference(&named).copied().collect();
        for fingerprint in gone {
            self.published_tables.remove(&fingerprint);
            out.push(Output::Publish {
                topic: topics::table(&self.prefix, fingerprint),
                payload: Vec::new(),
                retain: true,
            });
        }
    }

    /// An uplink came from `src`. If its table is known to no one here, ask for it, or for the rest of
    /// it. Of several nodes with the same one a single one is asked, as long as it answers.
    pub(super) fn want_table(&mut self, src: u32, out: &mut Vec<Output>) {
        let Some(i) = self.node_index(src) else {
            return;
        };
        let fingerprint = self.nodes[i].fingerprint;
        if self.nodes[i].table.is_some() || fingerprint == NO_TABLE {
            return;
        }
        if let Some(table) = tables::get(fingerprint) {
            // Learned by somebody else in this process.
            return self.table_known(table, out);
        }
        let tick = self.tick;
        let another_answers = self
            .nodes
            .iter()
            .any(|n| n.entry.addr != src && n.fingerprint == fingerprint && tick < n.fetch.answers_until);
        let node = &mut self.nodes[i];
        let f = &mut node.fetch;
        // The request may wait on the gateway for a node that sleeps.
        let waits = node.queue.queued.iter().any(|q| q.cmd.kind == CmdKind::Table) && tick < f.lapses;
        if waits || another_answers || f.spoilt >= SPOILT || tick < f.not_before {
            return;
        }
        if node.taught >= tables::MAX_PER_NODE {
            f.spoilt = SPOILT;
            log(
                out,
                format!(
                    "node {} had {} different apps since the start: restart the bridge to read this one",
                    topics::node_hex(src),
                    node.taught
                ),
            );
            return self.clear_values(i, out);
        }
        node.queue.queued.retain(|q| q.cmd.kind != CmdKind::Table);
        f.asked = true;
        f.pause = f.pause.max(TABLE_RETRY_TICKS);
        f.not_before = tick + f.pause;
        f.pause = (f.pause * 2).min(TABLE_RETRY_MAX_TICKS);
        f.answers_until = tick + TABLE_SILENT_TICKS;
        f.lapses = tick + DEFAULT_QUEUE_TTL;
        let from = f.have.len() as u16; // at most `MAX_TABLE`
        if from == 0 {
            log(
                out,
                format!(
                    "node {} has an app this bridge does not know: asking for its properties",
                    topics::node_hex(src)
                ),
            );
        }
        self.queue_cmd(out, src, &NodeCmd::Table { from }, CmdKind::Table);
    }

    /// A piece of a property table ([`want_table`](Self::want_table)). They come one after the other, each
    /// confirmed; what does not join on is not taken, and asked for again.
    pub(super) fn on_table(&mut self, src: u32, from: u16, last: bool, data: &[u8], out: &mut Vec<Output>) {
        let Some(i) = self.node_index(src) else {
            return;
        };
        let node = &mut self.nodes[i];
        let (fingerprint, f) = (node.fingerprint, &mut node.fetch);
        if !f.asked || f.spoilt >= SPOILT || usize::from(from) != f.have.len() {
            return;
        }
        f.have.extend_from_slice(data);
        f.pause = TABLE_RETRY_TICKS;
        f.not_before = self.tick + TABLE_RETRY_TICKS;
        f.answers_until = f.not_before;
        node.changed = true;
        // The node has the request, whatever became of the gateway's report of that.
        node.queue.queued.retain(|q| q.cmd.kind != CmdKind::Table);
        if !last && f.have.len() <= MAX_TABLE {
            return;
        }
        let bytes = std::mem::take(&mut f.have);
        let whole = table::fingerprint(&bytes) == fingerprint;
        let learned = if whole {
            tables::learn(&bytes)
        } else {
            Err("what came is not the table it names".into())
        };
        match learned {
            Ok(table) => {
                node.taught += 1;
                log(
                    out,
                    format!(
                        "node {} described itself: `{}`, {} properties",
                        topics::node_hex(src),
                        table.name,
                        table.props.len()
                    ),
                );
                out.push(Output::KeepTable(table));
                self.table_known(table, out);
            }
            Err(why) => {
                f.spoilt = if whole { SPOILT } else { f.spoilt + 1 };
                let given_up = f.spoilt >= SPOILT;
                log(
                    out,
                    format!(
                        "node {}: cannot read its property table ({why}); {}",
                        topics::node_hex(src),
                        if given_up {
                            "its values are not published"
                        } else {
                            "asking again"
                        }
                    ),
                );
                if given_up {
                    // What it had before is not what it has.
                    self.clear_values(i, out);
                }
            }
        }
    }

    /// A table has become known: read every node by it that names it.
    fn table_known(&mut self, table: &'static Table, out: &mut Vec<Output>) {
        for i in 0..self.nodes.len() {
            if self.nodes[i].fingerprint == table.fingerprint && self.nodes[i].table.is_none() {
                self.drop_queued(out, self.nodes[i].entry.addr, |cmd| cmd.kind == CmdKind::Table);
                self.read_by_table(i, out);
                self.nodes[i].changed = true;
                self.publish_stash(i, out);
            }
        }
    }
}
