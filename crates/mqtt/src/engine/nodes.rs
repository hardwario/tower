//! The mirror of the gateway's registry: a row per node, what its uplinks say of it, its name, and its
//! message on `nodes/{addr}`.

use std::collections::BTreeSet;

use tower_host::mgmt::NodeEntryOwned;
use tower_protocol::mgmt::{self, MgmtOp};
use tower_protocol::props::{COMMON, Class, Prop, common};
use tower_protocol::radio::{self, NodeMsg};
use tower_protocol::table::{NO_TABLE, Table};

use super::describing::Fetch;
use super::mgmt::OpKind;
use super::props::{PropMirror, Value};
use super::queue::QueueMirror;
use super::shell::ShellLine;
use super::{Engine, Event, NodeView, Output, RadioSample, Uplink, json, log};
use crate::api::{Error, ErrorCode};
use crate::payload::{self, Health};
use crate::{tables, topics};

/// Uplinks held (not dropped) while the startup registry sync is still in flight.
const HELD_UPLINKS: usize = 16;
/// Distinct unregistered senders tracked for drop accounting (the table resets beyond).
const UNREGISTERED_TRACKED: usize = 32;

/// The registry mirror row (device truth + host-side enrichment).
#[derive(Debug, Clone)]
pub(super) struct NodeMirror {
    pub(super) entry: NodeEntryOwned,
    /// Which property table the node has: its `NodeInfo`'s. Until this run hears one, the one the
    /// gateway's registry stored (`entry.table`, written by an earlier run), so a restarted bridge
    /// checks sets and publishes values at once. `NO_TABLE`: neither.
    pub(super) fingerprint: u32,
    /// The table its values are read by, once it is known (`tables::get`).
    pub(super) table: Option<&'static Table>,
    /// The table of the app it had before, until the states published by that are cleared.
    pub(super) before: Option<&'static Table>,
    /// Its table on its way here, while nobody here knows it.
    pub(super) fetch: Fetch,
    /// How many tables this process learned from it.
    pub(super) taught: u16,
    /// The name in the table; until it is known, the one in the node's firmware name.
    pub(super) kind: String,
    /// The remote-shell lines on their way to it, and those whose reply is awaited.
    pub(super) shell: Vec<ShellLine>,
    /// The highest radio counter of this node's uplinks published by this process (`None`
    /// until the first, and again after a `node_add` re-key). An uplink at or below it is a
    /// replay and is dropped: see [`Engine::on_uplink`].
    pub(super) last_counter: Option<u32>,
    /// Its property values: retained topics published, values waiting for the table.
    pub(super) props: PropMirror,
    /// The commands on their way to it.
    pub(super) queue: QueueMirror,
    /// Unix time of its last uplink: what this process heard, or the dongle's count at a listing.
    pub(super) seen: Option<u64>,
    /// The health in its last message, which has to follow when that changes by itself.
    pub(super) told_health: Health,
    /// Its message, or its queue, no longer says how it is: published when the input is done with
    /// ([`Engine::tell_changes`]).
    pub(super) changed: bool,
    /// What Home Assistant was told of it, and that it may have to be told more.
    pub(super) announced: Option<serde_json::Value>,
    pub(super) news: bool,
    /// It said what it is since this bridge began: all its values come with that.
    pub(super) introduced: bool,
    /// Another gateway tells it of this node, which was not heard here since.
    pub(super) elsewhere: bool,
}

impl NodeMirror {
    /// A node of a listing that had no row yet, or one the gateway just registered.
    fn new(entry: NodeEntryOwned) -> Self {
        let table = tables::get(entry.table);
        Self {
            fingerprint: entry.table,
            table,
            before: None,
            fetch: Fetch::default(),
            taught: 0,
            kind: table.map_or_else(String::new, |t| t.name.to_string()),
            entry,
            shell: Vec::new(),
            last_counter: None,
            props: PropMirror::default(),
            queue: QueueMirror::default(),
            seen: None,
            told_health: Health::Unknown,
            changed: true,
            announced: None,
            news: true,
            introduced: false,
            elsewhere: false,
        }
    }

