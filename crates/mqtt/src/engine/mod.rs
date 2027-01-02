//! The gateway engine, a **pure, synchronous state machine**: `handle(Input) ->
//! Vec<Output>`. No I/O, no threads and no clock: time is the injected 1 Hz `Tick`, and the wall clock
//! is what it was last told ([`Engine::set_time`]). The
//! surrounding threads (serial reader/writer, rumqttc connection loop, frontend) feed
//! `Input`s in and execute `Output`s. That seam is what makes the whole
//! serial↔MQTT bridge unit-testable without hardware or a broker: the same trick as
//! `session::Transport`, one level up.
//!
//! Responsibilities, a module each: what goes in and out (`io`), the requests to the dongle and their
//! answers (`mgmt`), the mirror of its registry in retained MQTT topics (`nodes`), the nodes'
//! property values and sets (`props`; the gateway firmware forwards payloads verbatim;
//! *this* is where `tower_protocol::radio` is decoded), the property tables that nodes describe
//! themselves with (`describing`), what Home Assistant is told of them (`home_assistant`), the
//! commands on their way to them (`queue`), the remote-shell dialogs (`shell`: MQTT uuid ↔ radio
//! `cmd_id` ↔ queue item), pairing over the air (`pairing`) and the `gateway/cmd` requests (`rpc`).
//! Here: the whole of it, radio diagnostics, and a `gateway/status` that stays truthful across
//! serial/MQTT link changes and gateway reboots (session_id).

use std::collections::{BTreeSet, VecDeque};

use tower_host::mgmt::DeviceInfoOwned;
use tower_protocol::mgmt::{DeviceRole, MgmtOp, TxOutcome};
use tower_protocol::msg::GatewayEvent;

use crate::api::{Error, ErrorCode};
use crate::payload::{self, GatewayState, RpcRequest};
use crate::topics;

mod describing;
mod home_assistant;
mod io;
mod mgmt;
mod nodes;
mod pairing;
mod props;
mod queue;
mod rpc;
mod shell;
#[cfg(test)]
mod tests;

pub use io::*;

use home_assistant::{Telling, announcement};
use mgmt::{OpKind, PendingMgmt};
use nodes::NodeMirror;
use pairing::Window;
use rpc::RpcRef;

/// Ticks between retained `gateway/stats` refreshes.
const STATS_EVERY_TICKS: u64 = 10;
/// Largest command payload (`gateway/cmd`, `nodes/+/shell/req`) the engine will parse;
/// real requests are a few hundred bytes.
const MAX_COMMAND_PAYLOAD: usize = 4096;
/// How many recent MQTT request ids are remembered to drop QoS-1 redeliveries.
const RECENT_IDS: usize = 64;

pub struct Engine {
    prefix: String,
    port_name: String,
    /// The dongle, as it last described itself.
    gateway: DeviceInfoOwned,
    hello_session: Option<u32>,
    serial_up: bool,
    /// The serial link broke, and no listing of the gateway's queue came since: it is asked for
    /// until one does (what the queue still holds from before is dropped by it).
    queue_in_doubt: bool,
    mqtt_up: bool,
    seq: u16,
    next_req: u16,
    next_cmd: u16,
    /// The order number of the next command for a node ([`queue::Cmd::seq`]).
    next_order: u64,
    /// Per-process random dedup epoch stamped on every downlink shell command.
    shell_epoch: u32,
    pending_mgmt: Vec<PendingMgmt>,
    nodes: Vec<NodeMirror>,
    /// A node came or went: the front ends are told when the input is done with
    /// ([`Engine::tell_changes`]).
    registry_changed: bool,
    /// The tables published on this connection to the broker.
    published_tables: BTreeSet<u32>,
    /// Home Assistant is told what the nodes have (`home_assistant`).
    home_assistant: Telling,
    /// The first `NodeList` has been merged; before that an unknown uplink sender may
    /// simply not be mirrored *yet* (held, not dropped).
    registry_synced: bool,
    /// `NodeList` answers in a row that arrived with a lost chunk (not merged).
    list_gaps: u8,
    /// Uplinks parked until the startup registry sync says whether their sender is ours.
    held: Vec<Uplink>,
    /// Uplinks dropped per unregistered sender (bounded table).
    unregistered: Vec<(u32, u64)>,
    /// Recently seen MQTT request ids (QoS-1 redelivery dedup), oldest first.
    recent_ids: VecDeque<String>,
    /// The pairing window that `gateway/pairing` shows.
    pairing: Option<Window>,
    /// The `req_id` of a `PairingOpen` this side gave up on (timed out): its answer may still
    /// come, and a late `Paired` is a node the gateway did register.
    late_pairing: Option<u16>,
    tick: u64,
    now: Now,
    uplinks: u64,
    /// The channel and the RSSI of the last ambient sample.
    last_ambient: Option<(u8, i8)>,
}

