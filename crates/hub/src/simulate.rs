//! A simulated Radio Dongle (`--simulate`, "Try the demo"): a [`Device`] that stands where the
//! serial thread stands in a real gateway, so the real engine, the real embedded broker and
//! everything above them run on a laptop and in CI without a board.
//!
//! It answers the engine's management requests as the gateway firmware does (the registry, the
//! downlink queue, the pairing window, the keys, within the real dongle's limits) and plays the
//! nodes of its [`Scenario`] (by default one of each standard kind, `tower_protocol::props::KINDS`):
//! each sends its `NodeInfo` and a full report first, then a report of drifting values on its
//! period, and the button and motion nodes an event now and then. A node offline sends nothing
//! and takes no downlink. A [`SimCmd`], from the scenario's schedule or the service's handle,
//! changes the network while it runs, drops the serial link or loads another scenario. A downlink
//! goes to a listening node within a second and to a sleeping one right after its next uplink; a
//! `set` comes back as a report of the new value, a shell line as a one-chunk answer. A pairing
//! window "joins" a new node after a few seconds. A `reboot` (the reset line) is a
//! new session: a `Hello`, the queue emptied.
//!
//! Nothing here is the firmware: it is just enough of it for the app's pages, the rules and the
//! tests to see a lively network.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use tower_gateway::queue::{PER_NODE_CAP, QUEUE_CAP};
use tower_gateway::registry::CAPACITY;
use tower_host::mgmt::DeviceInfoOwned;
use tower_host::port::Port;
use tower_mqtt::engine::{Input, SerialMsg};
use tower_mqtt::gateway::{Device, Gateway, GatewayConfig, StartError};
use tower_mqtt::mqtt::EmbeddedBroker;
use tower_mqtt::serial::Outbound;
use tower_mqtt::topics;
use tower_protocol::mgmt::{
    self, DeviceInfo, DeviceRole, MgmtOp, NodeEntry, NodeKey, Paired, QueueEntry, QueueId,
};
use tower_protocol::msg::{MgmtRequest, RadioStat};
use tower_protocol::props::{self, Access, Class, Kind, Type};
use tower_protocol::radio::{self, NodeCmd, NodeInfo, NodeMsg, NodeShellChunk};
use tower_protocol::{FrameDecoder, MsgType, decode_frame};

use crate::devices::{Described, DeviceError};
use crate::error::Error;
use crate::msg::{HubMsg, Reply};
use crate::scenario::{Addr, NodeSetup, Scenario, SimCmd, free_addr, parse_value};
use crate::usb::Usb;

pub(crate) type SimRequest = (SimCmd, Reply<serde_json::Value>);

/// The simulated gateway's radio address.
pub const GATEWAY_ADDR: u32 = 0x5157_0000;
/// Where the "port" of a simulated gateway shows.
pub const PORT: &str = "simulated";
/// The simulated dongle's USB serial number: the gateway's, whatever the settings choose.
pub const USB_SERIAL: &str = "bc-usb-dongle-simulated";
/// The first node's address; the others follow.
pub(crate) const FIRST_NODE: u32 = 0x5157_0101;
/// How fast the simulated network lives.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// Between a sleeping node's uplinks, and a listening node's heartbeats.
    pub sleeping_period: Duration,
    pub listening_period: Duration,
    /// A pairing window joins its node this long after it opened.
    pub join_after: Duration,
    /// A listening node takes a downlink this long after it was queued.
    pub listening_delivery: Duration,
    /// The ambient RSSI sample's cadence.
    pub ambient_every: Duration,
    /// The nodes' first uplinks: the first after `stagger`, each next one `stagger` later.
    pub stagger: Duration,
}

impl Pace {
    /// Demo speed: something happens every few seconds.
    pub const DEMO: Pace = Pace {
        sleeping_period: Duration::from_secs(10),
        listening_period: Duration::from_secs(15),
        join_after: Duration::from_secs(4),
        listening_delivery: Duration::from_millis(600),
        ambient_every: Duration::from_secs(5),
        stagger: Duration::from_millis(700),
    };

    /// Test speed: the whole cycle within a second or two.
    pub const FAST: Pace = Pace {
        sleeping_period: Duration::from_millis(800),
        listening_period: Duration::from_secs(1),
        join_after: Duration::from_millis(300),
        listening_delivery: Duration::from_millis(100),
        ambient_every: Duration::from_millis(500),
        stagger: Duration::from_millis(50),
    };
}

/// What the simulated dongle's `Describe` answers: the [`Gateway::start_on`] info.
///
/// [`Gateway::start_on`]: tower_mqtt::gateway::Gateway::start_on
pub fn device_info(scenario: &Scenario) -> DeviceInfoOwned {
    DeviceInfoOwned {
        role: DeviceRole::Gateway,
        addr: GATEWAY_ADDR,
        band: mgmt::BAND_EU868,
        channel: 0,
        node_capacity: CAPACITY as u8,
        node_count: scenario.nodes.len() as u8,
        provisioned: true,
        gw_addr: GATEWAY_ADDR,
        firmware_name: "radio_gateway".into(),
        firmware_version: "sim".into(),
    }
}

/// A gateway on a dongle simulated from `scenario`, which nothing drives from outside: the
/// scenario's own schedule and the requests over MQTT are all that happens to it. For
/// `tower gateway --simulate`; the service starts its own ([`Simulated`]), to drive it.
pub fn gateway(
    config: GatewayConfig,
    scenario: &Scenario,
    broker: &mut Option<EmbeddedBroker>,
) -> Result<Gateway, StartError> {
    let (_, commands) = mpsc::channel();
    let dongle = FakeDongle::new(scenario, commands, Arc::default());
    Gateway::start_on(
        config,
        PORT.into(),
        Box::new(dongle),
        device_info(scenario),
        broker,
    )
}

/// The USB ports of the simulated mode: the simulated dongle, while it is plugged in. Every start
/// of the gateway plays the scenario from its beginning.
pub(crate) struct Simulated {
    scenario: Scenario,
    /// The running dongle's "cable" is out (a `disconnect`).
    unplugged: Arc<AtomicBool>,
}

