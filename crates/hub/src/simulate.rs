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
use tower_host::port::{OpenError, OpenErrorKind, Port};
use tower_mqtt::bridge::{Bridge, BridgeConfig, Device, StartError};
use tower_mqtt::engine::{Input, SerialMsg, Uplink};
use tower_mqtt::serial::Outbound;
use tower_mqtt::topics;
use tower_protocol::mgmt::{
    Band, DeviceInfo, DeviceRole, MgmtOp, MgmtResult, NodeEntry, NodeKey, Paired, QueueEntry, QueueId,
    TxOutcome,
};
use tower_protocol::msg::{GatewayEvent, ShellResponse, ShellResult};
use tower_protocol::props::{self, Access, Class, Kind, Type};
use tower_protocol::radio::{self, NodeCmd, NodeInfo, NodeMsg};
use tower_protocol::table::{NO_TABLE, Table};
use tower_protocol::{FrameDecoder, Msg, decode_msg};

use crate::console::Cable;
use crate::devices::{Described, DeviceError};
use crate::error::Error;
use crate::msg::{HubMsg, Reply};
use crate::past::{Chance, Past};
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

/// What the simulated dongle's `Describe` answers: the info of [`Bridge::start_on`].
pub fn device_info(scenario: &Scenario) -> DeviceInfoOwned {
    DeviceInfoOwned {
        role: role(scenario.nodes.len()),
        addr: GATEWAY_ADDR,
        band: Band::Eu868,
        channel: 0,
        firmware_name: "radio_gateway".into(),
        firmware_version: "sim".into(),
    }
}

fn role(nodes: usize) -> DeviceRole {
    DeviceRole::Gateway {
        capacity: CAPACITY as u8,
        nodes: nodes as u8,
    }
}

/// A gateway on a dongle simulated from `scenario`, which nothing drives from outside: the
/// scenario's own schedule and the requests over MQTT are all that happens to it. For
/// `tower gateway --simulate`; the service starts its own ([`Simulated`]), to drive it.
pub fn gateway(config: &BridgeConfig, scenario: &Scenario) -> Result<Bridge, StartError> {
    let (_, commands) = mpsc::channel();
    let dongle = Box::new(FakeDongle::new(scenario, commands, Arc::default()));
    Bridge::start_on(config, PORT.into(), dongle, device_info(scenario))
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

    fn past(&self) -> Option<Past> {
        (self.scenario.past_hours > 0).then(|| Past::of(&self.scenario))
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

    fn console(&self, port: &str) -> Result<Box<dyn Cable>, OpenError> {
        Err(OpenError {
            port: port.into(),
            kind: OpenErrorKind::Other,
            reason: DeviceError::Simulated.to_string(),
        })
    }

    fn start(&self, port: &str, config: BridgeConfig, hub: &Sender<HubMsg>) -> Result<Bridge, StartError> {
        let (sim, commands) = mpsc::channel();
        let _ = hub.send(HubMsg::SimReady(sim));
        let dongle = FakeDongle::new(&self.scenario, commands, self.unplugged.clone());
        let info = device_info(&self.scenario);
        Bridge::start_on(&config, port.to_string(), Box::new(dongle), info)
    }
}

/// One simulated node.
struct Node {
    addr: u32,
    name: String,
    class: Class,
    /// The kind the registry stores (the host writes it once it has seen the `NodeInfo`).
    stored_table: u32,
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
        self.class == Class::Sleeping
    }
}

/// One queued downlink.
struct Item {
    id: u16,
    node: u32,
    data: Vec<u8>,
    ttl_s: u16,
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

/// The simulated dongle. [`FakeDongle::new`] it, then hand it to `Bridge::start_on`.
pub struct FakeDongle {
    nodes: Vec<Node>,
    queue: Vec<Item>,
    next_item: u16,
    window: Option<Window>,
    session_id: u32,
    next_ambient: Instant,
    rng: Chance,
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
            rng: Chance(seed | 1),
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
        n.name = setup.name.clone();
        if let Some(rssi) = setup.rssi {
            n.rssi = rssi;
        }
        n.period = setup.period;
        n.offline = setup.offline;
        n.values = setup.values();
    }