fn json<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

/// A line for the front end's log.
fn log(out: &mut Vec<Output>, line: impl Into<String>) {
    out.push(Output::Event(Event::Log(line.into())));
}

impl Engine {
    /// The engine over the dongle on `port_name`, as it described itself; `now` is the wall clock
    /// ([`set_time`](Self::set_time)).
    pub fn new(prefix: String, port_name: String, gateway: DeviceInfoOwned, now: Now) -> Self {
        Self {
            prefix,
            port_name,
            gateway,
            hello_session: None,
            serial_up: true,
            queue_in_doubt: false,
            mqtt_up: false,
            seq: 0,
            next_req: 1,
            next_order: 0,
            next_cmd: 1,
            shell_epoch: 0,
            pending_mgmt: Vec::new(),
            nodes: Vec::new(),
            registry_changed: false,
            published_tables: BTreeSet::new(),
            home_assistant: Telling::No,
            registry_synced: false,
            list_gaps: 0,
            held: Vec::new(),
            unregistered: Vec::new(),
            recent_ids: VecDeque::new(),
            pairing: None,
            late_pairing: None,
            tick: 0,
            now,
            uplinks: 0,
            last_ambient: None,
        }
    }

    /// The wall clock, told before every input: what is published with a `ts`, how long a node has been
    /// silent, and the time a node asks for are of it.
    pub fn set_time(&mut self, now: Now) {
        self.now = now;
    }

    /// Seed a fresh random per-process **shell dedup epoch** and **starting `cmd_id`**.
    ///
    /// The node de-duplicates the gateway's at-least-once re-deliveries on the
    /// `(epoch, cmd_id)` pair, and its memory survives a host restart (the node
    /// keeps running). Reusing a low `cmd_id` from a fresh host would otherwise be
    /// mistaken for a re-delivery the node already ran: the "checkmark, no output"
    /// bug. A 32-bit random epoch per `tower gateway` process makes that collision
    /// ~2⁻³² (a fresh host would have to draw the previous process's exact epoch AND
    /// reuse its `cmd_id`).
    ///
    /// The node's *reply* carries only the `cmd_id`, though, and the gateway's queue
    /// (TTL up to an hour) survives a host restart: a late reply to the previous
    /// process's command #1 would be credited to this process's command #1. A random
    /// starting `cmd_id` makes that ~1/65535 per pending command; the startup
    /// [`OpKind::QueueSync`] purge removes the leftovers outright.
    ///
    /// The management requests to the gateway have the same trouble: a pairing window that the previous
    /// process opened ends when this one cancels it, and its late answer carries that process's `req_id`.
    /// So they start at a random one, too.
    ///
    /// Production only; tests keep the deterministic epoch 0 and the first ids 1.
    pub fn randomize_ids(&mut self) {
        let mut b = [0u8; 8];
        if getrandom::fill(&mut b).is_ok() {
            let [e0, e1, e2, e3, c0, c1, r0, r1] = b;
            self.shell_epoch = u32::from_le_bytes([e0, e1, e2, e3]);
            self.next_cmd = u16::from_le_bytes([c0, c1]).max(1);
            self.next_req = u16::from_le_bytes([r0, r1]).max(1);
        }
    }

    /// The initial output batch: subscriptions + a registry/queue sync. The queue sync
    /// purges items a previous host process left queued on the gateway; their replies
    /// could only be mis-credited (see [`Engine::randomize_ids`]).
    pub fn start(&mut self) -> Vec<Output> {
        let mut out = vec![
            Output::Subscribe(topics::gateway_cmd(&self.prefix)),
            Output::Subscribe(topics::shell_req_filter(&self.prefix)),
            Output::Subscribe(topics::set_filter(&self.prefix)),
        ];
        self.list_nodes(&mut out);
        self.sync_queue(&mut out);
        self.close_unknown_window(&mut out);
        log(
            &mut out,
            format!(
                "gateway {} on {} ({} node slots)",
                topics::node_hex(self.gateway.addr),
                self.port_name,
                match self.gateway.role {
                    DeviceRole::Gateway { capacity, .. } => capacity,
                    DeviceRole::Node { .. } => 0, // never started on one (`bridge::verify`)
                }
            ),
        );
        out
    }

