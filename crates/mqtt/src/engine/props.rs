//! The nodes' property values: what they report, published by their tables, and what they are asked to
//! set.

use std::collections::{BTreeMap, BTreeSet};

use tower_protocol::props::{Access, common};
use tower_protocol::radio::NodeCmd;
use tower_protocol::table::{self, NO_TABLE, Table};

use super::describing::SPOILT;
use super::queue::{CmdKind, SetCmd};
use super::{Engine, Event, Output, SetFate, SetNews, json, log};
use crate::api::{Error, ErrorCode};
use crate::{payload, topics};

/// The property side of a [`NodeMirror`](super::nodes::NodeMirror).
#[derive(Debug, Clone, Default)]
pub(super) struct PropMirror {
    /// The retained topics of the node's values with their last payload: published
    /// again on every connect to the broker, cleared when the node leaves.
    pub(super) retained: BTreeMap<String, Vec<u8>>,
    /// Values that arrived before the node's table was known: published once it is.
    pub(super) stash: Vec<Value>,
    /// Its `heartbeat`, once it has reported it: how long a silence is nothing unusual.
    pub(super) heartbeat: Option<u32>,
}

/// One property value as a node sent it: read at once, or held in [`PropMirror::stash`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Value {
    /// Which table it is to be read by ([`table::table_mark`]).
    pub(super) mark: u16,
    pub(super) id: u8,
    pub(super) value: i32,
    /// `Some` for an event (its running count).
    pub(super) count: Option<u32>,
    pub(super) counter: u32,
    pub(super) ts: u64,
}

/// At most this many values wait for a node's table (of a state the newest only): a full report, and
/// the events of the minute it may take.
const STASH: usize = 64;

impl Engine {
    /// One property value from node `src` (taf): a state or setting goes to its retained
    /// `state/{prop}` or `setting/{prop}` topic, an event (with its `count`) to `event/{prop}`, named by the node's
    /// table. Before that is known the value waits in the mirror; and if it is not known which table
    /// that is (neither a `NodeInfo` this run nor a fingerprint in the gateway's registry, e.g. a node
    /// paired while no bridge ran), the node is asked for its `NodeInfo`.
    pub(super) fn on_prop(&mut self, src: u32, v: Value, out: &mut Vec<Output>) {
        let Some(i) = self.node_index(src) else {
            return;
        };
        let fingerprint = self.nodes[i].fingerprint;
        if fingerprint != NO_TABLE && v.mark != table::table_mark(fingerprint) {
            // Flashed with another app, and the `NodeInfo` that said so found no host at the gateway.
            log(
                out,
                format!(
                    "node {} has another app than it had: asking which",
                    topics::node_hex(src)
                ),
            );
            self.app_changed(i, NO_TABLE, out);
            self.nodes[i].kind.clear();
        }
        let Some(table) = self.nodes[i].table else {
            let stash = &mut self.nodes[i].props.stash;
            let older = stash
                .iter()
                .position(|o| (o.mark, o.id, o.count, v.count) == (v.mark, v.id, None, None));
            match older {
                Some(older) => stash[older] = v,
                None if stash.len() < STASH => stash.push(v),
                None => {}
            }
            if self.nodes[i].fingerprint == NO_TABLE {
                self.ask_to_describe(out, src);
            }
            return;
        };
        let Value {
            id,
            value,
            count,
            counter,
            ts,
            ..
        } = v;
        let Some(prop) = table.prop(id) else {
            log(
                out,
                format!(
                    "node {}: property {id} is not in its table (`{}`)",
                    topics::node_hex(src),
                    table.name
                ),
            );
            return;
        };
        if prop.id == common::HEARTBEAT {
            self.nodes[i].props.heartbeat = u32::try_from(value).ok();
        }
        let topic = topics::node_prop(&self.prefix, src, prop);
        let value = payload::prop_value(&prop.ty, value);
        let payload = match count {
            Some(count) => json(&payload::PropEvent {
                value,
                count,
                counter,
                ts,
            }),
            None => {
                let payload = json(&payload::State { value, ts });
                self.nodes[i]
                    .props
                    .retained
                    .insert(topic.clone(), payload.clone());
                self.nodes[i].news = true;
                payload
            }
        };
        out.push(Output::Publish {
            topic,
            payload,
            retain: count.is_none(),
        });
    }

    /// Publish the values of node `i` that waited for its table.
    pub(super) fn publish_stash(&mut self, i: usize, out: &mut Vec<Output>) {
        if self.nodes[i].table.is_none() || self.nodes[i].props.stash.is_empty() {
            return;
        }
        // The node's message first: it names the table that the values are to be read by.
        self.nodes[i].changed = false;
        self.registry_changed = true;
        self.publish_node(out, i);
        let src = self.nodes[i].entry.addr;
        let mark = table::table_mark(self.nodes[i].fingerprint);
        for v in std::mem::take(&mut self.nodes[i].props.stash) {
            if v.mark == mark {
                self.on_prop(src, v, out);
            }
        }
    }