impl Simulated {
    pub(crate) fn new(scenario: Scenario) -> Self {
        Self {
            scenario,
            unplugged: Arc::default(),
        }
    }
}

impl Usb for Simulated {
    fn simulated(&self) -> bool {
        true
    }

    fn ports(&self) -> Result<Vec<Port>, String> {
        let dongle = Port {
            name: PORT.into(),
            usb: true,
            usb_serial: Some(USB_SERIAL.into()),
            usb_id: None,
        };
        let plugged = !self.unplugged.load(Ordering::Relaxed);
        Ok(plugged.then_some(dongle).into_iter().collect())
    }

    fn describe(&self, _port: &str) -> Result<Described, DeviceError> {
        Err(DeviceError::Simulated)
    }

    fn start(
        &self,
        port: &str,
        config: GatewayConfig,
        broker: &mut Option<EmbeddedBroker>,
        hub: &Sender<HubMsg>,
    ) -> Result<Gateway, StartError> {
        let (sim, commands) = mpsc::channel();
        let _ = hub.send(HubMsg::SimReady(sim));
        let dongle = FakeDongle::new(&self.scenario, commands, self.unplugged.clone());
        let info = device_info(&self.scenario);
        Gateway::start_on(config, port.to_string(), Box::new(dongle), info, broker)
    }
}

/// One simulated node.
struct Node {
    addr: u32,
    name: String,
    flags: u8,
    /// The kind the registry stores (the host writes it once it has seen the `NodeInfo`).
    stored_kind: u8,
    key: [u8; 16],
    /// What the node runs: `None` for a node installed by `NodeAdd` (it stays silent).
    kind: Option<&'static Kind>,
    values: Vec<(u8, i32)>,
    event_counts: Vec<(u8, u32)>,
    counter: u32,
    uplinks: u32,
    session_id: u32,
    /// Its next uplink, and whether it has introduced itself (`NodeInfo` + a full report).
    next: Instant,
    introduced: bool,
    heard: Option<Instant>,
    rssi: i8,
    period: Option<Duration>,
    offline: bool,
    /// Its key is replaced with its next uplink.
    renewing: bool,
}

impl Node {
    fn sleeping(&self) -> bool {
        self.flags & mgmt::NODE_FLAG_SLEEPING != 0
    }
}

/// One queued downlink.
struct Item {
    id: u16,
    node: u32,
    data: Vec<u8>,
    ttl: u16,
    queued: Instant,
    /// A listening node's delivery time.
    due: Option<Instant>,
}

/// The open pairing window.
struct Window {
    req_id: u16,
    until: Instant,
    join_at: Option<Instant>,
}

/// The simulated dongle. [`FakeDongle::new`] it, then hand it to `Gateway::start_on`.
pub struct FakeDongle {
    nodes: Vec<Node>,
    queue: Vec<Item>,
    next_item: u16,
    window: Option<Window>,
    session_id: u32,
    next_ambient: Instant,
    rng: u64,
    pace: Pace,
    commands: Receiver<SimRequest>,
    schedule: Vec<(Instant, SimCmd)>,
    /// Its serial link is down, as if unplugged; plugged in again when it is dropped.
    down: Arc<AtomicBool>,
    up_at: Option<Instant>,
}

impl FakeDongle {
    pub(crate) fn new(scenario: &Scenario, commands: Receiver<SimRequest>, down: Arc<AtomicBool>) -> Self {
        let pace = scenario.pace;
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let mut dongle = Self {
            nodes: Vec::new(),
            queue: Vec::new(),
            next_item: 1,
            window: None,
            session_id: 1,
            next_ambient: Instant::now() + pace.ambient_every,
            rng: seed | 1,
            pace,
            commands,
            schedule: Vec::new(),
            down,
            up_at: None,
        };
        dongle.play(scenario);
        dongle
    }

    fn play(&mut self, scenario: &Scenario) {
        let now = Instant::now();
        self.pace = scenario.pace;
        self.nodes.clear();
        self.queue.clear();
        for (i, setup) in scenario.nodes.iter().enumerate() {
            self.add_setup(setup, now + self.pace.stagger * (i as u32 + 1));
        }
        self.schedule = (scenario.schedule.iter())
            .map(|t| (now + Duration::from_secs(t.at_s), t.cmd.clone()))
            .collect();
    }

    fn add_setup(&mut self, setup: &NodeSetup, first: Instant) {
        let n = self.add_node(setup.addr, Some(setup.kind), first);
        if !setup.name.is_empty() {
            n.name = setup.name.clone();
            n.flags &= !mgmt::NODE_FLAG_UNNAMED;
        }
        if let Some(rssi) = setup.rssi {
            n.rssi = rssi;
        }
        n.period = setup.period;
        n.offline = setup.offline;
        for &(id, value) in &setup.values {
            set_value(&mut n.values, id, value);
        }
    }

    /// A pseudo-random number (xorshift: plenty for drifting values).
    fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    fn add_node(&mut self, addr: u32, kind: Option<&'static Kind>, first: Instant) -> &mut Node {
        let sleeping = kind.is_none_or(|k| k.class == Class::Sleeping);
        let mut key = [0u8; 16];
        for b in &mut key {
            *b = self.random() as u8;
        }
        let rssi = -55 - (self.random() % 30) as i8;
        let session_id = 1 + (self.random() % 1000) as u32;
        self.nodes.push(Node {
            addr,
            name: String::new(),
            flags: mgmt::NODE_FLAG_UNNAMED | if sleeping { mgmt::NODE_FLAG_SLEEPING } else { 0 },
            stored_kind: props::KIND_UNKNOWN,
            key,
            kind,
            values: kind.map(initial_values).unwrap_or_default(),
            event_counts: Vec::new(),
            counter: 0,
            uplinks: 0,
            session_id,
            next: first,
            introduced: false,
            heard: None,
            rssi,
            period: None,
            offline: false,
            renewing: false,
        });
        self.nodes.last_mut().expect("just added")
    }