    pub fn handle(&mut self, input: Input) -> Vec<Output> {
        let mut out = Vec::new();
        match input {
            Input::SerialMoved { port } => {
                log(
                    &mut out,
                    format!("the dongle came back on {port} (it was on {})", self.port_name),
                );
                self.port_name = port.clone();
                out.push(Output::Event(Event::SerialPort(port)));
            }
            Input::SerialUp => {
                self.serial_up = true;
                self.publish_status(&mut out);
                out.push(Output::Event(Event::Link {
                    serial_up: true,
                    mqtt_up: self.mqtt_up,
                }));
                // Resync: the dongle may have rebooted while we were away (its Hello
                // settles that), and requests issued while the link was down were never
                // delivered: reconcile the pending mirror with what is really queued, and the
                // registry mirror with the device's (it took a rename or an auto-name when it
                // was queued, which the drop may have failed unsent).
                self.issue(&mut out, OpKind::Describe, MgmtOp::Describe, None);
                self.sync_queue(&mut out);
                self.list_nodes(&mut out);
                self.close_unknown_window(&mut out);
            }
            Input::SerialDown { error } => {
                self.serial_up = false;
                self.queue_in_doubt = true;
                self.publish_status(&mut out);
                out.push(Output::Event(Event::Link {
                    serial_up: false,
                    mqtt_up: self.mqtt_up,
                }));
                log(&mut out, format!("serial lost: {error}"));
                // A dongle plugged out and in is a new one, and its `Hello` came before the port was
                // open again: nothing tells it from one that ran on. (The shell lines wait for the
                // listing: a command must not run twice.)
                self.requeue(&mut out, &ErrorCode::GatewayOffline.into());
                self.fail_unsent_mgmt(&mut out);
                self.lose_window(&mut out);
            }
            Input::SerialFrame(msg) => self.on_serial(msg, &mut out),
            Input::MqttUp => {
                self.mqtt_up = true;
                self.published_tables.clear();
                out.push(Output::Subscribe(topics::gateway_cmd(&self.prefix)));
                out.push(Output::Subscribe(topics::shell_req_filter(&self.prefix)));
                out.push(Output::Subscribe(topics::set_filter(&self.prefix)));
                self.listen_to_home_assistant(&mut out);
                // Retained world re-publish: reconnect-resync is free by design.
                self.publish_status(&mut out);
                self.publish_stats(&mut out);
                self.publish_pairing(&mut out, None);
                for node in &mut self.nodes {
                    node.tell_again();
                    // A broker that restarted may have lost them, and a value published while the
                    // link was going down may never have arrived.
                    for (topic, payload) in &node.props.retained {
                        out.push(Output::Publish {
                            topic: topic.clone(),
                            payload: payload.clone(),
                            retain: true,
                        });
                    }
                    out.extend(
                        (node.announced.as_ref())
                            .filter(|_| !node.elsewhere)
                            .map(|config| announcement(node.entry.addr, config)),
                    );
                }
                out.push(Output::Event(Event::Link {
                    serial_up: self.serial_up,
                    mqtt_up: true,
                }));
            }
            Input::MqttDown { error } => {
                // Also reported while never connected (each distinct error once): a
                // wrong password or unreachable broker must not fail silently.
                let line = if self.mqtt_up {
                    format!("mqtt lost: {error}")
                } else {
                    format!("mqtt: cannot connect to the broker: {error}")
                };
                self.mqtt_up = false;
                out.push(Output::Event(Event::Link {
                    serial_up: self.serial_up,
                    mqtt_up: false,
                }));
                log(&mut out, line);
            }
            Input::MqttIn {
                topic,
                payload,
                retain,
            } => self.on_mqtt(&topic, &payload, retain, &mut out),
            Input::Frontend(FrontendCmd::Rpc { id, request }) => {
                self.on_rpc(request, RpcRef::Frontend(id), &mut out);
            }
            Input::Frontend(FrontendCmd::Shell { node, req }) => self.on_shell_req(node, req, &mut out),
            Input::Frontend(FrontendCmd::Set { node, prop, value }) => {
                self.on_set_req(node, &prop, &value, &mut out);
            }
            Input::Frontend(FrontendCmd::TakeBack { node, prop }) => {
                self.on_take_back(node, &prop, &mut out);
            }
            Input::Tick => self.on_tick(&mut out),
            Input::Stop(leave) => self.on_stop(leave, &mut out),
        }
        self.tell_changes(&mut out);
        out
    }