    /// Clear the values that node `i` may have published under another app: what this run published, and
    /// what an earlier one left retained (on an external broker retained topics outlive this process), by
    /// the table it had before and by those of the standard apps.
    pub(super) fn clear_values(&mut self, i: usize, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        let (src, table, before) = (node.entry.addr, node.table, node.before.take());
        let mut clear: BTreeSet<String> = std::mem::take(&mut node.props.retained).into_keys().collect();
        clear.extend(self.foreign_topics(src, table, [before, None]));
        for topic in clear {
            out.push(Output::Publish {
                topic,
                payload: Vec::new(),
                retain: true,
            });
        }
        self.clear_tables(out);
    }

    /// The retained topics (states, controls, settings) of node `addr` under `also` and the standard apps
    /// that are not `keep`'s: what it may have published under another app.
    pub(super) fn foreign_topics(
        &self,
        addr: u32,
        keep: Option<&Table>,
        also: [Option<&'static Table>; 2],
    ) -> BTreeSet<String> {
        let topics_of = |table: &Table| -> BTreeSet<String> {
            let values = table.props.iter().filter(|p| p.access != Access::Event);
            values.map(|p| topics::node_prop(&self.prefix, addr, p)).collect()
        };
        let keep = keep.map(topics_of).unwrap_or_default();
        Table::standard()
            .iter()
            .chain(also.into_iter().flatten())
            .flat_map(topics_of)
            .filter(|topic| !keep.contains(topic))
            .collect()
    }

    /// An uplink came from `src`. A node says all it has with its heartbeat only, so of one that was paired
    /// before this bridge began little is known for a while: it is asked for the rest. One node at a time, as
    /// the gateway's queue is short and a sleeping node takes its command with the uplink after this one.
    pub(super) fn want_values(&mut self, src: u32, out: &mut Vec<Output>) {
        let Some(i) = self.node_index(src) else {
            return;
        };
        let wanted = self.nodes[i].table.is_some() && !self.nodes[i].introduced;
        if wanted && !self.nodes.iter().any(|n| n.queue.describe_asked) {
            self.ask_to_describe(out, src);
        }
    }

    /// `nodes/{addr}/set/{prop}`: validate against the node's table and queue a `Set`. The
    /// node's next `Report` (on the property's `state` or `setting` topic) confirms it; one that will not
    /// get there is told on `rejected/{prop}`.
    pub(super) fn on_set_req(&mut self, node: u32, name: &str, data: &[u8], out: &mut Vec<Output>) {
        if let Err(error) = self.set(node, name, data, out) {
            let value = payload::set_value(data)
                .unwrap_or_else(|_| String::from_utf8_lossy(data).into_owned().into());
            self.reject_set(out, node, name, value, error);
        }
    }

    fn set(&mut self, node: u32, name: &str, data: &[u8], out: &mut Vec<Output>) -> Result<(), Error> {
        let i = self.node_index(node).ok_or(ErrorCode::UnknownNode)?;
        let Some(table) = self.nodes[i].table else {
            let fingerprint = self.nodes[i].fingerprint;
            if fingerprint == NO_TABLE {
                self.ask_to_describe(out, node);
            } else {
                self.want_table(node, out);
            }
            // (It may have been known already to somebody else in this process.)
            let asked = self.nodes[i].queue.describe_asked
                || (fingerprint != NO_TABLE && self.nodes[i].fetch.spoilt < SPOILT);
            return Err(Error::new(
                ErrorCode::NotReady,
                if asked {
                    "its properties are not known yet (it has been asked to describe itself)"
                } else {
                    "its properties are not known, and it cannot be asked now"
                },
            ));
        };
        let prop = table.prop_named(name).ok_or_else(|| {
            let why = format!("a `{}` has no property `{name}`", table.name);
            Error::new(ErrorCode::NotFound, why)
        })?;
        if !prop.access.settable_over_radio() {
            let why = match prop.access {
                Access::LocalSetting { .. } => "it is set on the node's USB cable only",
                _ => "it is not a property to set",
            };
            return Err(Error::new(ErrorCode::Denied, why));
        }
        let value =
            payload::parse_set(&prop.ty, data).map_err(|why| Error::new(ErrorCode::BadArgument, why))?;
        let kind = CmdKind::Set(SetCmd {
            id: prop.id,
            prop: prop.name,
            value: payload::prop_value(&prop.ty, value),
        });
        let cmd = NodeCmd::Set {
            table_mark: table::table_mark(table.fingerprint),
            id: prop.id,
            value,
        };
        self.queue_cmd(out, node, &cmd, kind);
        Ok(())
    }

    /// A set that will not reach the node: on the property's `rejected` topic, and to the front ends.
    pub(super) fn reject_set(
        &self,
        out: &mut Vec<Output>,
        node: u32,
        prop: &str,
        value: serde_json::Value,
        error: Error,
    ) {
        out.push(Output::Publish {
            topic: topics::node_rejected(&self.prefix, node, prop),
            payload: json(&payload::Rejected {
                value: value.clone(),
                error: error.clone(),
                ts: self.now.unix,
            }),
            retain: false,
        });
        out.push(Output::Event(Event::Set(SetNews {
            node,
            prop: prop.to_string(),
            value,
            fate: SetFate::Rejected(error),
        })));
    }
}