    /// The value of `prop`, no event, that it reported last.
    pub(super) fn value(&self, prefix: &str, prop: &Prop) -> Option<serde_json::Value> {
        let topic = topics::node_prop(prefix, self.entry.addr, prop);
        let said: payload::State = serde_json::from_slice(self.props.retained.get(&topic)?).ok()?;
        Some(said.value)
    }

    /// Everything about it has to be published again: the broker may have lost it.
    pub(super) fn tell_again(&mut self) {
        self.changed = true;
        self.queue.told = None;
    }

    /// The seconds between its full reports: as it reported the setting, or the default of it.
    fn heartbeat(&self) -> u32 {
        let of = |props: &[Prop]| {
            let setting = props.iter().find(|p| p.id == common::HEARTBEAT)?;
            u32::try_from(setting.access.default()?).ok()
        };
        self.props
            .heartbeat
            .or_else(|| of(self.table?.props))
            .or_else(|| of(COMMON))
            .unwrap_or(u32::MAX)
    }

    pub(super) fn health(&self, now: u64) -> Health {
        Health::of(self.seen.map(|t| now.saturating_sub(t)), self.heartbeat())
    }

    /// Whether the node is lost; one that nobody ever heard is when the bridge has listened for long
    /// enough, `tick` seconds.
    pub(super) fn is_lost(&self, now: u64, tick: u64) -> bool {
        let silent = self.seen.map_or(tick, |t| now.saturating_sub(t));
        Health::of(Some(silent), self.heartbeat()) == Health::Lost
    }

    /// Take the dongle's word of when it last heard the node. Its count is in whole seconds: one that
    /// tells what this process heard itself changes nothing.
    fn listed(&mut self, now: u64) {
        let listed = self.entry.seen_s_ago.map(|s| now.saturating_sub(u64::from(s)));
        self.seen = match (self.seen, listed) {
            (Some(own), Some(listed)) if listed <= own + 2 => Some(own),
            (own, listed) => own.max(listed),
        };
    }

    fn payload(&self, now: u64) -> payload::Node {
        payload::Node {
            addr: topics::node_hex(self.entry.addr),
            name: self.entry.name.clone(),
            kind: self.kind.clone(),
            table: (self.fingerprint != NO_TABLE).then(|| tables::hex(self.fingerprint)),
            class: self.entry.class.into(),
            last_seen: self.seen,
            health: self.health(now),
            rssi: self.entry.rssi,
            uplinks: self.entry.uplinks,
            queued: self.not_delivered(),
            renewing: self.entry.renewing,
        }
    }
}