    /// The bridge ends: whoever waits for an answer gets it now, and the last message is that the
    /// gateway is offline. What is in the dongle's queue stays there; its next bridge drops it
    /// ([`start`](Self::start)).
    fn on_stop(&mut self, leave: Leave, out: &mut Vec<Output>) {
        if self.pairing.take().is_some() {
            // Nobody is left to see who joins.
            self.cancel_at_once(out);
            self.publish_pairing(out, None);
        }
        self.serial_up = false; // nothing more is asked of the dongle
        let stopped = Error::new(ErrorCode::GatewayOffline, "the gateway stopped");
        self.fail_mgmt(out, |_| true, &stopped);
        for i in 0..self.nodes.len() {
            let lines = std::mem::take(&mut self.nodes[i].shell);
            self.end_shell(out, i, lines, &stopped);
        }
        if leave != Leave::Everything {
            if leave == Leave::Devices {
                self.home_assistant = Telling::No; // what it was told stays
            }
            for node in std::mem::take(&mut self.nodes) {
                self.node_gone(out, node.entry.addr, Some(node), &stopped);
            }
            self.clear_tables(out);
            for topic in [
                topics::gateway_stats(&self.prefix),
                topics::gateway_pairing(&self.prefix),
            ] {
                out.push(Output::Publish {
                    topic,
                    payload: Vec::new(),
                    retain: true,
                });
            }
        }
        out.push(Output::Publish {
            topic: topics::gateway_status(&self.prefix),
            payload: json(&payload::Status::offline()),
            retain: true,
        });
    }

    /// Publish what the input just handled changed about the nodes, each once, and tell the front ends,
    /// whose view must not say less than the messages do.
    fn tell_changes(&mut self, out: &mut Vec<Output>) {
        let mut any = std::mem::take(&mut self.registry_changed);
        for i in 0..self.nodes.len() {
            if std::mem::take(&mut self.nodes[i].changed) {
                any = true;
                self.publish_queue(out, i);
                self.publish_node(out, i);
            }
            self.announce(i, out);
        }
        if any {
            self.emit_registry(out);
        }
    }

    // ---- serial → engine ------------------------------------------------------

    fn on_serial(&mut self, msg: SerialMsg, out: &mut Vec<Output>) {
        match msg {
            SerialMsg::Hello {
                firmware_name,
                firmware_version,
                session_id,
            } => {
                // The dongle emits Hello once per console session: at boot (it is
                // USB-powered: a replug is a reboot too). The boot Hello of the session we
                // attached to was consumed by the startup `describe` probe (and DeviceInfo
                // carries no session id), so NO session is pinned at start: the first
                // Hello seen here already means a reboot since attach. Only a Hello that
                // repeats the pinned session (a console restart without a reboot) is benign.
                let rebooted = self.hello_session != Some(session_id);
                self.hello_session = Some(session_id);
                self.gateway.firmware_version = firmware_version;
                self.gateway.firmware_name = firmware_name;
                if rebooted {
                    log(
                        out,
                        format!(
                            "gateway rebooted (session {session_id}): resyncing; queued commands were lost, values to set are sent again"
                        ),
                    );
                    let restarted: Error = ErrorCode::GatewayRestarted.into();
                    // The RAM queue died with the old session: fail every pending
                    // command loudly, then resync the registry.
                    for i in 0..self.nodes.len() {
                        let lost = std::mem::take(&mut self.nodes[i].shell);
                        self.end_shell(out, i, lost, &restarted);
                    }
                    self.requeue(out, &restarted);
                    // What it was asked and had not answered died with it too (a pairing window
                    // among them): say so now, not when each request's time is up.
                    self.fail_after_restart(out);
                    self.issue(out, OpKind::Describe, MgmtOp::Describe, None);
                    self.list_nodes(out);
                    // Its answer sends the sets that wait.
                    self.sync_queue(out);
                }
                self.publish_status(out);
            }
            SerialMsg::Log { line } => log(out, line),
            SerialMsg::Uplink(uplink) => self.on_uplink(uplink, out),
            SerialMsg::Mgmt {
                req_id,
                chunk,
                end,
                data,
            } => self.on_mgmt_chunk(req_id, chunk, end, &data, out),
            SerialMsg::Gateway(event) => self.on_gateway_event(event, out),
            SerialMsg::Dropped(count) => {
                log(
                    out,
                    format!("gateway console dropped {count} frame(s) (link congestion)"),
                );
            }
            SerialMsg::Foreign(m) => {
                log(
                    out,
                    format!(
                        "SCHEMA MISMATCH (dongle reflashed?): {}; {}; its frames are ignored \
                     until a firmware from this checkout is back",
                        m.what(),
                        m.remedy()
                    ),
                );
            }
        }
    }

