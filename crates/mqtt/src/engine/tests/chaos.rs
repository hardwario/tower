//! Users setting values and running shell lines while things go wrong at random: the gateway
//! restarts, is plugged out and in, the serial link breaks, answers get lost. Once it is quiet
//! again, each property holds the value set last, each request has had its one answer, no shell line
//! ran twice, and nothing is left waiting.
//!
//! A failing run is named by its number, which makes it again: `chaos(number)`.

use std::collections::BTreeMap;

use super::*;

const NODE: u32 = 0xAB12;
/// How many commands the gateway's queue holds for one node.
const QUEUE: usize = 2;
/// The properties set (of `radio_control`), with how many values each is given.
const PROPS: [(&str, u8, u32); 4] = [
    ("power-relay", props::control::POWER_RELAY, 2),
    ("strip", props::control::STRIP, 2),
    ("brightness", props::control::BRIGHTNESS, 101),
    ("speed", props::control::SPEED, 100),
];

/// A small generator (xorshift), so that a run can be made again.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % u64::from(n)) as u32
    }
}

/// What the gateway's queue holds for the node, as the node will read it.
#[derive(Clone, Copy)]
enum Command {
    Set(u8, i32),
    Shell(u16),
    Other,
}

/// The far end of the serial cable: a gateway with its queue, and the node behind it.
#[derive(Default)]
struct World {
    session: u32,
    /// The frames sent to the gateway and not looked at yet.
    inbox: VecDeque<Vec<u8>>,
    queue: Vec<(u16, Command)>,
    last_item: u16,
    /// What the node holds, and how often it ran each shell line.
    values: BTreeMap<u8, i32>,
    ran: BTreeMap<u16, usize>,
    counter: u32,
}

impl World {
    /// The gateway starts over: what it was asked and its queue are gone.
    fn restart(&mut self) {
        self.session += 1;
        self.inbox.clear();
        self.queue.clear();
        self.last_item = 0;
    }

    /// The gateway takes the oldest request; its answer.
    fn take(&mut self) -> Option<(u16, u8, Vec<u8>)> {
        let frame = self.inbox.pop_front()?;
        let mut decoder = tower_protocol::FrameDecoder::new();
        let inner = frame
            .iter()
            .find_map(|&b| decoder.push(b).map(|s| s.to_vec()))
            .unwrap();
        let (_, _, payload) = decode_frame(&inner).unwrap();
        let request: tower_protocol::msg::MgmtRequest = postcard::from_bytes(payload).unwrap();
        let (code, data) = match request.op {
            MgmtOp::QueuePush { data, .. } if self.queue.len() < QUEUE => {
                let command = match radio::decode_node_cmd(data).unwrap() {
                    NodeCmd::Set { id, value } => Command::Set(id, value),
                    NodeCmd::Shell { cmd_id, .. } => Command::Shell(cmd_id),
                    _ => Command::Other,
                };
                self.last_item += 1;
                self.queue.push((self.last_item, command));
                let item = QueueId { item: self.last_item };
                (MGMT_OK, postcard::to_stdvec(&item).unwrap())
            }
            MgmtOp::QueuePush { .. } => (mgmt::MGMT_FULL, Vec::new()),
            MgmtOp::QueueDrop { item, .. } => {
                let before = self.queue.len();
                self.queue.retain(|(i, _)| item.is_some_and(|item| item != *i));
                let dropped = self.queue.len() < before;
                let code = if dropped { MGMT_OK } else { mgmt::MGMT_NOT_FOUND };
                (code, Vec::new())
            }
            MgmtOp::QueueList { .. } => {
                let entry = |&(item, _): &(u16, Command)| QueueEntry {
                    node_addr: NODE,
                    item,
                    age: 0,
                    ttl: 3600,
                    data: &[],
                };
                let list = self.queue.iter().map(entry);
                (
                    MGMT_OK,
                    list.flat_map(|e| postcard::to_stdvec(&e).unwrap()).collect(),
                )
            }
            MgmtOp::NodeList => {
                let kind = props::kind("control").unwrap().id;
                (MGMT_OK, stored_record(NODE, "kitchen", 0, kind))
            }
            _ => (mgmt::MGMT_BAD_ARG, Vec::new()),
        };
        Some((request.req_id, code, data))
    }