    fn random(&mut self) -> u64 {
        self.rng.next()
    }

    fn add_node(&mut self, addr: u32, kind: Option<&'static Kind>, first: Instant) -> &mut Node {
        let mut key = [0u8; 16];
        for b in &mut key {
            *b = self.random() as u8;
        }
        let rssi = -55 - (self.random() % 30) as i8;
        let session_id = 1 + (self.random() % 1000) as u32;
        self.nodes.push(Node {
            addr,
            name: String::new(),
            class: kind.map_or(Class::Sleeping, |k| k.class),
            stored_table: NO_TABLE,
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
                    .filter(|p| !matches!(p.access, Access::LocalSetting { .. }))
                    .ok_or_else(|| format!("no property {prop} of a {} node", kind.name))?;
                let value = parse_value(prop, &value)?;
                let msgs = if prop.access == Access::Event {
                    vec![self.event(i, prop.id, value)]
                } else {
                    set_value(&mut self.nodes[i].values, prop.id, value);
                    reports(Some(kind), &[(prop.id, value)])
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
        let answer: Answer = match op {
            MgmtOp::Describe => Ok(vec![record(&DeviceInfo {
                role: role(self.nodes.len()),
                addr: GATEWAY_ADDR,
                band: Band::Eu868,
                channel: 0,
                firmware_name: "radio_gateway",
                firmware_version: "sim",
            })]),
            MgmtOp::NodeList => Ok(self
                .nodes
                .iter()
                .map(|n| {
                    let queued = self.queue.iter().filter(|i| i.node == n.addr).count();
                    record(&NodeEntry {
                        addr: n.addr,
                        name: &n.name,
                        class: n.class,
                        table: n.stored_table,
                        seen_s_ago: n.heard.map(|t| now.duration_since(t).as_secs() as u32),
                        rssi: n.heard.map(|_| n.rssi),
                        uplinks: n.uplinks,
                        queued: queued.min(255) as u8,
                        renewing: n.renewing,
                    })
                })
                .collect()),
            MgmtOp::NodeAdd {
                addr,
                key,
                name,
                class,
                ..
            } => {
                // One that is registered gets the new record, as on the real dongle. Any other runs
                // nothing here (cable pairing, a moved key): it stays in the registry, silent.
                let known = self.nodes.iter().position(|n| n.addr == addr);
                if known.is_none() && self.nodes.len() >= CAPACITY {
                    Err(MgmtResult::Full)
                } else {
                    let n = match known {
                        Some(i) => &mut self.nodes[i],
                        None => self.add_node(addr, None, now),
                    };
                    n.key = key;
                    n.name = name.to_string();
                    n.class = class;
                    (n.stored_table, n.renewing) = (NO_TABLE, false);
                    Ok(Vec::new())
                }
            }
            MgmtOp::NodeRemove { addr } => match self.nodes.iter().position(|n| n.addr == addr) {
                Some(i) => {
                    self.nodes.remove(i);
                    self.queue.retain(|item| item.node != addr);
                    Ok(Vec::new())
                }
                None => Err(MgmtResult::NotFound),
            },
            MgmtOp::NodeUpdate {
                addr,
                name,
                class,
                table,
            } => match self.node_mut(addr) {
                Some(n) => {
                    if let Some(name) = name {
                        n.name = name.to_string();
                    }
                    if let Some(class) = class {
                        n.class = class;
                    }
                    if let Some(table) = table {
                        n.stored_table = table;
                    }
                    Ok(Vec::new())
                }
                None => Err(MgmtResult::NotFound),
            },
            MgmtOp::NodeKeyReveal { addr } => match self.nodes.iter().find(|n| n.addr == addr) {
                Some(n) if n.renewing => Err(MgmtResult::Busy),
                Some(n) => Ok(vec![record(&NodeKey {
                    addr,
                    key: n.key,
                    tx_floor: 1,
                    rx_floor: n.counter,
                })]),
                None => Err(MgmtResult::NotFound),
            },
            MgmtOp::NodeKeyRenew { addr } => match self.node_mut(addr) {
                Some(n) => {
                    n.renewing = true;
                    Ok(Vec::new())
                }
                None => Err(MgmtResult::NotFound),
            },
            MgmtOp::PairingOpen { window_s } => {
                if self.window.is_some() {
                    Err(MgmtResult::Busy)
                } else {
                    let until = now + Duration::from_secs(window_s.into());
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
                    self::answer(out, w.req_id, Err(MgmtResult::Timeout));
                }
                Ok(Vec::new())
            }
            MgmtOp::QueuePush {
                node_addr,
                ttl_s,
                data,
            } => {
                match self
                    .nodes
                    .iter()
                    .find(|n| n.addr == node_addr)
                    .map(Node::sleeping)
                {
                    None => Err(MgmtResult::NotFound),
                    Some(_)
                        if self.queue.len() >= QUEUE_CAP
                            || self.queue.iter().filter(|i| i.node == node_addr).count() >= PER_NODE_CAP =>
                    {
                        Err(MgmtResult::Full)
                    }
                    Some(sleeping) => {
                        let id = self.next_item;
                        self.next_item = self.next_item.checked_add(1).unwrap_or(1);
                        self.queue.push(Item {
                            id,
                            node: node_addr,
                            data: data.to_vec(),
                            ttl_s,
                            queued: now,
                            due: (!sleeping).then_some(now + self.pace.listening_delivery),
                        });
                        Ok(vec![record(&QueueId { item: id })])
                    }
                }
            }
            MgmtOp::QueueList { node_addr } => Ok(self
                .queue
                .iter()
                .filter(|i| node_addr.is_none_or(|addr| i.node == addr))
                .map(|item| {
                    record(&QueueEntry {
                        node_addr: item.node,
                        item: item.id,
                        age_s: now.duration_since(item.queued).as_secs().min(u16::MAX.into()) as u16,
                        ttl_s: item.ttl_s,
                        data: &item.data,
                    })
                })
                .collect()),
            MgmtOp::QueueDrop { node_addr, item } => {
                let before = self.queue.len();
                self.queue
                    .retain(|i| !(i.node == node_addr && item.is_none_or(|id| id == i.id)));
                if item.is_some() && self.queue.len() == before {
                    Err(MgmtResult::NotFound)
                } else {
                    Ok(Vec::new())
                }
            }
            MgmtOp::RssiConfig { .. } => Ok(Vec::new()),
            // Node operations: a gateway does not serve them.
            MgmtOp::Provision(_) | MgmtOp::JoinOpen { .. } => Err(MgmtResult::Unsupported),
        };
        self::answer(out, req_id, answer);
    }

    /// The reset line: the dongle reboots (a new session, its RAM queue gone).
    fn reboot(&mut self, out: &mut Vec<SerialMsg>) {
        self.session_id += 1;
        self.queue.clear();
        // The list of the key renewals is in RAM, too.
        for n in &mut self.nodes {
            n.renewing = false;
        }
        // A reboot ends the window without an answer, as on the real dongle.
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
                    answer(out, req_id, Err(MgmtResult::Full));
                } else {
                    let addr = free_addr(&self.addrs());
                    self.add_node(addr, kind_named("button"), now + Duration::from_secs(2));
                    answer(out, req_id, Ok(vec![record(&Paired { addr })]));
                }
            } else if w.until <= now {
                let req_id = w.req_id;
                self.window = None;
                answer(out, req_id, Err(MgmtResult::Timeout));
            }
        }
        // Expired downlinks.
        let expired: Vec<(u32, u16)> = self
            .queue
            .iter()
            .filter(|i| i.ttl_s != 0 && now.duration_since(i.queued) >= Duration::from_secs(i.ttl_s.into()))
            .map(|i| (i.node, i.id))
            .collect();
        for (node, id) in expired {
            self.queue.retain(|i| i.id != id);
            out.push(tx(node, id, TxOutcome::Expired, None));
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
            let rssi = -110 + (self.random() % 8) as i8;
            out.push(SerialMsg::Gateway(GatewayEvent::ChannelRssi { channel: 0, rssi }));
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
            msgs.extend(reports(self.nodes[i].kind, &self.nodes[i].values));
        } else {
            let drifted = self.drift(i);
            msgs.extend(reports(self.nodes[i].kind, &drifted));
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
        out.push(SerialMsg::Uplink(Uplink {
            node_addr: n.addr,
            counter: n.counter,
            rssi: n.rssi.saturating_add(jitter),
            lqi: 30,
            data,
        }));
        // The dongle asks a node for a new key when it hears it (docs/firmware/radio.md).
        if std::mem::take(&mut n.renewing) {
            let node_addr = n.addr;
            let key = std::array::from_fn(|_| self.random() as u8);
            self.nodes[i].key = key;
            out.push(SerialMsg::Gateway(GatewayEvent::KeyRenewed { node_addr }));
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
            out.push(tx(item.node, item.id, TxOutcome::NotDelivered, None));
            return;
        }
        out.push(tx(
            item.node,
            item.id,
            TxOutcome::Delivered,
            Some(self.nodes[i].rssi),
        ));
        let Ok(cmd) = radio::decode_node_cmd(&item.data) else {
            return;
        };
        let answer: Vec<Vec<u8>> = match cmd {
            NodeCmd::Set {
                table_mark,
                id,
                value,
            } => {
                let kind = self.nodes[i].kind;
                let valid = table_mark == mark_of(kind)
                    && kind.and_then(|k| k.prop(id)).is_some_and(|p| p.ty.accepts(value));
                if !valid {
                    return;
                }
                set_value(&mut self.nodes[i].values, id, value);
                reports(kind, &[(id, value)])
            }
            NodeCmd::Shell { cmd_id, line, .. } => {
                let (result, text) = shell(line, self.nodes[i].kind);
                shell_chunks(cmd_id, result, &text)
            }
            NodeCmd::Time { .. } => Vec::new(),
            NodeCmd::Table { from } => match self.nodes[i].kind {
                Some(kind) => table_from(kind, from),
                None => Vec::new(),
            },
            NodeCmd::Describe => match self.nodes[i].kind {
                Some(kind) => {
                    let mut msgs = vec![info(kind, &self.nodes[i])];
                    msgs.extend(reports(Some(kind), &self.nodes[i].values));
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
            // A meter goes on by a few pulses.
            if prop.name.starts_with("count-") {
                let new = value + (self.random() % 4) as i32;
                self.nodes[i].values[slot].1 = new;
                moved.push((id, new));
                continue;
            }
            if prop.access != Access::State {
                continue;
            }
            // One step of a random walk, in the property's own resolution: a tenth of a degree, a
            // percent of humidity, a few lux.
            let step = match prop.name {
                n if n.starts_with("temperature/") => 10_i32.pow(u32::from(decimals.saturating_sub(1))),
                "co2" | "tvoc" => 5,
                "vibration" => 1,
                "moisture-raw" => 20,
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
        let (prop, value) = usual_event(self.nodes[i].kind?)?;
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
            table_mark: mark_of(self.nodes[i].kind),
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
                        if let Ok((_, Msg::MgmtRequest(req))) = decode_msg(inner) {
                            self.on_request(req.req_id, req.op, &mut out);
                        }
                    }
                }
                Ok(Outbound::Reset) => self.reboot(&mut out),
                // It has no console: dropped, the tap hangs up.
                Ok(Outbound::Tap(_)) => {}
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
system status
system stack status
system eeprom status
system crash status
system settings print
system settings set <name>=<value>
system settings get <name>
system reboot
export
help
node status
";

/// A simulated node's shell: `help` is the real one's, any other command it lists is just
/// acknowledged, and what no node knows is refused as a real one refuses it.
fn shell(line: &str, kind: Option<&Kind>) -> (ShellResult, String) {
    let own = match kind.map(|k| k.name) {
        Some("climate") => "climate status\n",
        Some("sensor") => "sensor status\n",
        Some("thermostat") => "thermostat program\nthermostat point\nlcd status\nlcd dump\n",
        _ => "",
    };
    let known = format!("{HELP}{own}");
    let mut words = line.split_whitespace();
    if words.next() == Some("help") && words.next().is_none() {
        return (ShellResult::Ok, known);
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
        (ShellResult::Ok, format!("{line}: ok (simulated)\n"))
    } else {
        (
            ShellResult::NotFound,
            "no such command (help lists them)\n".into(),
        )
    }
}

/// An answer as the radio carries it: cut where a packet is full, as the firmware does.
fn shell_chunks(cmd_id: u16, result: ShellResult, text: &str) -> Vec<Vec<u8>> {
    let mut rest = text;
    let mut chunks = Vec::new();
    loop {
        let mut end = rest.len().min(radio::RADIO_SHELL_CHUNK);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (part, after) = rest.split_at(end);
        rest = after;
        chunks.push(envelope(&NodeMsg::Shell(ShellResponse {
            cmd_id,
            chunk: chunks.len() as u16,
            end: rest.is_empty().then_some(result),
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

/// What a management request ends with: its records, or why it was refused.
type Answer = Result<Vec<Vec<u8>>, MgmtResult>;

/// Answer a management request as the dongle does: a frame per record, the last one with the result.
fn answer(out: &mut Vec<SerialMsg>, req_id: u16, answer: Answer) {
    let (result, mut records) = match answer {
        Ok(records) => (MgmtResult::Ok, records),
        Err(refused) => (refused, Vec::new()),
    };
    if records.is_empty() {
        records.push(Vec::new());
    }
    let last = records.len() - 1;
    for (i, data) in records.into_iter().enumerate() {
        out.push(SerialMsg::Mgmt {
            req_id,
            chunk: i as u16,
            end: (i == last).then_some(result),
            data,
        });
    }
}

/// The gateway's report of one TX attempt.
fn tx(node_addr: u32, item: u16, outcome: TxOutcome, ack_rssi: Option<i8>) -> SerialMsg {
    SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr,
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

/// The standard app of this name.
pub(crate) fn kind_named(name: &str) -> Option<&'static Kind> {
    props::KINDS.iter().find(|k| k.name == name)
}

fn table_of(kind: &Kind) -> Option<&'static Table> {
    Table::standard_named(kind.name)
}

/// The property table a node describes itself with, from byte `from` on, in pieces.
fn table_from(kind: &Kind, from: u16) -> Vec<Vec<u8>> {
    let bytes = table_of(kind).map_or(&[][..], |t| t.bytes);
    let rest = bytes.get(from.into()..).unwrap_or_default();
    let pieces = rest.chunks(radio::RADIO_TABLE_CHUNK).enumerate();
    pieces
        .map(|(i, data)| {
            let at = usize::from(from) + i * radio::RADIO_TABLE_CHUNK;
            envelope(&NodeMsg::Table {
                from: at as u16,
                last: at + data.len() == bytes.len(),
                data,
            })
        })
        .collect()
}

/// A node's `NodeInfo`.
fn info(kind: &Kind, node: &Node) -> Vec<u8> {
    let firmware = format!("radio_{}", kind.name);
    envelope(&NodeMsg::Info(NodeInfo {
        firmware_name: &firmware,
        firmware_version: "sim",
        session_id: node.session_id,
        table: table_of(kind).map_or(NO_TABLE, |t| t.fingerprint),
        class: kind.class,
        wants_time: kind.time,
    }))
}

/// What every value of a node carries of its table.
fn mark_of(kind: Option<&Kind>) -> u16 {
    kind.and_then(table_of).map_or(0, Table::mark)
}

/// `values` as reports of at most `MAX_REPORT` entries each.
fn reports(kind: Option<&Kind>, values: &[(u8, i32)]) -> Vec<Vec<u8>> {
    values
        .chunks(radio::MAX_REPORT)
        .map(|chunk| {
            let mut v = heapless::Vec::new();
            for &entry in chunk {
                let _ = v.push(entry);
            }
            envelope(&NodeMsg::Report {
                table_mark: mark_of(kind),
                values: v,
            })
        })
        .collect()
}

/// What happens to a node of this kind now and then: a click, a motion.
pub(crate) fn usual_event(kind: &Kind) -> Option<(u8, i32)> {
    match kind.name {
        "button" => Some((props::common::BUTTON, 2)), // click
        "motion" => Some((props::motion::MOTION, 1)),
        _ => None,
    }
}

pub(crate) fn set_value(values: &mut Vec<(u8, i32)>, id: u8, value: i32) {
    match values.iter_mut().find(|(i, _)| *i == id) {
        Some(slot) => slot.1 = value,
        None => values.push((id, value)),
    }
}

/// What a Sensor Module has only if the scenario says so: its terminals have one thing on them each. By itself
/// it has a Soil Sensor and a thermometer.
const ON_A_TERMINAL: [&str; 8] = [
    "count-a",
    "count-b",
    "contact-a",
    "contact-b",
    "flood-a",
    "flood-b",
    "temperature/probe-2",
    "temperature/probe-3",
];

/// A kind's starting values: every state, control and setting, plausible for a room.
pub(crate) fn initial_values(kind: &'static Kind) -> Vec<(u8, i32)> {
    kind.all()
        .filter(|p| !matches!(p.access, Access::Event | Access::LocalSetting { .. }))
        .filter(|p| !ON_A_TERMINAL.contains(&p.name))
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
    if let Some(default) = p.access.default() {
        return default;
    }
    match p.name {
        n if n.starts_with("temperature/") => scaled(21.5),
        "humidity" => scaled(45.0),
        "illuminance" => scaled(320.0),
        "pressure" => scaled(985.0),
        "co2" => scaled(620.0),
        "tvoc" => scaled(140.0),
        "moisture" => scaled(38.0),
        "moisture-raw" => scaled(8970.0),
        "vibration" => scaled(0.03),
        "setpoint" => scaled(21.0),
        _ => match p.ty {
            Type::Number { min, max, .. } => 0.clamp(min, max),
            _ => 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_host::mgmt::{MgmtAnswer, MgmtReply};

    /// A request frame as the engine sends it.
    fn request(req_id: u16, op: &MgmtOp<'_>) -> Outbound {
        Outbound::Frame(tower_host::mgmt::encode_mgmt(0, req_id, op).unwrap())
    }

    /// The answer to request `req_id`: its result and its records.
    fn reply_to(rx: &mpsc::Receiver<Input>, req_id: u16, within: Duration) -> MgmtReply {
        let mut answer = MgmtAnswer::default();
        let until = Instant::now() + within;
        while let Ok(input) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if let Input::SerialFrame(SerialMsg::Mgmt {
                req_id: r,
                chunk,
                end,
                data,
            }) = input
                && r == req_id
                && let Some(reply) = answer.push(chunk, end, &data)
            {
                return reply;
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
        let listed = reply_to(&rx, 1, Duration::from_secs(2));
        assert_eq!(listed.result, MgmtResult::Ok);
        let nodes: Vec<NodeEntry> = listed.records().unwrap();
        assert_eq!(nodes.len(), props::KINDS.len());
        // Every node sends its NodeInfo first.
        let mut introduced = std::collections::BTreeSet::new();
        let until = Instant::now() + Duration::from_secs(6);
        while introduced.len() < props::KINDS.len() && Instant::now() < until {
            if let Ok(Input::SerialFrame(SerialMsg::Uplink(Uplink { node_addr, data, .. }))) =
                rx.recv_timeout(Duration::from_millis(500))
                && let Ok(NodeMsg::Info(info)) = radio::decode_node_msg(&data)
            {
                let kind = info
                    .firmware_name
                    .strip_prefix("radio_")
                    .and_then(Table::standard_named);
                assert_eq!(kind.unwrap().fingerprint, info.table);
                introduced.insert(node_addr);
            }
        }
        assert_eq!(introduced.len(), props::KINDS.len());
    }

    #[test]
    fn a_pairing_window_joins_a_node_and_a_cancel_ends_one() {
        let (tx, rx) = running();
        tx.send(request(7, &MgmtOp::PairingOpen { window_s: 30 }))
            .unwrap();
        tx.send(request(8, &MgmtOp::PairingOpen { window_s: 30 }))
            .unwrap();
        assert_eq!(reply_to(&rx, 8, Duration::from_secs(1)).result, MgmtResult::Busy);
        let joined = reply_to(&rx, 7, Pace::DEMO.join_after + Duration::from_secs(2));
        assert_eq!(joined.result, MgmtResult::Ok);
        let paired: Paired = joined.record().unwrap();
        tx.send(request(9, &MgmtOp::NodeList)).unwrap();
        let listed = reply_to(&rx, 9, Duration::from_secs(1));
        let nodes: Vec<NodeEntry> = listed.records().unwrap();
        assert!(nodes.iter().any(|n| n.addr == paired.addr));
        tx.send(request(10, &MgmtOp::PairingOpen { window_s: 30 }))
            .unwrap();
        tx.send(request(11, &MgmtOp::PairingCancel)).unwrap();
        assert_eq!(
            reply_to(&rx, 10, Duration::from_secs(1)).result,
            MgmtResult::Timeout
        );
        assert_eq!(reply_to(&rx, 11, Duration::from_secs(1)).result, MgmtResult::Ok);
    }

    /// A renewal waits for the node's next uplink, its key is not told meanwhile, and it is another
    /// one after the end.
    #[test]
    fn a_key_renewal_ends_with_the_nodes_next_uplink() {
        let (tx, rx) = running();
        let key = |req_id: u16| {
            let node = FIRST_NODE;
            tx.send(request(req_id, &MgmtOp::NodeKeyReveal { addr: node }))
                .unwrap();
            let told = reply_to(&rx, req_id, Duration::from_secs(2));
            (told.result, told.record::<NodeKey>().ok().map(|k| k.key))
        };
        let (_, old) = key(1);
        tx.send(request(2, &MgmtOp::NodeKeyRenew { addr: 0xFFFF }))
            .unwrap();
        assert_eq!(
            reply_to(&rx, 2, Duration::from_secs(1)).result,
            MgmtResult::NotFound
        );
        tx.send(request(3, &MgmtOp::NodeKeyRenew { addr: FIRST_NODE }))
            .unwrap();
        assert_eq!(reply_to(&rx, 3, Duration::from_secs(1)).result, MgmtResult::Ok);
        assert_eq!(key(4).0, MgmtResult::Busy);
        let until = Instant::now() + Pace::DEMO.sleeping_period + Duration::from_secs(5);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left).expect("the renewal ends") {
                Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::KeyRenewed { node_addr })) => {
                    assert_eq!(node_addr, FIRST_NODE);
                    break;
                }
                _ => continue,
            }
        }
        let (result, new) = key(5);
        assert_eq!(result, MgmtResult::Ok);
        assert!(new.is_some() && new != old);
    }

    /// A node that is registered already is registered anew: cable pairing gives it another key.
    #[test]
    fn a_known_node_is_added_again() {
        let (tx, rx) = running();
        let add = MgmtOp::NodeAdd {
            addr: FIRST_NODE,
            key: [7; 16],
            name: "again",
            class: Class::Listening,
            tx_floor: 0,
            rx_floor: 0,
        };
        tx.send(request(1, &add)).unwrap();
        assert_eq!(reply_to(&rx, 1, Duration::from_secs(1)).result, MgmtResult::Ok);
        tx.send(request(2, &MgmtOp::NodeKeyReveal { addr: FIRST_NODE }))
            .unwrap();
        let told = reply_to(&rx, 2, Duration::from_secs(1));
        assert_eq!(told.record::<NodeKey>().unwrap().key, [7; 16]);
    }

    /// `help` answers what the prompt of every front end promises, whole, over as many packets as it
    /// takes; what it does not list is refused.
    #[test]
    fn the_shell_answers_like_a_real_one() {
        let climate = kind_named("climate");
        let (result, help) = shell(" help ", climate);
        assert_eq!(result, ShellResult::Ok);
        assert!(help.ends_with("node status\nclimate status\n"), "{help}");
        assert_eq!(shell("system settings set led=on", climate).0, ShellResult::Ok);
        assert_eq!(shell("system settings", climate).0, ShellResult::NotFound);
        assert_eq!(
            shell("climate status", climate),
            (ShellResult::Ok, "climate status: ok (simulated)\n".into())
        );
        assert_eq!(
            shell("climate status", kind_named("motion")).0,
            ShellResult::NotFound
        );
        assert_eq!(shell("", None).0, ShellResult::NotFound);

        let chunks = shell_chunks(7, ShellResult::Ok, &help);
        let mut whole = String::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let Ok(NodeMsg::Shell(c)) = radio::decode_node_msg(chunk) else {
                panic!("not a shell chunk");
            };
            assert_eq!((c.cmd_id, usize::from(c.chunk)), (7, i));
            assert_eq!(c.end, (i + 1 == chunks.len()).then_some(ShellResult::Ok));
            assert!(c.text.len() <= radio::RADIO_SHELL_CHUNK);
            whole.push_str(c.text);
        }
        assert_eq!(whole, help);
        assert_eq!(
            shell_chunks(1, ShellResult::Ok, "").len(),
            1,
            "an answer of nothing ends the command, too"
        );
    }

    #[test]
    fn a_set_to_a_listening_node_comes_back_as_a_report() {
        let (tx, rx) = running();
        let actuator = FIRST_NODE + props::KINDS.iter().position(|k| k.name == "actuator").unwrap() as u32;
        let mut cmd = [0u8; radio::MAX_RADIO_PAYLOAD];
        let id = props::actuator::POWER_RELAY;
        let set = NodeCmd::Set {
            table_mark: Table::standard_named("actuator").unwrap().mark(),
            id,
            value: 1,
        };
        let n = radio::encode_node_cmd(&set, &mut cmd).unwrap();
        tx.send(request(
            3,
            &MgmtOp::QueuePush {
                node_addr: actuator,
                ttl_s: 60,
                data: &cmd[..n],
            },
        ))
        .unwrap();
        let pushed = reply_to(&rx, 3, Duration::from_secs(1));
        assert_eq!(pushed.result, MgmtResult::Ok);
        let item: QueueId = pushed.record().unwrap();
        let (mut delivered, mut reported) = (false, false);
        let until = Instant::now() + Duration::from_secs(3);
        while !(delivered && reported) && Instant::now() < until {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
                    node_addr,
                    item: i,
                    outcome,
                    ..
                }))) if node_addr == actuator && i == item.item => {
                    assert_eq!(outcome, TxOutcome::Delivered);
                    delivered = true;
                }
                Ok(Input::SerialFrame(SerialMsg::Uplink(Uplink { node_addr, data, .. })))
                    if node_addr == actuator =>
                {
                    if let Ok(NodeMsg::Report { values, .. }) = radio::decode_node_msg(&data)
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
            for chunk in reports(Some(kind), &initial_values(kind)) {
                assert!(!chunk.is_empty(), "a full report fits the radio payload");
            }
        }
    }
}