    fn on_gateway_event(&mut self, event: GatewayEvent, out: &mut Vec<Output>) {
        let ts = self.now.unix;
        match event {
            GatewayEvent::ChannelRssi { channel, rssi } => {
                self.last_ambient = Some((channel, rssi));
                out.push(Output::Event(Event::Radio(RadioSample::Ambient {
                    channel,
                    rssi,
                })));
                out.push(Output::Publish {
                    topic: topics::radio_rssi(&self.prefix),
                    payload: json(&payload::RadioRssi { rssi, channel, ts }),
                    retain: false,
                });
            }
            GatewayEvent::Downlink {
                node_addr: node,
                item,
                outcome,
                ack_rssi,
            } => {
                out.push(Output::Event(Event::Radio(RadioSample::Tx {
                    node,
                    delivered: outcome == TxOutcome::Delivered,
                })));
                out.push(Output::Publish {
                    topic: topics::radio_tx(&self.prefix),
                    payload: json(&payload::RadioTx {
                        addr: topics::node_hex(node),
                        r#ref: (item != 0).then_some(item),
                        outcome: outcome.into(),
                        ack_rssi,
                        ts,
                    }),
                    retain: false,
                });
                self.on_queue_outcome(node, item, outcome, out);
            }
            GatewayEvent::KeyRenewed { node_addr: node } => {
                let Some(i) = self.node_index(node) else {
                    return;
                };
                // The end first: a client that waits for it must not see the node's `renewing`
                // go before it, which is what a request lost with the dongle's RAM looks like.
                out.push(Output::Publish {
                    topic: topics::node_key_renewed(&self.prefix, node),
                    payload: json(&payload::KeyRenewed { ts }),
                    retain: false,
                });
                self.nodes[i].entry.renewing = false;
                self.nodes[i].changed = true;
            }
            GatewayEvent::JoinRefused { node_addr: node } => {
                let Some(window) = &mut self.pairing else {
                    return; // a window that was cancelled here meanwhile
                };
                window.refused = Some(node);
                let name = self
                    .nodes
                    .iter()
                    .find(|n| n.entry.addr == node && !n.entry.name.is_empty())
                    .map_or(String::new(), |n| format!(" ({})", n.entry.name));
                log(
                    out,
                    format!(
                        "node {}{name} asks to pair, but it is registered: remove it first",
                        topics::node_hex(node)
                    ),
                );
                self.publish_pairing(out, None);
            }
        }
    }

    // ---- MQTT → engine ----------------------------------------------------------

    fn on_mqtt(&mut self, topic: &str, data: &[u8], retain: bool, out: &mut Vec<Output>) {
        if let Some(addr) = topics::home_assistant_node(topic) {
            return self.on_told(addr, data);
        }
        let inbound = topics::classify(&self.prefix, topic);
        if inbound == topics::Inbound::Other || data.is_empty() {
            return; // not ours / an empty publish (e.g. a retained-command clear echoing back)
        }
        if retain {
            // A *stored* retained message, replayed by the broker on (re)subscribe: run it
            // and it re-runs on every reconnect, forever (a retained `node_remove`, a
            // retained shell line). Live deliveries carry retain=0, so a retained publish
            // already ran once when it was sent: refuse the replay and clear the stored copy.
            log(
                out,
                format!(
                    "ignoring a retained command on {topic} (commands must not be retained); clearing it"
                ),
            );
            out.push(Output::Publish {
                topic: topic.to_string(),
                payload: Vec::new(),
                retain: true,
            });
            return;
        }
        if data.len() > MAX_COMMAND_PAYLOAD {
            log(
                out,
                format!(
                    "ignoring an oversized command on {topic} ({} B > {MAX_COMMAND_PAYLOAD} B)",
                    data.len()
                ),
            );
            return;
        }
        match inbound {
            topics::Inbound::Cmd => match serde_json::from_slice::<RpcRequest>(data) {
                Ok(req) => {
                    if self.accept_request_id(&req.id, topic, out) {
                        self.on_rpc_message(req, out);
                    }
                }
                Err(e) => log(out, format!("bad RPC payload: {e}")),
            },
            topics::Inbound::ShellReq(node) => match serde_json::from_slice::<payload::ShellReq>(data) {
                Ok(req) => {
                    if self.accept_request_id(&req.id, topic, out) {
                        self.on_shell_req(node, req, out);
                    }
                }
                Err(e) => log(out, format!("bad shell request: {e}")),
            },
            topics::Inbound::Set(node, prop) => self.on_set_req(node, &prop, data, out),
            topics::Inbound::Other => {}
        }
    }