    fn addrs(&self) -> Vec<u32> {
        self.nodes.iter().map(|n| n.addr).collect()
    }

    fn node_mut(&mut self, addr: u32) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.addr == addr)
    }

    fn index(&self, node: Addr) -> Result<usize, String> {
        (self.nodes.iter().position(|n| n.addr == node.0))
            .ok_or_else(|| format!("no node {}", topics::node_hex(node.0)))
    }

    fn command(
        &mut self,
        cmd: SimCmd,
        now: Instant,
        out: &mut Vec<SerialMsg>,
        link: &mut Vec<Input>,
    ) -> Result<serde_json::Value, String> {
        match cmd {
            SimCmd::Load { scenario } => {
                self.play(&scenario);
                self.reboot(out);
            }
            SimCmd::AddNode(spec) => {
                let added = spec.resolve(&mut self.addrs())?;
                for (i, setup) in added.iter().enumerate() {
                    self.add_setup(setup, now + self.pace.stagger * (i as u32 + 1));
                }
                self.relink(link);
                let addrs: Vec<String> = added.iter().map(|s| topics::node_hex(s.addr)).collect();
                return Ok(serde_json::json!({ "nodes": addrs }));
            }
            SimCmd::RemoveNode { node } => {
                let i = self.index(node)?;
                self.nodes.remove(i);
                self.queue.retain(|q| q.node != node.0);
                self.relink(link);
            }
            SimCmd::Set { node, prop, value } => {
                let i = self.index(node)?;
                let kind = self.nodes[i].kind.ok_or("the node runs no app")?;
                let prop = (kind.prop_named(&prop))
                    .filter(|p| p.access != Access::LocalParam)
                    .ok_or_else(|| format!("no property {prop} of a {} node", kind.name))?;
                let value = parse_value(prop, &value)?;
                let msgs = if prop.access == Access::Event {
                    vec![self.event(i, prop.id, value)]
                } else {
                    set_value(&mut self.nodes[i].values, prop.id, value);
                    reports(&[(prop.id, value)])
                };
                if !self.nodes[i].offline {
                    for data in msgs {
                        self.send(i, data, out);
                    }
                }
            }
            SimCmd::Rssi { node, rssi } => {
                let i = self.index(node)?;
                self.nodes[i].rssi = rssi;
            }
            SimCmd::Offline { node } | SimCmd::Online { node } => {
                let i = self.index(node)?;
                self.nodes[i].offline = matches!(cmd, SimCmd::Offline { .. });
            }
            SimCmd::Disconnect { for_s } => {
                if !self.down.swap(true, Ordering::Relaxed) {
                    link.push(Input::SerialDown {
                        error: "disconnected (simulated)".into(),
                    });
                }
                self.up_at = for_s.map(|s| now + Duration::from_secs(s));
            }
            SimCmd::Reconnect => self.reconnect(link),
            SimCmd::Pace { pace } => self.pace = pace.pace()?,
        }
        Ok(serde_json::Value::Null)
    }

    fn is_down(&self) -> bool {
        self.down.load(Ordering::Relaxed)
    }

    // The engine reads the registry again after a drop of the serial link.
    fn relink(&self, link: &mut Vec<Input>) {
        if !self.is_down() {
            link.push(Input::SerialDown {
                error: "the simulated network changed".into(),
            });
            link.push(Input::SerialUp);
        }
    }

    fn reconnect(&mut self, link: &mut Vec<Input>) {
        self.up_at = None;
        if self.down.swap(false, Ordering::Relaxed) {
            link.push(Input::SerialUp);
        }
    }

    fn on_commands(&mut self, now: Instant, out: &mut Vec<SerialMsg>, link: &mut Vec<Input>) {
        while let Ok((cmd, reply)) = self.commands.try_recv() {
            let _ = reply.send(self.command(cmd, now, out, link).map_err(Error::Invalid));
        }
        while let Some(at) = self.schedule.iter().position(|(t, _)| *t <= now) {
            let (_, cmd) = self.schedule.remove(at);
            if let Err(e) = self.command(cmd, now, out, link) {
                tracing::warn!("the simulation's schedule: {e}");
            }
        }
        if self.up_at.is_some_and(|t| t <= now) {
            self.reconnect(link);
        }
    }

    /// Answer one management request.
    fn on_request(&mut self, req_id: u16, op: MgmtOp<'_>, out: &mut Vec<SerialMsg>) {
        let now = Instant::now();
        let ok = |data: Vec<u8>| (mgmt::MGMT_OK, data);
        let (result, data) = match op {
            MgmtOp::Describe => ok(record(&DeviceInfo {
                role: DeviceRole::Gateway,
                addr: GATEWAY_ADDR,
                band: mgmt::BAND_EU868,
                channel: 0,
                node_capacity: CAPACITY as u8,
                node_count: self.nodes.len() as u8,
                provisioned: true,
                gw_addr: GATEWAY_ADDR,
                firmware_name: "radio_gateway",
                firmware_version: "sim",
            })),
            MgmtOp::NodeList => {
                let mut data = Vec::new();
                for n in &self.nodes {
                    let queued = self.queue.iter().filter(|i| i.node == n.addr).count();
                    data.extend(record(&NodeEntry {
                        addr: n.addr,
                        name: &n.name,
                        flags: n.flags,
                        kind: n.stored_kind,
                        last_seen: n
                            .heard
                            .map_or(mgmt::LAST_SEEN_NEVER, |t| now.duration_since(t).as_secs() as u32),
                        rssi: if n.heard.is_some() {
                            n.rssi
                        } else {
                            mgmt::RSSI_NONE
                        },
                        uplinks: n.uplinks,
                        queued: queued.min(255) as u8,
                        renewing: n.renewing,
                    }));
                }
                ok(data)
            }
            MgmtOp::NodeAdd {
                addr,
                key,
                name,
                flags,
                ..
            } => {
                if self.nodes.iter().any(|n| n.addr == addr) {
                    (mgmt::MGMT_BUSY, Vec::new())
                } else if self.nodes.len() >= CAPACITY {
                    (mgmt::MGMT_FULL, Vec::new())
                } else {
                    // A node installed by key (cable pairing, a moved key) runs nothing here: it
                    // stays in the registry, silent.
                    let n = self.add_node(addr, None, now);
                    n.key = key;
                    n.name = name.to_string();
                    n.flags = flags;
                    ok(Vec::new())
                }
            }
            MgmtOp::NodeRemove { addr } => match self.nodes.iter().position(|n| n.addr == addr) {
                Some(i) => {
                    self.nodes.remove(i);
                    self.queue.retain(|item| item.node != addr);
                    ok(Vec::new())
                }
                None => (mgmt::MGMT_NOT_FOUND, Vec::new()),
            },
            MgmtOp::NodeUpdate {
                addr,
                name,
                flags,
                kind,
            } => match self.node_mut(addr) {
                Some(n) => {
                    if let Some(name) = name {
                        n.name = name.to_string();
                    }
                    if let Some(flags) = flags {
                        n.flags = flags;
                    }
                    if let Some(kind) = kind {
                        n.stored_kind = kind;
                    }
                    ok(Vec::new())
                }
                None => (mgmt::MGMT_NOT_FOUND, Vec::new()),
            },
            MgmtOp::NodeRevealKey { addr } => match self.nodes.iter().find(|n| n.addr == addr) {
                Some(n) if n.renewing => (mgmt::MGMT_BUSY, Vec::new()),
                Some(n) => ok(record(&NodeKey {
                    addr,
                    key: n.key,
                    tx_floor: 1,
                    rx_floor: n.counter,
                })),
                None => (mgmt::MGMT_NOT_FOUND, Vec::new()),
            },
            MgmtOp::NodeRenewKey { addr } => match self.node_mut(addr) {
                Some(n) => {
                    n.renewing = true;
                    ok(Vec::new())
                }
                None => (mgmt::MGMT_NOT_FOUND, Vec::new()),
            },
            MgmtOp::PairingOpen { window } => {
                if self.window.is_some() {
                    (mgmt::MGMT_BUSY, Vec::new())
                } else {
                    let until = now + Duration::from_secs(window.into());
                    let join_at = now + self.pace.join_after;
                    self.window = Some(Window {
                        req_id,
                        until,
                        join_at: (join_at < until).then_some(join_at),
                    });
                    // Answered when the window ends: a join, or a timeout.
                    return;
                }
            }
            MgmtOp::PairingCancel => {
                if let Some(w) = self.window.take() {
                    out.push(mgmt_reply(w.req_id, mgmt::MGMT_TIMEOUT, Vec::new()));
                }
                ok(Vec::new())
            }
            MgmtOp::QueuePush { node_addr, ttl, data } => {
                match self
                    .nodes
                    .iter()
                    .find(|n| n.addr == node_addr)
                    .map(Node::sleeping)
                {
                    None => (mgmt::MGMT_NOT_FOUND, Vec::new()),
                    Some(_)
                        if self.queue.len() >= QUEUE_CAP
                            || self.queue.iter().filter(|i| i.node == node_addr).count() >= PER_NODE_CAP =>
                    {
                        (mgmt::MGMT_FULL, Vec::new())
                    }
                    Some(sleeping) => {
                        let id = self.next_item;
                        self.next_item = self.next_item.checked_add(1).unwrap_or(1);
                        self.queue.push(Item {
                            id,
                            node: node_addr,
                            data: data.to_vec(),
                            ttl,
                            queued: now,
                            due: (!sleeping).then_some(now + self.pace.listening_delivery),
                        });
                        ok(record(&QueueId { item: id }))
                    }
                }
            }
            MgmtOp::QueueList { node_addr } => {
                let mut data = Vec::new();
                for item in self
                    .queue
                    .iter()
                    .filter(|i| node_addr == 0 || i.node == node_addr)
                {
                    data.extend(record(&QueueEntry {
                        node_addr: item.node,
                        item: item.id,
                        age: now.duration_since(item.queued).as_secs().min(u16::MAX.into()) as u16,
                        ttl: item.ttl,
                        data: &item.data,
                    }));
                }
                ok(data)
            }
            MgmtOp::QueueDrop { node_addr, item } => {
                let before = self.queue.len();
                self.queue
                    .retain(|i| !(i.node == node_addr && item.is_none_or(|id| id == i.id)));
                if item.is_some() && self.queue.len() == before {
                    (mgmt::MGMT_NOT_FOUND, Vec::new())
                } else {
                    ok(Vec::new())
                }
            }
            MgmtOp::StatsConfig { .. } => ok(Vec::new()),
            // Node operations: a gateway does not serve them.
            MgmtOp::Provision(_) | MgmtOp::JoinOpen { .. } => (mgmt::MGMT_UNSUPPORTED, Vec::new()),
        };
        out.push(mgmt_reply(req_id, result, data));
    }

    /// The reset line: the dongle reboots (a new session, its RAM queue gone).
    fn reboot(&mut self, out: &mut Vec<SerialMsg>) {
        self.session_id += 1;
        self.queue.clear();
        // The list of the key renewals is in RAM, too.
        for n in &mut self.nodes {
            n.renewing = false;
        }
        // A reboot ends the window without an answer; the engine times the request out.
        self.window = None;
        out.push(SerialMsg::Hello {
            firmware_name: "radio_gateway".into(),
            firmware_version: "sim".into(),
            session_id: self.session_id,
        });
    }

    /// Everything that is due by `now`: the pairing window, the nodes' uplinks, the listening
    /// nodes' downlinks, the ambient RSSI.
    fn on_time(&mut self, now: Instant, out: &mut Vec<SerialMsg>) {
        if let Some(w) = &mut self.window {
            if w.join_at.is_some_and(|t| t <= now) {
                w.join_at = None;
                let req_id = w.req_id;
                self.window = None;
                if self.nodes.len() >= CAPACITY {
                    out.push(mgmt_reply(req_id, mgmt::MGMT_FULL, Vec::new()));
                } else {
                    let addr = free_addr(&self.addrs());
                    self.add_node(addr, props::kind("button"), now + Duration::from_secs(2));
                    out.push(mgmt_reply(req_id, mgmt::MGMT_OK, record(&Paired { addr })));
                }
            } else if w.until <= now {
                let req_id = w.req_id;
                self.window = None;
                out.push(mgmt_reply(req_id, mgmt::MGMT_TIMEOUT, Vec::new()));
            }
        }
        // Expired downlinks.
        let expired: Vec<(u32, u16)> = self
            .queue
            .iter()
            .filter(|i| i.ttl != 0 && now.duration_since(i.queued) >= Duration::from_secs(i.ttl.into()))
            .map(|i| (i.node, i.id))
            .collect();
        for (node, id) in expired {
            self.queue.retain(|i| i.id != id);
            out.push(tx(node, id, mgmt::TX_EXPIRED, None));
        }
        // Listening nodes take theirs at once.
        let due: Vec<u16> = self
            .queue
            .iter()
            .filter(|i| i.due.is_some_and(|t| t <= now))
            .map(|i| i.id)
            .collect();
        for id in due {
            self.deliver(id, out);
        }
        for i in 0..self.nodes.len() {
            if self.nodes[i].kind.is_some() && !self.nodes[i].offline && self.nodes[i].next <= now {
                self.uplink(i, now, out);
            }
        }
        if self.next_ambient <= now {
            self.next_ambient = now + self.pace.ambient_every;
            let rssi = -110 + (self.random() % 8) as i16;
            out.push(SerialMsg::Stat(RadioStat::Channel { channel: 0, rssi }));
        }
    }

    /// Node `i`'s turn: its introduction or a periodic report (and maybe an event), then the
    /// downlinks a sleeping node takes in the window after it.
    fn uplink(&mut self, i: usize, now: Instant, out: &mut Vec<SerialMsg>) {
        let Some(kind) = self.nodes[i].kind else {
            return;
        };
        let mut msgs: Vec<Vec<u8>> = Vec::new();
        if !self.nodes[i].introduced {
            self.nodes[i].introduced = true;
            msgs.push(info(kind, &self.nodes[i]));
            msgs.extend(reports(&self.nodes[i].values));
        } else {
            let drifted = self.drift(i);
            msgs.extend(reports(&drifted));
            if let Some(event) = self.maybe_event(i) {
                msgs.push(event);
            }
        }
        for data in msgs {
            self.send(i, data, out);
        }
        let period = match self.nodes[i].period {
            Some(period) => period,
            None if self.nodes[i].sleeping() => self.pace.sleeping_period,
            None => self.pace.listening_period,
        };
        // Up to a sixth of the period later, so the nodes drift apart.
        let jitter = Duration::from_millis(self.random() % (period.as_millis() as u64 / 6).max(1));
        self.nodes[i].next = now + period + jitter;
        if self.nodes[i].sleeping() {
            let addr = self.nodes[i].addr;
            let waiting: Vec<u16> = self
                .queue
                .iter()
                .filter(|q| q.node == addr)
                .map(|q| q.id)
                .collect();
            for id in waiting {
                self.deliver(id, out);
            }
        }
    }

    /// One uplink of node `i` carrying the envelope `data`.
    fn send(&mut self, i: usize, data: Vec<u8>, out: &mut Vec<SerialMsg>) {
        let jitter = (self.random() % 7) as i8 - 3;
        let n = &mut self.nodes[i];
        n.counter += 1;
        n.uplinks += 1;
        n.heard = Some(Instant::now());
        out.push(SerialMsg::Uplink {
            src: n.addr,
            counter: n.counter,
            rssi: i16::from(n.rssi.saturating_add(jitter)),
            lqi: 30,
            data,
        });
        // The dongle asks a node for a new key when it hears it (docs/firmware/radio.md).
        if std::mem::take(&mut n.renewing) {
            let node = n.addr;
            let key = std::array::from_fn(|_| self.random() as u8);
            self.nodes[i].key = key;
            out.push(SerialMsg::Stat(RadioStat::KeyRenewed { node }));
        }
    }

    /// Deliver queue item `id`: the gateway's TX report, then the node's answer (none from a
    /// node offline).
    fn deliver(&mut self, id: u16, out: &mut Vec<SerialMsg>) {
        let Some(at) = self.queue.iter().position(|q| q.id == id) else {
            return;
        };
        let item = self.queue.remove(at);
        let Some(i) = self.nodes.iter().position(|n| n.addr == item.node) else {
            return;
        };
        if self.nodes[i].offline {
            out.push(tx(item.node, item.id, mgmt::TX_NOT_DELIVERED, None));
            return;
        }
        out.push(tx(
            item.node,
            item.id,
            mgmt::TX_DELIVERED,
            Some(self.nodes[i].rssi),
        ));
        let Ok(cmd) = radio::decode_node_cmd(&item.data) else {
            return;
        };
        let answer: Vec<Vec<u8>> = match cmd {
            NodeCmd::Set { id, value } => {
                let kind = self.nodes[i].kind;
                let valid = kind.and_then(|k| k.prop(id)).is_some_and(|p| p.ty.accepts(value));
                if !valid {
                    return;
                }
                set_value(&mut self.nodes[i].values, id, value);
                reports(&[(id, value)])
            }
            NodeCmd::Shell { cmd_id, line, .. } => {
                let (result, text) = shell(line, self.nodes[i].kind);
                shell_chunks(cmd_id, result, &text)
            }
            NodeCmd::Time { .. } => Vec::new(),
            NodeCmd::Describe => match self.nodes[i].kind {
                Some(kind) => {
                    let mut msgs = vec![info(kind, &self.nodes[i])];
                    msgs.extend(reports(&self.nodes[i].values));
                    msgs
                }
                None => Vec::new(),
            },
        };
        for data in answer {
            self.send(i, data, out);
        }
    }

    /// Move node `i`'s measured values a little; the ones that moved.
    fn drift(&mut self, i: usize) -> Vec<(u8, i32)> {
        let Some(kind) = self.nodes[i].kind else {
            return Vec::new();
        };
        let mut moved = Vec::new();
        for slot in 0..self.nodes[i].values.len() {
            let (id, value) = self.nodes[i].values[slot];
            let Some(prop) = kind.prop(id) else { continue };
            let Type::Number {
                min, max, decimals, ..
            } = prop.ty
            else {
                continue;
            };
            if prop.access != Access::State {
                continue;
            }
            // One step of a random walk, in the property's own resolution: a tenth of a degree, a
            // percent of humidity, a few lux.
            let step = match prop.name {
                n if n.starts_with("temperature/") => 10_i32.pow(u32::from(decimals.saturating_sub(1))),
                "co2" => 5,
                "illuminance" => 30,
                _ => 10_i32.pow(u32::from(decimals)) / 2,
            }
            .max(1);
            let r = (self.random() % 3) as i32 - 1;
            let new = (value + r * step).clamp(min, max);
            if new != value {
                self.nodes[i].values[slot].1 = new;
                moved.push((id, new));
            }
        }
        moved
    }

    /// Now and then an event of node `i`'s kind: a click, a motion.
    fn maybe_event(&mut self, i: usize) -> Option<Vec<u8>> {
        let kind = self.nodes[i].kind?;
        let (prop, value) = match kind.name {
            "button" => (props::common::BUTTON, 2), // click
            "motion" => (props::motion::MOTION, 1),
            _ => return None,
        };
        if !self.random().is_multiple_of(3) {
            return None;
        }
        Some(self.event(i, prop, value))
    }

    fn event(&mut self, i: usize, prop: u8, value: i32) -> Vec<u8> {
        let counts = &mut self.nodes[i].event_counts;
        let count = match counts.iter_mut().find(|(id, _)| *id == prop) {
            Some((_, c)) => {
                *c += 1;
                *c
            }
            None => {
                counts.push((prop, 1));
                1
            }
        };
        envelope(&NodeMsg::Event {
            id: prop,
            value,
            count,
        })
    }
}