    /// The node takes the oldest command: what the bridge hears of that.
    fn deliver(&mut self) -> Vec<Input> {
        if self.queue.is_empty() {
            return Vec::new();
        }
        let (item, command) = self.queue.remove(0);
        let mut heard = vec![Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: NODE,
            item,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        }))];
        match command {
            Command::Set(id, value) => {
                self.values.insert(id, value);
            }
            Command::Shell(cmd_id) => {
                *self.ran.entry(cmd_id).or_default() += 1;
                self.counter += 1;
                let reply = NodeMsg::Shell(radio::NodeShellChunk {
                    cmd_id,
                    result: 0,
                    chunk: 0,
                    last: true,
                    text: "ok",
                });
                heard.push(msg_uplink(NODE, self.counter, &reply));
            }
            Command::Other => {}
        }
        heard
    }
}

fn chaos(run: u64) {
    let mut random = Random((run + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut e = engine();
    with_kind(&mut e, NODE, "radio_control");
    let mut world = World {
        session: 7,
        counter: 100,
        ..World::default()
    };
    let mut wanted = BTreeMap::new();
    let mut requests = 0;
    let mut said: Vec<Output> = Vec::new();
    // The troubles, then time for every deadline to pass.
    let troubled = 3 + random.below(30);
    for step in 0..troubled + 300 {
        let quiet = step >= troubled;
        let mut out = Vec::new();
        match random.below(if quiet { 3 } else { 14 }) {
            0 => out = e.handle(Input::Tick),
            1 | 3 => {
                if let Some((request, code, data)) = world.take() {
                    out = reply(&mut e, request, code, &data);
                }
            }
            2 | 4 => {
                for heard in world.deliver() {
                    out.extend(e.handle(heard));
                }
            }
            5..=7 => {
                let (name, id, values) = PROPS[random.below(4) as usize];
                let value = match name {
                    "speed" => 10 + random.below(values),
                    _ => random.below(values),
                };
                wanted.insert(id, value as i32);
                let body = match values {
                    2 => (value == 1).to_string(),
                    _ => value.to_string(),
                };
                out = e.handle(mqtt_in(
                    &format!("tower/nodes/0x0000ab12/set/{name}"),
                    body.as_bytes(),
                ));
            }
            8 => {
                requests += 1;
                let request = format!(r#"{{"id":"s-{requests}","line":"help","ttl":60}}"#);
                out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", request.as_bytes()));
            }
            9 => {
                requests += 1;
                let request = format!(r#"{{"id":"r-{requests}","op":"queue_list"}}"#);
                out = e.handle(mqtt_in("tower/gateway/cmd", request.as_bytes()));
            }
            // It did as asked, and its answer is lost.
            10 => drop(world.take()),
            11 => {
                world.restart();
                out = e.handle(Input::SerialFrame(SerialMsg::Hello {
                    firmware_name: "radio_gateway".into(),
                    firmware_version: "v0.1.0".into(),
                    session_id: world.session,
                }));
            }
            // The cable: with the power (the `Hello` is missed), or the link alone.
            trouble => {
                if trouble == 12 {
                    world.restart();
                }
                world.inbox.clear();
                out = e.handle(Input::SerialDown {
                    error: "unplugged".into(),
                });
                out.extend(e.handle(Input::SerialUp));
            }
        }
        for o in &out {
            if let Output::SerialSend(frame) = o {
                world.inbox.push_back(frame.clone());
            }
        }
        said.extend(out);
    }

    assert_eq!(world.values, wanted, "run {run}: each property at its last value");
    assert_eq!(e.node_payloads()[0].queued, 0, "run {run}: nothing waits");
    assert!(
        world.queue.is_empty() && e.nodes[0].pending.is_empty(),
        "run {run}"
    );
    assert!(e.pending_mgmt.is_empty(), "run {run}: {:?}", e.pending_mgmt);
    assert!(world.ran.values().all(|&times| times == 1), "run {run}");
    let ends = publishes(&said, "tower/nodes/0x0000ab12/shell/rsp");
    let mut answers: Vec<String> = ends
        .iter()
        .map(|raw| serde_json::from_slice::<payload::ShellRsp>(raw).unwrap())
        .filter(|rsp| rsp.done)
        .map(|rsp| rsp.id)
        .collect();
    answers.extend(said.iter().filter_map(|o| match o {
        Output::Publish { topic, .. } => topic.strip_prefix("tower/gateway/rsp/").map(Into::into),
        _ => None,
    }));
    answers.sort_by_key(|id| id[2..].parse::<u32>().unwrap());
    let numbers: Vec<u32> = answers.iter().map(|id| id[2..].parse().unwrap()).collect();
    assert_eq!(
        numbers,
        (1..=requests).collect::<Vec<_>>(),
        "run {run}: one answer each"
    );
}

#[test]
fn whatever_goes_wrong_the_last_value_arrives() {
    (0..5000).for_each(chaos);
}