    /// Gate an MQTT request id. A malformed one is refused (it would be echoed into a
    /// response topic and payload; see [`payload::valid_request_id`]; with no safe topic
    /// to answer on, the request is dropped with a log line). A QoS-1 *redelivery* of an id
    /// already handled is dropped too: at-least-once would otherwise run a shell command,
    /// a removal or a pairing window twice.
    fn accept_request_id(&mut self, id: &str, topic: &str, out: &mut Vec<Output>) -> bool {
        if !payload::valid_request_id(id) {
            log(
                out,
                format!(
                    "ignoring a request on {topic}: invalid id (want 1..={} chars of [A-Za-z0-9_.-])",
                    payload::MAX_REQUEST_ID
                ),
            );
            return false;
        }
        if self.recent_ids.iter().any(|r| r == id) {
            log(
                out,
                format!("ignoring duplicate request {id} on {topic} (MQTT redelivery)"),
            );
            return false;
        }
        if self.recent_ids.len() >= RECENT_IDS {
            self.recent_ids.pop_front();
        }
        self.recent_ids.push_back(id.to_string());
        true
    }

    // ---- housekeeping -------------------------------------------------------------

    fn on_tick(&mut self, out: &mut Vec<Output>) {
        self.tick += 1;
        self.expire_mgmt(out);
        // Waiting sets whose queue report may have been lost: try again now and then.
        self.retry_waiting(out);
        // A timed-out request, or a `PairingOpen` past its pickup time, frees the slot.
        self.send_next_mgmt(out);
        // The startup registry sync must land eventually: uplinks are held until it does,
        // so a refused/timed-out first NodeList is retried rather than leaving them parked.
        if !self.registry_synced && self.serial_up && !self.listing() {
            self.list_nodes(out);
        }
        self.expire_shell(out);
        self.begin_to_tell(out);
        // A node that went silent: nothing comes from it that would say so.
        let now = self.now.unix;
        for node in &mut self.nodes {
            node.changed |= node.health(now) != node.told_health;
        }
        // Pairing countdown surface.
        if self.pairing.is_some() {
            self.publish_pairing(out, None);
        }
        if self.tick.is_multiple_of(STATS_EVERY_TICKS) {
            self.publish_stats(out);
        }
    }

    fn publish_status(&self, out: &mut Vec<Output>) {
        let state = if self.serial_up {
            GatewayState::Online
        } else {
            GatewayState::Degraded
        };
        out.push(Output::Publish {
            topic: topics::gateway_status(&self.prefix),
            payload: json(&payload::Status {
                state,
                schema: payload::SCHEMA,
                addr: topics::node_hex(self.gateway.addr),
                firmware: self.gateway.firmware_name.clone(),
                // From the startup `Describe` (`DeviceInfo.firmware_version`), then refreshed by
                // every Hello / Describe: known even if no boot Hello was seen.
                firmware_version: self.gateway.firmware_version.clone(),
                session_id: self.hello_session,
                wire: payload::wire_tags(),
                serial_port: self.port_name.clone(),
            }),
            retain: true,
        });
    }

    pub(super) fn publish_stats(&self, out: &mut Vec<Output>) {
        out.push(Output::Publish {
            topic: topics::gateway_stats(&self.prefix),
            payload: json(&payload::Stats {
                uptime: self.tick,
                nodes: self.nodes.len() as u32,
                uplinks: self.uplinks,
                queued: self.nodes.iter().map(|n| n.not_delivered()).sum(),
                rssi: self.last_ambient.map(|(_, rssi)| rssi),
                channel: self.last_ambient.map(|(channel, _)| channel),
            }),
            retain: true,
        });
    }
}