/// The next one starts plugged in: nothing could reconnect it before it runs.
impl Drop for FakeDongle {
    fn drop(&mut self) {
        self.down.store(false, Ordering::Relaxed);
    }
}

impl Device for FakeDongle {
    fn run(mut self: Box<Self>, input: Sender<Input>, frames: Receiver<Outbound>) {
        let mut dec = FrameDecoder::new();
        loop {
            let mut out = Vec::new();
            let mut link = Vec::new();
            match frames.recv_timeout(Duration::from_millis(50)) {
                // A frame sent while the link is down is lost, as on a real serial port.
                Ok(Outbound::Frame(_)) if self.is_down() => {}
                Ok(Outbound::Frame(frame)) => {
                    for &b in &frame {
                        let Some(inner) = dec.push(b) else { continue };
                        let Ok((MsgType::MgmtRequest, _, payload)) = decode_frame(inner) else {
                            continue;
                        };
                        if let Ok(req) = postcard::from_bytes::<MgmtRequest>(payload) {
                            self.on_request(req.req_id, req.op, &mut out);
                        }
                    }
                }
                Ok(Outbound::Reset) => self.reboot(&mut out),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            self.on_commands(now, &mut out, &mut link);
            self.on_time(now, &mut out);
            if !self.is_down() {
                link.extend(out.into_iter().map(Input::SerialFrame));
            }
            for msg in link {
                if input.send(msg).is_err() {
                    return;
                }
            }
        }
    }
}

/// What the firmware's `help` lists over the radio (`cmd_help` in `firmware/src/shell.rs`); a kind's
/// own commands follow.
const HELP: &str = "\
system resource print\r
system stack print\r
system eeprom print\r
system crash print\r
system settings print\r
system settings set <name>=<value>\r
system settings get <name>\r
system reboot\r
export\r
help\r
node status\r
";

/// A simulated node's shell: `help` is the real one's, any other command it lists is just
/// acknowledged, and what no node knows is refused as a real one refuses it.
fn shell(line: &str, kind: Option<&Kind>) -> (u8, String) {
    let own = match kind.map(|k| k.name) {
        Some("climate") => "climate print\r\n",
        Some("thermostat") => "thermostat program\r\nthermostat point\r\nlcd stats\r\nlcd dump\r\n",
        _ => "",
    };
    let known = format!("{HELP}{own}");
    let mut words = line.split_whitespace();
    if words.next() == Some("help") && words.next().is_none() {
        return (0, known);
    }
    // A command's words, without what it takes.
    let path = |command: &str| {
        let words = command.split_whitespace();
        words
            .take_while(|w| !w.starts_with('<') && !w.contains('='))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let asked = path(line);
    let hit = known
        .lines()
        .map(path)
        .any(|c| !c.is_empty() && asked.starts_with(&c));
    if hit {
        (0, format!("{line}: ok (simulated)"))
    } else {
        (1, "no such command (help lists them)".into())
    }
}

/// An answer as the radio carries it: cut where a packet is full, as the firmware does.
fn shell_chunks(cmd_id: u16, result: u8, text: &str) -> Vec<Vec<u8>> {
    let mut rest = text;
    let mut chunks = Vec::new();
    loop {
        let mut end = rest.len().min(radio::RADIO_SHELL_CHUNK);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (part, after) = rest.split_at(end);
        rest = after;
        chunks.push(envelope(&NodeMsg::Shell(NodeShellChunk {
            cmd_id,
            result,
            chunk: chunks.len() as u16,
            last: rest.is_empty(),
            text: part,
        })));
        if rest.is_empty() {
            return chunks;
        }
    }
}

/// A postcard record.
fn record<T: serde::Serialize>(value: &T) -> Vec<u8> {
    postcard::to_stdvec(value).unwrap_or_default()
}

/// A one-chunk management reply.
fn mgmt_reply(req_id: u16, result: u8, data: Vec<u8>) -> SerialMsg {
    SerialMsg::Mgmt {
        req_id,
        result,
        chunk: 0,
        last: true,
        data,
    }
}

/// The gateway's report of one TX attempt.
fn tx(dest: u32, item: u16, outcome: u8, ack_rssi: Option<i8>) -> SerialMsg {
    SerialMsg::Stat(RadioStat::Tx {
        dest,
        item,
        outcome,
        ack_rssi,
    })
}

/// A node message's radio envelope.
fn envelope(msg: &NodeMsg<'_>) -> Vec<u8> {
    let mut buf = [0u8; radio::MAX_RADIO_PAYLOAD];
    match radio::encode_node_msg(msg, &mut buf) {
        Ok(n) => buf[..n].to_vec(),
        Err(_) => Vec::new(),
    }
}

/// A node's `NodeInfo`.
fn info(kind: &Kind, node: &Node) -> Vec<u8> {
    let firmware = format!("radio_{}", kind.name);
    envelope(&NodeMsg::Info(NodeInfo {
        firmware_name: &firmware,
        firmware_version: "sim",
        session_id: node.session_id,
        sleeping: kind.class == Class::Sleeping,
        wants_time: kind.time,
    }))
}

/// `values` as reports of at most `MAX_REPORT` entries each.
fn reports(values: &[(u8, i32)]) -> Vec<Vec<u8>> {
    values
        .chunks(radio::MAX_REPORT)
        .map(|chunk| {
            let mut v = heapless::Vec::new();
            for &entry in chunk {
                let _ = v.push(entry);
            }
            envelope(&NodeMsg::Report(v))
        })
        .collect()
}

fn set_value(values: &mut Vec<(u8, i32)>, id: u8, value: i32) {
    match values.iter_mut().find(|(i, _)| *i == id) {
        Some(slot) => slot.1 = value,
        None => values.push((id, value)),
    }
}

/// A kind's starting values: every state, control and setting, plausible for a room.
fn initial_values(kind: &'static Kind) -> Vec<(u8, i32)> {
    kind.all()
        .filter(|p| p.access != Access::Event && p.access != Access::LocalParam)
        .map(|p| (p.id, initial(p)))
        .collect()
}

fn initial(p: &props::Prop) -> i32 {
    let scaled = |v: f64| match p.ty {
        Type::Number {
            decimals, min, max, ..
        } => ((v * 10f64.powi(i32::from(decimals))).round() as i32).clamp(min, max),
        _ => 0,
    };
    match p.name {
        n if n.starts_with("temperature/") => scaled(21.5),
        "humidity" => scaled(45.0),
        "illuminance" => scaled(320.0),
        "pressure" => scaled(985.0),
        "co2" => scaled(620.0),
        "setpoint" => scaled(21.0),
        _ if !p.default.is_empty() => p.ty.parse(p.default).unwrap_or(0),
        _ => match p.ty {
            Type::Number { min, max, .. } => 0.clamp(min, max),
            _ => 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request frame as the engine sends it.
    fn request(req_id: u16, op: &MgmtOp<'_>) -> Outbound {
        Outbound::Frame(tower_host::mgmt::encode_mgmt(0, req_id, op).unwrap())
    }

    fn reply_to(rx: &mpsc::Receiver<Input>, req_id: u16, within: Duration) -> (u8, Vec<u8>) {
        let until = Instant::now() + within;
        while let Ok(input) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if let Input::SerialFrame(SerialMsg::Mgmt {
                req_id: r,
                result,
                data,
                ..
            }) = input
                && r == req_id
            {
                return (result, data);
            }
        }
        panic!("no reply to request {req_id}");
    }

    fn running() -> (mpsc::Sender<Outbound>, mpsc::Receiver<Input>) {
        let (in_tx, in_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();
        let dongle = FakeDongle::new(&Scenario::default(), mpsc::channel().1, Arc::default());
        std::thread::spawn(move || Box::new(dongle).run(in_tx, out_rx));
        (out_tx, in_rx)
    }

    #[test]
    fn it_lists_a_node_of_every_kind_and_they_introduce_themselves() {
        let (tx, rx) = running();
        tx.send(request(1, &MgmtOp::NodeList)).unwrap();
        let (result, data) = reply_to(&rx, 1, Duration::from_secs(2));
        assert_eq!(result, mgmt::MGMT_OK);
        let nodes: Vec<NodeEntry> = tower_host::mgmt::parse_records(&data);
        assert_eq!(nodes.len(), props::KINDS.len());
        // Every node sends its NodeInfo first.
        let mut introduced = std::collections::BTreeSet::new();
        let until = Instant::now() + Duration::from_secs(6);
        while introduced.len() < props::KINDS.len() && Instant::now() < until {
            if let Ok(Input::SerialFrame(SerialMsg::Uplink { src, data, .. })) =
                rx.recv_timeout(Duration::from_millis(500))
                && let Ok(NodeMsg::Info(info)) = radio::decode_node_msg(&data)
            {
                assert!(props::kind_of_firmware(info.firmware_name).is_some());
                introduced.insert(src);
            }
        }
        assert_eq!(introduced.len(), props::KINDS.len());
    }

    #[test]
    fn a_pairing_window_joins_a_node_and_a_cancel_ends_one() {
        let (tx, rx) = running();
        tx.send(request(7, &MgmtOp::PairingOpen { window: 30 })).unwrap();
        tx.send(request(8, &MgmtOp::PairingOpen { window: 30 })).unwrap();
        assert_eq!(reply_to(&rx, 8, Duration::from_secs(1)).0, mgmt::MGMT_BUSY);
        let (result, data) = reply_to(&rx, 7, Pace::DEMO.join_after + Duration::from_secs(2));
        assert_eq!(result, mgmt::MGMT_OK);
        let paired: Paired = postcard::from_bytes(&data).unwrap();
        tx.send(request(9, &MgmtOp::NodeList)).unwrap();
        let listed = reply_to(&rx, 9, Duration::from_secs(1)).1;
        let nodes: Vec<NodeEntry> = tower_host::mgmt::parse_records(&listed);
        assert!(nodes.iter().any(|n| n.addr == paired.addr));
        tx.send(request(10, &MgmtOp::PairingOpen { window: 30 })).unwrap();
        tx.send(request(11, &MgmtOp::PairingCancel)).unwrap();
        assert_eq!(reply_to(&rx, 10, Duration::from_secs(1)).0, mgmt::MGMT_TIMEOUT);
        assert_eq!(reply_to(&rx, 11, Duration::from_secs(1)).0, mgmt::MGMT_OK);
    }

    /// A renewal waits for the node's next uplink, its key is not told meanwhile, and it is another
    /// one after the end.
    #[test]
    fn a_key_renewal_ends_with_the_nodes_next_uplink() {
        let (tx, rx) = running();
        let key = |req_id: u16| {
            let node = FIRST_NODE;
            tx.send(request(req_id, &MgmtOp::NodeRevealKey { addr: node }))
                .unwrap();
            let (result, data) = reply_to(&rx, req_id, Duration::from_secs(2));
            (result, postcard::from_bytes::<NodeKey>(&data).ok().map(|k| k.key))
        };
        let (_, old) = key(1);
        tx.send(request(2, &MgmtOp::NodeRenewKey { addr: 0xFFFF }))
            .unwrap();
        assert_eq!(reply_to(&rx, 2, Duration::from_secs(1)).0, mgmt::MGMT_NOT_FOUND);
        tx.send(request(3, &MgmtOp::NodeRenewKey { addr: FIRST_NODE }))
            .unwrap();
        assert_eq!(reply_to(&rx, 3, Duration::from_secs(1)).0, mgmt::MGMT_OK);
        assert_eq!(key(4).0, mgmt::MGMT_BUSY);
        let until = Instant::now() + Pace::DEMO.sleeping_period + Duration::from_secs(5);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left).expect("the renewal ends") {
                Input::SerialFrame(SerialMsg::Stat(RadioStat::KeyRenewed { node })) => {
                    assert_eq!(node, FIRST_NODE);
                    break;
                }
                _ => continue,
            }
        }
        let (result, new) = key(5);
        assert_eq!(result, mgmt::MGMT_OK);
        assert!(new.is_some() && new != old);
    }

    /// `help` answers what the prompt of every front end promises, whole, over as many packets as it
    /// takes; what it does not list is refused.
    #[test]
    fn the_shell_answers_like_a_real_one() {
        let climate = props::kind("climate");
        let (result, help) = shell(" help ", climate);
        assert_eq!(result, 0);
        assert!(help.ends_with("node status\r\nclimate print\r\n"), "{help}");
        assert_eq!(shell("system settings set led=on", climate).0, 0);
        assert_eq!(shell("system settings", climate).0, 1);
        assert_eq!(
            shell("climate print", climate),
            (0, "climate print: ok (simulated)".into())
        );
        assert_eq!(shell("climate print", props::kind("motion")).0, 1);
        assert_eq!(shell("", None).0, 1);

        let chunks = shell_chunks(7, 0, &help);
        let mut whole = String::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let Ok(NodeMsg::Shell(c)) = radio::decode_node_msg(chunk) else {
                panic!("not a shell chunk");
            };
            assert_eq!((c.cmd_id, c.result, usize::from(c.chunk)), (7, 0, i));
            assert_eq!(c.last, i + 1 == chunks.len());
            assert!(c.text.len() <= radio::RADIO_SHELL_CHUNK);
            whole.push_str(c.text);
        }
        assert_eq!(whole, help);
        assert_eq!(
            shell_chunks(1, 0, "").len(),
            1,
            "an answer of nothing ends the command, too"
        );
    }

    #[test]
    fn a_set_to_a_listening_node_comes_back_as_a_report() {
        let (tx, rx) = running();
        let control = FIRST_NODE + props::KINDS.iter().position(|k| k.name == "control").unwrap() as u32;
        let mut cmd = [0u8; radio::MAX_RADIO_PAYLOAD];
        let id = props::control::POWER_RELAY;
        let n = radio::encode_node_cmd(&NodeCmd::Set { id, value: 1 }, &mut cmd).unwrap();
        tx.send(request(
            3,
            &MgmtOp::QueuePush {
                node_addr: control,
                ttl: 60,
                data: &cmd[..n],
            },
        ))
        .unwrap();
        let (result, data) = reply_to(&rx, 3, Duration::from_secs(1));
        assert_eq!(result, mgmt::MGMT_OK);
        let item: QueueId = postcard::from_bytes(&data).unwrap();
        let (mut delivered, mut reported) = (false, false);
        let until = Instant::now() + Duration::from_secs(3);
        while !(delivered && reported) && Instant::now() < until {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
                    dest,
                    item: i,
                    outcome,
                    ..
                }))) if dest == control && i == item.item => {
                    assert_eq!(outcome, mgmt::TX_DELIVERED);
                    delivered = true;
                }
                Ok(Input::SerialFrame(SerialMsg::Uplink { src, data, .. })) if src == control => {
                    if let Ok(NodeMsg::Report(values)) = radio::decode_node_msg(&data)
                        && values.contains(&(id, 1))
                    {
                        reported = delivered;
                    }
                }
                _ => {}
            }
        }
        assert!(
            delivered && reported,
            "delivered {delivered}, reported {reported}"
        );
    }

    #[test]
    fn every_kind_starts_with_values_its_table_accepts() {
        for kind in props::KINDS {
            for (id, value) in initial_values(kind) {
                let prop = kind.prop(id).unwrap();
                assert!(prop.ty.accepts(value), "{}.{} = {value}", kind.name, prop.name);
            }
            for chunk in reports(&initial_values(kind)) {
                assert!(!chunk.is_empty(), "a full report fits the radio payload");
            }
        }
    }
}