/// Is `name` acceptable as a node name? Printable text only: names are echoed on plain
/// terminal output (`nodes list`, service logs), so control characters, the bidi
/// embedding/override/isolate controls and anything else non-printable are refused at
/// the source. Length (1..=`MAX_NODE_NAME` bytes) is the caller's check.
fn printable_name(name: &str) -> bool {
    name.chars()
        .all(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

/// A node name as the bridge stores it: in NFC, so one typed with a combining mark (`n` and a
/// caron, as macOS often sends `ň`) is the same name as the one typed precomposed; and without the
/// blanks around it, which nobody sees (a name of nothing else is none).
pub(super) fn nfc(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.trim().nfc().collect()
}

/// A name as two names are compared for looking the same: NFC, lower case.
fn fold(name: &str) -> String {
    nfc(name).to_lowercase()
}

/// What to call a node whose table is not known yet, by its firmware name: `radio_button` → `button`.
fn kind_of(firmware_name: &str) -> String {
    firmware_name
        .strip_prefix("radio_")
        .unwrap_or(firmware_name)
        .replace('_', "-")
}

/// The auto-name `kind:n` (`button:0`), the kind clipped on a char boundary so the whole
/// name fits [`mgmt::MAX_NODE_NAME`]: the dongle refuses a longer one, and the node, still
/// unnamed, would be named again (and refused again) on every heartbeat. A clipped kind can
/// match another one's, but the caller's search for a free `n` keeps the name unique.
pub(super) fn auto_name(kind: &str, n: u32) -> String {
    let suffix = format!(":{n}");
    let mut end = kind.len().min(mgmt::MAX_NODE_NAME.saturating_sub(suffix.len()));
    while !kind.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &kind[..end])
}

impl Engine {
    pub(super) fn node_index(&self, addr: u32) -> Option<usize> {
        self.nodes.iter().position(|n| n.entry.addr == addr)
    }

    /// The registered node that `arg` names by its name; any address is taken for one.
    pub(super) fn node_named(&self, arg: &str) -> Result<u32, Error> {
        topics::parse_node_hex(arg)
            .or_else(|| {
                self.nodes
                    .iter()
                    .find(|n| n.entry.name == arg)
                    .map(|n| n.entry.addr)
            })
            .ok_or_else(|| ErrorCode::UnknownNode.into())
    }

    /// One forwarded uplink. Only **registered** nodes reach MQTT: the host is the last
    /// line before the public topic tree, so a sender the registry doesn't know (a stale
    /// mirror aside) is dropped and counted, not published, whatever let it through the
    /// gateway. Before the first registry sync the mirror is simply empty, so those
    /// uplinks are parked and replayed once it lands.
    ///
    /// **Replays across a gateway reboot.** The dongle persists each node's replay lane only
    /// at the first and then every 32 accepted frames of a boot (EEPROM wear), so after a reboot it accepts up to 31 of a
    /// node's already-seen counters once more: recorded uplinks an attacker replays would be
    /// published as new events. The host keeps the node's highest published counter and drops
    /// anything at or below it. A node's counter only grows (it jumps to its next reserved block
    /// across a node reboot), so nothing genuine is lost; a re-keyed node (a `node_add`, a new
    /// pairing) starts over. RAM-only: a host restarted together with the dongle has no record
    /// (docs/security-model.md, 4.1).
    pub(super) fn on_uplink(&mut self, u: Uplink, out: &mut Vec<Output>) {
        let src = u.node_addr;
        let Some(i) = self.node_index(src) else {
            if !self.registry_synced {
                if self.held.len() < HELD_UPLINKS {
                    self.held.push(u);
                }
                return;
            }
            // Keep the radio-graph mark (something authenticated transmitted); it
            // never leaves the process.
            out.push(Output::Event(Event::Radio(RadioSample::Rx {
                node: src,
                rssi: u.rssi,
            })));
            return self.drop_unregistered(src, out);
        };
        let node = &mut self.nodes[i];
        if let Some(last) = node.last_counter.filter(|&last| u.counter <= last) {
            return log(
                out,
                format!(
                    "dropped uplink from {}: counter {} <= {last} already published (a replay, e.g. after a gateway reboot)",
                    topics::node_hex(src),
                    u.counter
                ),
            );
        }
        node.last_counter = Some(u.counter);
        // The device tracks this too; mirrored, it is live without polling NodeList.
        node.seen = Some(self.now.unix);
        node.entry.rssi = Some(u.rssi);
        node.elsewhere = false;
        node.entry.uplinks = node.entry.uplinks.saturating_add(1);
        node.changed = true;
        self.uplinks += 1;
        out.push(Output::Event(Event::Radio(RadioSample::Rx {
            node: src,
            rssi: u.rssi,
        })));
        out.push(Output::Publish {
            topic: topics::node_uplink(&self.prefix, src),
            payload: json(&payload::Uplink {
                counter: u.counter,
                rssi: u.rssi,
                lqi: u.lqi,
                len: u.data.len(),
                hex: u.data.iter().map(|b| format!("{b:02x}")).collect(),
                ts: self.now.unix,
            }),
            retain: false,
        });
        self.on_node_msg(src, u.counter, &u.data, out);
        self.want_table(src, out);
        self.want_values(src, out);
    }

    /// Account one uplink from a sender the registry doesn't know: log at 1, 10, 100, …
    /// drops per sender (bounded noise), and on the first one re-list the registry in case
    /// the mirror is merely stale.
    fn drop_unregistered(&mut self, src: u32, out: &mut Vec<Output>) {
        let count = match self.unregistered.iter_mut().find(|(a, _)| *a == src) {
            Some((_, c)) => {
                *c += 1;
                *c
            }
            None => {
                if self.unregistered.len() >= UNREGISTERED_TRACKED {
                    self.unregistered.clear();
                }
                self.unregistered.push((src, 1));
                self.list_nodes(out);
                1
            }
        };
        let mut n = count;
        while n % 10 == 0 {
            n /= 10;
        }
        if n == 1 {
            log(
                out,
                format!(
                    "dropped uplink from unregistered node {} ({count} so far): not in the gateway registry, not published",
                    topics::node_hex(src)
                ),
            );
        }
    }

    /// Decode one forwarded radio-application payload: the host side of the
    /// "gateway is a transparent bridge" contract.
    fn on_node_msg(&mut self, src: u32, counter: u32, data: &[u8], out: &mut Vec<Output>) {
        let ts = self.now.unix;
        match radio::decode_node_msg(data) {
            Ok(NodeMsg::Report { table_mark, values }) => {
                for (id, value) in values {
                    let value = Value {
                        mark: table_mark,
                        id,
                        value,
                        count: None,
                        counter,
                        ts,
                    };
                    self.on_prop(src, value, out);
                }
            }
            Ok(NodeMsg::Event {
                table_mark,
                id,
                value,
                count,
            }) => {
                let value = Value {
                    mark: table_mark,
                    id,
                    value,
                    count: Some(count),
                    counter,
                    ts,
                };
                self.on_prop(src, value, out);
            }
            Ok(NodeMsg::Info(info)) => self.on_node_info(src, &info, out),
            Ok(NodeMsg::Shell(chunk)) => self.on_shell_chunk(src, &chunk, out),
            Ok(NodeMsg::Table { from, last, data }) => self.on_table(src, from, last, data, out),
            Err(tower_protocol::Error::SchemaMismatch { got }) => {
                log(
                    out,
                    format!(
                        "node {} speaks radio schema {got:#06x}, this bridge {:#06x}; rebuild both \
                     from the same checkout",
                        topics::node_hex(src),
                        radio::RADIO_TAG
                    ),
                );
            }
            Err(_) => {
                log(
                    out,
                    format!(
                        "node {}: undecodable application payload ({} B)",
                        topics::node_hex(src),
                        data.len()
                    ),
                );
            }
        }
    }

    /// A `NodeInfo` heartbeat: enrich the mirror (the table, the class), store the table's fingerprint in
    /// the gateway's registry when it differs from the stored one (once per node, or after a
    /// reflash with another app: an EEPROM write per heartbeat would wear the part), and
    /// auto-name unnamed nodes, `button:0` style, host-side by design (the gateway firmware
    /// never interprets payloads).
    fn on_node_info(&mut self, src: u32, info: &radio::NodeInfo<'_>, out: &mut Vec<Output>) {
        let Some(i) = self.node_index(src) else {
            return; // unregistered node: forwarded but not ours to manage
        };
        self.nodes[i].introduced = true;
        if self.nodes[i].fingerprint != info.table {
            self.app_changed(i, info.table, out);
            if info.table == NO_TABLE {
                self.clear_values(i, out);
            }
        }
        let known = self.nodes[i].table.is_some();
        if !known {
            self.nodes[i].kind = kind_of(info.firmware_name);
            self.read_by_table(i, out);
        }
        let class = (info.class != self.nodes[i].entry.class).then_some(info.class);
        let store = (info.table != self.nodes[i].entry.table).then_some(info.table);
        let name = self.nodes[i].entry.name.is_empty().then(|| {
            // Auto-name: smallest free index for this kind.
            (0..)
                .map(|n| auto_name(&self.nodes[i].kind, n))
                .find(|name| !self.nodes.iter().any(|m| fold(&m.entry.name) == fold(name)))
                .unwrap()
        });
        if let Some(name) = &name {
            log(
                out,
                format!("auto-naming node {} \"{name}\"", topics::node_hex(src)),
            );
        }
        if name.is_some() || class.is_some() || store.is_some() {
            let op = MgmtOp::NodeUpdate {
                addr: src,
                name: name.as_deref(),
                class,
                table: store,
            };
            // The mirror takes an update only once it is queued: one refused up front (the serial
            // link is down) never reaches the dongle, and the next heartbeat tries again.
            if self
                .issue(out, OpKind::NodeUpdate { addr: src }, op, None)
                .is_some()
            {
                let entry = &mut self.nodes[i].entry;
                if let Some(name) = name {
                    entry.name = name;
                }
                entry.class = info.class;
                entry.table = info.table;
            }
        }
        self.nodes[i].changed = true;
        self.nodes[i].queue.describe_asked = false;
        self.publish_stash(i, out);
        if info.wants_time {
            self.queue_time(out, src);
        }
    }

    /// Validate a node name for `node_add` / `node_rename`: the host is the only writer
    /// (the gateway firmware stores whatever it is given): 1..=`MAX_NODE_NAME` bytes of
    /// printable text ([`printable_name`]), not a node-address lookalike (`<node>`
    /// arguments resolve hex first, so such a name could never be addressed), and unique:
    /// name lookup takes the first match, so a duplicate would silently shadow (and
    /// misroute commands meant for) one of the two.
    ///
    /// The name is checked as stored, in NFC ([`nfc`]); one that differs from another node's
    /// only in case or Unicode form is refused too, as it would look the same in a list.
    pub(super) fn check_name(&self, name: &str, addr: u32) -> Result<(), Error> {
        let bad = |why: String| Err(Error::new(ErrorCode::BadArgument, why));
        if name.is_empty() {
            return bad("name is empty".into());
        }
        if name.len() > mgmt::MAX_NODE_NAME {
            return bad(format!(
                "name is {} bytes, at most {} (a letter such as č or ů takes 2)",
                name.len(),
                mgmt::MAX_NODE_NAME
            ));
        }
        if !printable_name(name) {
            return bad("name must be printable text (no control characters)".into());
        }
        if topics::parse_node_hex(name).is_some() {
            return bad("name must not look like a node address (0xHHHHHHHH)".into());
        }
        if let Some(other) = self
            .nodes
            .iter()
            .find(|n| n.entry.addr != addr && n.entry.name == name)
        {
            return bad(format!(
                "name \"{name}\" is already used by {}",
                topics::node_hex(other.entry.addr)
            ));
        }
        let folded = fold(name);
        if let Some(other) = self
            .nodes
            .iter()
            .find(|n| n.entry.addr != addr && fold(&n.entry.name) == folded)
        {
            return bad(format!(
                "name \"{name}\" is too close to \"{}\" of {} (only case or Unicode form differs)",
                other.entry.name,
                topics::node_hex(other.entry.addr)
            ));
        }
        Ok(())
    }

    /// Mirror a node the gateway just confirmed (OTA join / cable add) ahead of the
    /// `NodeList` refresh, so its first uplinks (typically the `NodeInfo` that drives
    /// auto-naming) aren't dropped as unregistered in the window before the list answers.
    /// The refresh's merge then replaces the row with device truth.
    pub(super) fn provisional_node(&mut self, addr: u32, name: &str, class: Class) {
        if self.node_index(addr).is_some() {
            return;
        }
        self.nodes.push(NodeMirror::new(NodeEntryOwned {
            addr,
            name: name.to_string(),
            class,
            table: NO_TABLE,
            seen_s_ago: None,
            rssi: None,
            uplinks: 0,
            queued: 0,
            renewing: false,
        }));
        self.registry_changed = true;
    }

    /// Node `id` left the registry, seen in the `NodeRemove` answer or in a listing without it, or the
    /// bridge leaves the broker to another one: what was on its way to it ends for the reason `why`
    /// (`gone` is its dropped mirror row), each shell dialog with its one terminal `done`, and its
    /// retained topics are cleared (empty payloads).
    pub(super) fn node_gone(
        &mut self,
        out: &mut Vec<Output>,
        id: u32,
        gone: Option<NodeMirror>,
        why: &Error,
    ) {
        self.withdraw(id, gone.as_ref().is_some_and(|n| n.elsewhere), out);
        let mut tables = [None, None];
        let mut topics = BTreeSet::from([
            topics::node(&self.prefix, id),
            topics::node_queue(&self.prefix, id),
        ]);
        if let Some(gone) = gone {
            tables = [gone.table, gone.before];
            topics.extend(gone.props.retained.into_keys());
            for line in gone.shell {
                self.shell_error(out, id, &line, why.clone());
            }
            for cmd in gone.queue.into_commands() {
                self.reject_cmd(out, id, &cmd, why.clone());
            }
        }
        // Every state its app and any standard one has, not only those this run published (an external
        // broker keeps the retained topics of an earlier run).
        topics.extend(self.foreign_topics(id, None, tables));
        for topic in topics {
            out.push(Output::Publish {
                topic,
                payload: Vec::new(),
                retain: true,
            });
        }
        self.registry_changed = true;
    }

    /// Merge a fresh `NodeList` into the mirror: keep host-side enrichment (the table,
    /// the values, what is on its way) for surviving nodes, take the registry's table for a new row (at
    /// the bridge's first listing above all), publish adds/changes, clear removals.
    pub(super) fn merge_registry(&mut self, fresh: Vec<NodeEntryOwned>, out: &mut Vec<Output>) {
        // A rename, class or table change still waiting for its answer was mirrored when it was
        // issued, and a listing answered before it predates it: keep the mirror's name, class and
        // table, or the node's next `NodeInfo` would see it unnamed again and auto-name over the
        // rename (or store its table again).
        let updating: Vec<u32> = self
            .pending_mgmt
            .iter()
            .filter_map(|p| match p.op {
                OpKind::NodeUpdate { addr } => Some(addr),
                _ => None,
            })
            .collect();
        let before = self.nodes.len();
        let mut next: Vec<NodeMirror> = Vec::with_capacity(fresh.len());
        for mut entry in fresh {
            let mut node = match self.node_index(entry.addr) {
                Some(i) => {
                    let mut old = self.nodes.remove(i);
                    if updating.contains(&entry.addr) {
                        entry.name = std::mem::take(&mut old.entry.name);
                        entry.class = old.entry.class;
                        entry.table = old.entry.table;
                    }
                    old.entry = entry;
                    old
                }
                None => NodeMirror::new(entry),
            };
            node.listed(self.now.unix);
            node.changed = true;
            next.push(node);
        }
        // Anything left in the old mirror was removed on the device (e.g. a `node_remove` whose
        // answer was lost): clean up as that answer would have.
        for gone in std::mem::replace(&mut self.nodes, next) {
            self.node_gone(out, gone.entry.addr, Some(gone), &ErrorCode::NodeGone.into());
        }
        self.clear_tables(out);
        self.registry_changed = true;
        // Their number is news (at the start above all: who asks then must not read "0 nodes").
        if before != self.nodes.len() {
            self.publish_stats(out);
        }
    }

    /// The registry as `node_list` answers it.
    pub(super) fn node_payloads(&self) -> Vec<payload::Node> {
        self.nodes.iter().map(|n| n.payload(self.now.unix)).collect()
    }

    /// The node's message. The table it names goes ahead of it, once per connection to the broker.
    pub(super) fn publish_node(&mut self, out: &mut Vec<Output>, i: usize) {
        if let Some(table) = self.nodes[i].table
            && self.published_tables.insert(table.fingerprint)
        {
            out.push(Output::Publish {
                topic: topics::table(&self.prefix, table.fingerprint),
                payload: json(&payload::Table::from(table)),
                retain: true,
            });
        }
        let node = self.nodes[i].payload(self.now.unix);
        self.nodes[i].told_health = node.health;
        self.nodes[i].news = true;
        out.push(Output::Publish {
            topic: topics::node(&self.prefix, self.nodes[i].entry.addr),
            payload: json(&node),
            retain: true,
        });
    }

    pub(super) fn emit_registry(&self, out: &mut Vec<Output>) {
        let views = self.nodes.iter().map(|n| NodeView {
            addr: n.entry.addr,
            name: n.entry.name.clone(),
            kind: n.kind.clone(),
            table: n.table,
            class: n.entry.class.into(),
            last_seen: n.seen,
            health: n.health(self.now.unix),
            rssi: n.entry.rssi,
            uplinks: n.entry.uplinks,
            queued: n.not_delivered(),
            renewing: n.entry.renewing,
            queue: n.queue_entries(),
        });
        out.push(Output::Event(Event::Registry(views.collect())));
    }
}
