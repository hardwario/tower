//! The test's side: the boards, the time, the air between them and the hosts at their cables.
//!
//! The world does whatever is next: a board's question, or an event (a frame ends, a byte arrives, a
//! button goes down). A board gets its answer, runs to its next question and is waited for, so nothing
//! else happens meanwhile and a run is the same every time.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::io::BufReader;
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};

use tower_net::replay::{MAX_REPS, P};
use tower_protocol::mgmt::{MgmtOp, MgmtResult};
use tower_protocol::msg::{self, GatewayEvent, MgmtRequest, ShellCommand, ShellResult};
use tower_protocol::{FrameDecoder, MsgType, decode_frame, encode_frame};

use crate::chip::{Action, Chip, State};
use crate::device::PROGRAM_US;
use crate::hal::flash::EEPROM_SIZE;
use crate::link::{self, App, Boot, Call, Random, Reply, Request, pins};
use crate::radio::ccm::{Ccm, TAG_LEN};
use crate::radio::frame::{self, FrameType, Header, flags};
use crate::radio::regs;

/// A second of the world's time.
pub const SECOND: u64 = 1_000_000;
pub const MS: u64 = 1_000;

/// On the air at 19.2 kbit/s.
const fn air_time(bytes: u64) -> u64 {
    bytes * 8 * 1_000_000 / 19_200
}
/// Preamble and sync word.
const SYNC: u64 = 4 + 4;
/// Those, the length and the CRC.
const AROUND: u64 = SYNC + 1 + 2;
/// From the strobe to the first bit, and to a receiver that hears.
const TURN_ON: u64 = 200;
/// How much of the preamble a receiver may miss.
const PREAMBLE_SPARE: u64 = air_time(2);
/// The signal at which a receiver no longer hears a frame, and what it reads with nothing on the air.
const SENSITIVITY: i32 = -110;
const NOISE: i32 = -116;
/// How much stronger a frame must be than another one at the same time.
const CAPTURE: i32 = 10;
/// Uptime after which a reset does not count as one of a row (`bootguard::HEALTHY_UPTIME`).
const HEALTHY: u64 = 30 * SECOND;

/// A board's number in its world.
pub type Id = usize;
/// Who sends what is no board's: the attacker of [`World::replay`], and how strong it is.
const ATTACKER: Id = Id::MAX;
const ATTACKER_POWER: i32 = 10;
/// As strong as from next to the board, over every other frame.
const ATTACKER_BESIDE: i32 = 50;
/// The channels of a hop cycle (`config::FHSS_N`): a beacon says the cycle and the slot in it.
const HOPS: u32 = 80;
/// How many frames the attacker remembers.
const RECORDED: usize = 2_000;

/// What came over a board's console.
#[derive(Clone, PartialEq, Debug)]
pub enum Heard {
    Hello {
        name: String,
        session: u32,
    },
    Log {
        level: msg::Level,
        module: String,
        text: String,
    },
    Uplink {
        node_addr: u32,
        counter: u32,
        data: Vec<u8>,
    },
    Gateway(GatewayEvent),
    /// The answer to a management request, its parts put together.
    Mgmt {
        request: u16,
        result: MgmtResult,
        data: Vec<u8>,
    },
    /// The answer to a shell line, its parts put together.
    Shell {
        command: u16,
        result: ShellResult,
        text: String,
    },
    Dropped(u32),
}

/// The host at a board's cable.
#[derive(Default)]
struct Console {
    decoder: FrameDecoder,
    seq: u16,
    mgmt: Vec<u8>,
    shell: String,
}

struct Board {
    app: App,
    uid: [u32; 3],
    ppb: i32,
    eeprom: Vec<u8>,
    booted: u64,
    resets: u32,
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStderr>,
    /// What it told and asked and the world has not done yet; the last one is what it waits for.
    requests: VecDeque<Request>,
    /// The input lines, but the radio's; and all of them as it was last told.
    lines: u8,
    told: u8,
    /// Bytes for its console.
    bytes: Vec<u8>,
    chip: Chip,
    /// Since when its receiver hears, the frame it receives and the one it sends.
    listening: u64,
    receiving: Option<u64>,
    sending: Option<u64>,
    console: Console,
}

/// A frame on the air.
struct Frame {
    number: u64,
    from: Id,
    frequency: u64,
    power: i32,
    start: u64,
    end: u64,
    bytes: Vec<u8>,
    /// Its sender stopped before its end.
    cut: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Event {
    /// The sync word of a frame is out.
    Sync(u64),
    End(u64),
    Bytes(Id, Vec<u8>),
    Line(Id, u8, bool),
}

/// What the air does to frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    /// Frames a receiver does not get, in percent; half of them come damaged.
    pub loss: u32,
}

pub struct World {
    device: String,
    pub now: u64,
    pub random: Random,
    pub faults: Faults,
    boards: Vec<Board>,
    events: BinaryHeap<Reverse<(u64, u64, Event)>>,
    serial: u64,
    air: Vec<Frame>,
    /// The signal between two boards less the sender's power, where it is not the usual one.
    paths: BTreeMap<(Id, Id), i32>,
    /// All that came over the consoles: when, from which board, what.
    pub heard: Vec<(u64, Id, Heard)>,
    rules: Rules,
    /// Print the consoles and the air as they go (`TOWER_SIM_TRACE`).
    trace: bool,
    /// What the attacker heard, and how often it sent one of them again.
    recorded: VecDeque<(u64, Vec<u8>)>,
    /// The last beacon of a hopping gateway, and when it began.
    beacon: Option<(u64, Vec<u8>)>,
    pub replayed: u32,
}

/// What must hold in every run, whatever happens.
#[derive(Default)]
struct Rules {
    ccm: Ccm,
    keys: Vec<[u8; 16]>,
    /// The frame sealed under each key and nonce.
    nonces: HashMap<([u8; 16], [u8; 13]), Vec<u8>>,
    /// The counters of the uplinks a gateway gave to its host, per node, with the boot it did so in.
    uplinks: HashMap<(Id, u32), Vec<(u32, u64)>>,
    /// The last counter a board acknowledged to another one, under each key: how often, in which boot.
    acks: HashMap<(Id, u32, [u8; 16]), Acked>,
    broken: Vec<String>,
}

/// A board that sends, and in which boot (when it began).
#[derive(Clone, Copy)]
struct Sender {
    id: Id,
    boot: u64,
    node: bool,
}

#[derive(Clone, Copy, Default)]
struct Acked {
    counter: u32,
    times: u8,
    boot: u64,
}

impl Faults {
    /// Half of the lost frames are not heard at all.
    fn unheard(&self) -> u32 {
        self.loss / 2
    }

    /// The others end damaged: how many of those that were heard, in percent.
    fn damaged(&self) -> u32 {
        (self.loss - self.unheard()) * 100 / (100 - self.unheard())
    }
}

impl World {
    /// A world without boards. `device` is the program `sim-device`; `number` makes the run again.
    #[must_use]
    pub fn new(device: &str, number: u64) -> Self {
        Self {
            device: device.to_owned(),
            now: SECOND,
            random: Random(number),
            faults: Faults::default(),
            boards: Vec::new(),
            events: BinaryHeap::new(),
            serial: 0,
            air: Vec::new(),
            paths: BTreeMap::new(),
            heard: Vec::new(),
            rules: Rules::default(),
            trace: std::env::var_os("TOWER_SIM_TRACE").is_some(),
            recorded: VecDeque::new(),
            beacon: None,
            replayed: 0,
        }
    }

    /// A new board, blank and with its cable in, that starts now.
    pub fn add(&mut self, app: App) -> Id {
        let uid = [self.random.draw() as u32, self.random.draw() as u32, 0x3138_3034];
        // The crystal's tolerance: 20 ppm.
        let ppb = self.random.below(40_001) as i32 - 20_000;
        self.add_as(app, uid, ppb)
    }

    pub fn add_as(&mut self, app: App, uid: [u32; 3], ppb: i32) -> Id {
        let id = self.boards.len();
        let mut process = self.start();
        let board = Board {
            app,
            uid,
            ppb,
            eeprom: vec![0; EEPROM_SIZE],
            booted: self.now,
            resets: 0,
            input: process.stdin.take().unwrap(),
            output: BufReader::new(process.stderr.take().unwrap()),
            process,
            requests: VecDeque::new(),
            lines: pins::VBUS,
            told: 0,
            bytes: Vec::new(),
            chip: Chip::new(),
            listening: 0,
            receiving: None,
            sending: None,
            console: Console::default(),
        };
        self.boards.push(board);
        self.boot(id);
        id
    }

    fn start(&self) -> Child {
        Command::new(&self.device)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sim-device")
    }

    /// Give a new process its board, and wait for its first question.
    fn boot(&mut self, id: Id) {
        let seed = self.random.draw();
        let b = &mut self.boards[id];
        b.booted = self.now;
        b.told = b.lines | pins::RADIO_IRQ;
        let boot = Boot {
            app: b.app,
            now: self.now,
            pins: b.told,
            uid: b.uid,
            seed,
            eeprom: b.eeprom.clone(),
            resets: b.resets,
            ppb: b.ppb,
        };
        link::send(&mut b.input, &boot).expect("sim-device");
        self.listen_to(id);
    }

    /// A board's radio address.
    #[must_use]
    pub fn addr(&self, id: Id) -> u32 {
        let uid: Vec<u8> = self.boards[id].uid.iter().flat_map(|w| w.to_le_bytes()).collect();
        tower_protocol::crc::crc32_ieee(&uid).max(1)
    }

    #[must_use]
    pub fn eeprom(&self, id: Id) -> &[u8] {
        &self.boards[id].eeprom
    }

    #[must_use]
    pub fn booted(&self, id: Id) -> u64 {
        self.boards[id].booted
    }

    /// Take two boards out of each other's reach, or put them back.
    pub fn set_reach(&mut self, a: Id, b: Id, reach: bool) {
        let path = (a.min(b), a.max(b));
        if reach {
            self.paths.remove(&path);
        } else {
            self.paths.insert(path, -200);
        }
    }

    // --- the user -----------------------------------------------------------------------------------

    /// Reset a board: its RAM is lost, its radio off, a word being written to its EEPROM is anything.
    pub fn reset(&mut self, id: Id) {
        self.note(id, "reset");
        let mut process = self.start();
        if let Some(Request {
            at,
            call: Call::Program { offset, word },
        }) = self.boards[id].requests.front()
            && *at <= self.now
        {
            let (at, word) = (*offset as usize, *word);
            // Not yet erased, erased, partly programmed, or done.
            let torn = match self.random.below(4) {
                0 => None,
                1 => Some([0; 4]),
                2 => Some(std::array::from_fn(|i| word[i] & self.random.draw() as u8)),
                _ => Some(word),
            };
            if let Some(torn) = torn {
                self.boards[id].eeprom[at..at + 4].copy_from_slice(&torn);
            }
        }
        self.stop_radio(id);
        let b = &mut self.boards[id];
        let _ = b.process.kill();
        let _ = b.process.wait();
        b.resets = if self.now - b.booted < HEALTHY {
            b.resets + 1
        } else {
            1
        };
        b.input = process.stdin.take().unwrap();
        b.output = BufReader::new(process.stderr.take().unwrap());
        b.process = process;
        b.requests.clear();
        b.chip.shutdown(true); // the pull-up of its shutdown line
        b.bytes.clear();
        b.console = Console {
            seq: b.console.seq,
            ..Console::default()
        };
        self.boot(id);
    }

    /// Hold the button for a while, from now on.
    pub fn press(&mut self, id: Id, time: u64) {
        self.at(self.now, Event::Line(id, pins::BUTTON, true));
        self.at(self.now + time, Event::Line(id, pins::BUTTON, false));
    }

    pub fn plug(&mut self, id: Id, cable: bool) {
        self.at(self.now, Event::Line(id, pins::VBUS, cable));
    }

    /// Ask a board over its cable; its answer will be [`Heard::Mgmt`] under the number returned.
    pub fn ask(&mut self, id: Id, op: MgmtOp<'_>) -> u16 {
        self.write(id, MsgType::MgmtRequest, |n| MgmtRequest {
            req_id: n,
            op: op.clone(),
        })
    }

    /// Enter a shell line at a board's cable; its answer will be [`Heard::Shell`].
    pub fn shell(&mut self, id: Id, line: &str) -> u16 {
        self.write(id, MsgType::ShellCommand, |n| ShellCommand { cmd_id: n, line })
    }

    fn write<T: serde::Serialize>(&mut self, id: Id, kind: MsgType, message: impl FnOnce(u16) -> T) -> u16 {
        let b = &mut self.boards[id];
        b.console.seq += 1;
        let number = b.console.seq;
        let mut wire = [0; tower_protocol::MAX_WIRE];
        let len = encode_frame(kind, number, &message(number), &mut wire).expect("a frame");
        let arrives = self.now + len as u64 * 10 * SECOND / 115_200;
        self.at(arrives, Event::Bytes(id, wire[..len].to_vec()));
        number
    }

    /// An attacker without a key sends a frame again that was on the air before, to a board that listens
    /// (on the channel it is tuned to) or to nobody. Mostly one of the last few, which is where a rule about
    /// the newest counter would have its gap.
    pub fn replay(&mut self) {
        let known = self.recorded.len() as u64;
        if known == 0 {
            return;
        }
        let back = if self.random.percent(50) {
            known.min(5)
        } else {
            known
        };
        let (heard_on, bytes) = self.recorded[(known - 1 - self.random.below(back)) as usize].clone();
        let to = self.random.below(self.boards.len() as u64) as Id;
        let chip = &self.boards[to].chip;
        let frequency = if chip.state == State::Rx {
            chip.frequency()
        } else {
            heard_on
        };
        self.replayed += 1;
        if self.trace {
            let text = self.rules.describe(&bytes);
            eprintln!("{} attacker {text}", clock(self.now));
        }
        self.put_on_air(ATTACKER, frequency, ATTACKER_POWER, bytes);
    }

    /// When the last beacon of a hopping gateway began.
    pub fn last_beacon(&self) -> Option<u64> {
        self.beacon.as_ref().map(|(at, _)| *at)
    }

    /// An attacker next to a board makes a beacon of its own, for the channel the board listens on: the
    /// last one of its gateway with another session number (`epoch`) and `slots` further. It needs no
    /// secret: the key the beacons are sealed under comes from the gateway's address
    /// (docs/security-model.md). `false` if the board does not listen or no beacon was heard yet.
    pub fn forge_beacon(&mut self, to: Id, epoch: u32, slots: u32) -> bool {
        let chip = &self.boards[to].chip;
        let (listens, frequency) = (chip.state == State::Rx, chip.frequency());
        let Some((_, heard)) = self.beacon.clone().filter(|_| listens) else {
            return false;
        };
        let (key, mut header, mut payload) = self.rules.open(&heard).expect("its key is known");
        let word = |at: usize| u32::from_le_bytes(payload[at..at + 4].try_into().unwrap());
        let slot = (word(4) * HOPS + u32::from(payload[8])).wrapping_add(slots);
        payload[..4].copy_from_slice(&epoch.to_le_bytes());
        payload[4..8].copy_from_slice(&(slot / HOPS).to_le_bytes());
        payload[8] = (slot % HOPS) as u8;
        header.counter += 1;
        let mut bytes = vec![0; heard.len()];
        frame::seal_frame(&mut self.rules.ccm, &key, &header, &payload, &mut bytes).expect("as long");
        if self.trace {
            let text = self.rules.describe(&bytes);
            eprintln!("{} attacker {text}", clock(self.now));
        }
        self.put_on_air(ATTACKER, frequency, ATTACKER_BESIDE, bytes);
        true
    }

    // --- running ------------------------------------------------------------------------------------

    /// Let `time` pass.
    pub fn run(&mut self, time: u64) {
        let until = self.now + time;
        while self.step(until) {}
    }

    /// Go on until `done`, `limit` at the most; whether it was.
    pub fn run_until(&mut self, limit: u64, mut done: impl FnMut(&World) -> bool) -> bool {
        let until = self.now + limit;
        loop {
            if done(self) {
                return true;
            }
            if !self.step(until) {
                return false;
            }
        }
    }

    /// Go on until a board says something `wanted`, that is not in [`World::heard`] yet.
    pub fn hear<R>(&mut self, id: Id, limit: u64, mut wanted: impl FnMut(&Heard) -> Option<R>) -> Option<R> {
        let mut looked = self.heard.len();
        let mut found = None;
        self.run_until(limit, |w| {
            for (_, from, heard) in &w.heard[looked..] {
                if *from == id && found.is_none() {
                    found = wanted(heard);
                }
            }
            looked = w.heard.len();
            found.is_some()
        });
        found
    }

    /// How a request ([`World::ask`]) ended, and its answer's data.
    pub fn answer(&mut self, id: Id, limit: u64, number: u16) -> Option<(MgmtResult, Vec<u8>)> {
        self.hear(id, limit, |h| match h {
            Heard::Mgmt {
                request,
                result,
                data,
            } if *request == number => Some((*result, data.clone())),
            _ => None,
        })
    }

    /// Fails if a rule was broken: say so with the number that makes the run again.
    pub fn check(&self) {
        assert!(self.rules.broken.is_empty(), "{:#?}", self.rules.broken);
    }

    #[must_use]
    pub fn broken(&self) -> &[String] {
        &self.rules.broken
    }

    fn at(&mut self, time: u64, event: Event) {
        self.serial += 1;
        self.events.push(Reverse((time, self.serial, event)));
    }

    /// The next thing, if it is before `until`; the time is `until` otherwise.
    fn step(&mut self, until: u64) -> bool {
        let board = (0..self.boards.len())
            .filter_map(|id| Some((self.boards[id].due(self.now)?, id)))
            .min();
        let event = self.events.peek().map(|Reverse((at, ..))| *at);
        let next = board.map(|(at, _)| at).into_iter().chain(event).min();
        if next.is_none_or(|at| at >= until) {
            self.now = until;
            return false;
        }
        if let Some(at) = event
            && board.is_none_or(|(due, _)| at <= due)
        {
            self.now = self.now.max(at);
            let Some(Reverse((_, _, event))) = self.events.pop() else {
                unreachable!()
            };
            self.happen(event);
        } else if let Some((due, id)) = board {
            self.now = self.now.max(due);
            self.serve(id);
        }
        true
    }

    /// Do what a board asks or tells.
    fn serve(&mut self, id: Id) {
        let Some(Request { call, .. }) = self.boards[id].requests.pop_front() else {
            return;
        };
        let asks = call.asks();
        let mut data = Vec::new();
        match call {
            Call::Read(out) | Call::Write(out) => {
                let (back, action) = self.boards[id].chip.transfer(&out);
                data = back;
                match action {
                    Action::None => {}
                    Action::Listen => {
                        self.boards[id].listening = self.now + TURN_ON;
                        self.boards[id].receiving = None;
                    }
                    Action::Send(frame) => self.send(id, frame),
                    Action::Stop => {
                        let level = self.level(id);
                        self.boards[id].chip.latch_rssi(level);
                        self.stop_radio(id);
                    }
                }
            }
            Call::Shutdown(on) => {
                if on {
                    self.stop_radio(id);
                }
                self.boards[id].chip.shutdown(on);
            }
            Call::Program { offset, word } => {
                let at = offset as usize;
                self.boards[id].eeprom[at..at + 4].copy_from_slice(&word);
            }
            Call::Sleep(_) => data = std::mem::take(&mut self.boards[id].bytes),
            Call::Reset { watchdog } => {
                if watchdog {
                    self.rules.broken.push(format!(
                        "board {id}: reset by its watchdog at {}",
                        clock(self.now)
                    ));
                }
                return self.reset(id);
            }
            Call::Panic(text) => {
                self.rules.broken.push(format!("board {id}: {text}"));
                return self.reset(id);
            }
            Call::Console(_) | Call::Key(_) => unreachable!("not asked"),
        }
        if !asks {
            return;
        }
        let b = &mut self.boards[id];
        b.told = b.pins();
        let reply = Reply {
            now: self.now,
            pins: b.told,
            data,
        };
        link::send(&mut b.input, &reply).expect("a board's process ended");
        self.listen_to(id);
    }

    /// Take what a board says up to its next question.
    fn listen_to(&mut self, id: Id) {
        loop {
            let request: Request = match link::receive(&mut self.boards[id].output) {
                Ok(request) => request,
                Err(e) => panic!("board {id}: its process ended: {e}"),
            };
            match request.call {
                Call::Console(bytes) => self.console(id, &bytes),
                Call::Key(key) => {
                    if !self.rules.keys.contains(&key) {
                        self.rules.keys.push(key);
                    }
                }
                _ => {
                    let asks = request.call.asks();
                    self.boards[id].requests.push_back(request);
                    if asks {
                        return;
                    }
                }
            }
        }
    }

    fn happen(&mut self, event: Event) {
        match event {
            Event::Sync(number) => self.synced(number),
            Event::End(number) => self.ended(number),
            Event::Bytes(id, bytes) => {
                if self.boards[id].lines & pins::VBUS != 0 {
                    self.boards[id].bytes.extend(bytes);
                }
            }
            Event::Line(id, line, high) => {
                let lines = &mut self.boards[id].lines;
                *lines = if high { *lines | line } else { *lines & !line };
            }
        }
    }

    // --- the air ------------------------------------------------------------------------------------

    fn send(&mut self, from: Id, bytes: Vec<u8>) {
        let sender = Sender {
            id: from,
            boot: self.boards[from].booted,
            node: self.boards[from].app != App::Gateway,
        };
        self.rules.frame(sender, self.now, &bytes);
        if self.trace {
            let mhz = self.boards[from].chip.frequency() as f64 / 1e6;
            let text = format!("{mhz:.2} MHz {}", self.rules.describe(&bytes));
            self.note(from, &text);
        }
        let (frequency, power) = (self.boards[from].chip.frequency(), self.boards[from].chip.power());
        if Header::parse(&bytes).is_ok_and(|(h, _)| h.frame_type == FrameType::Beacon) {
            self.beacon = Some((self.now, bytes.clone()));
        }
        self.recorded.push_back((frequency, bytes.clone()));
        if self.recorded.len() > RECORDED {
            self.recorded.pop_front();
        }
        let number = self.put_on_air(from, frequency, power, bytes);
        self.boards[from].receiving = None;
        self.boards[from].sending = Some(number);
    }

    fn put_on_air(&mut self, from: Id, frequency: u64, power: i32, bytes: Vec<u8>) -> u64 {
        self.serial += 1;
        let number = self.serial;
        let start = self.now + TURN_ON;
        let end = start + air_time(AROUND + bytes.len() as u64);
        self.air.push(Frame {
            number,
            from,
            frequency,
            power,
            start,
            end,
            bytes,
            cut: false,
        });
        self.at(start + air_time(SYNC), Event::Sync(number));
        self.at(end, Event::End(number));
        number
    }

    /// Its frame is cut off, or the one it receives lost.
    fn stop_radio(&mut self, id: Id) {
        let b = &mut self.boards[id];
        b.receiving = None;
        if let Some(number) = b.sending.take()
            && let Some(frame) = self.air.iter_mut().find(|f| f.number == number)
        {
            frame.cut = true;
            frame.end = self.now;
        }
    }

    /// The signal of a frame at a board, in dBm.
    fn signal(&self, frame: &Frame, at: Id) -> i32 {
        let path = (frame.from.min(at), frame.from.max(at));
        frame.power + self.paths.get(&path).copied().unwrap_or(-72)
    }

    /// The strongest signal at a board now, on the channel it is tuned to.
    fn level(&self, id: Id) -> i32 {
        let tuned = self.boards[id].chip.frequency();
        self.air
            .iter()
            .filter(|f| f.start <= self.now && self.now < f.end && f.from != id)
            .filter(|f| same_channel(f.frequency, tuned))
            .map(|f| self.signal(f, id))
            .chain([NOISE])
            .max()
            .unwrap_or(NOISE)
    }

    /// Whether another frame spoils this one for a board, up to now.
    fn jammed(&self, frame: &Frame, at: Id) -> bool {
        self.air.iter().any(|other| {
            other.number != frame.number
                && other.from != at
                && same_channel(other.frequency, frame.frequency)
                && other.start < frame.end.min(self.now)
                && frame.start < other.end
                && self.signal(other, at) > self.signal(frame, at) - CAPTURE
        })
    }

    fn synced(&mut self, number: u64) {
        let Some(at) = self.air.iter().position(|f| f.number == number) else {
            return;
        };
        for id in 0..self.boards.len() {
            let (frame, b) = (&self.air[at], &self.boards[id]);
            let hears = b.chip.state == State::Rx
                && frame.from != id
                && !frame.cut
                && b.receiving.is_none()
                && b.listening <= frame.start + PREAMBLE_SPARE
                && same_channel(frame.frequency, b.chip.frequency())
                && self.signal(frame, id) > SENSITIVITY
                && !self.jammed(frame, id);
            if !hears || self.random.percent(self.faults.unheard()) {
                continue;
            }
            let level = self.signal(&self.air[at], id);
            let b = &mut self.boards[id];
            b.receiving = Some(number);
            b.chip.latch_rssi(level);
            b.chip.raise(regs::IRQ_VALID_SYNC);
        }
    }

    fn ended(&mut self, number: u64) {
        let Some(at) = self.air.iter().position(|f| f.number == number) else {
            return;
        };
        if let Some(b) = self.boards.get_mut(self.air[at].from)
            && b.sending == Some(number)
        {
            b.chip.state = State::Ready;
            b.chip.raise(regs::IRQ_TX_DATA_SENT);
            b.sending = None;
        }
        for id in 0..self.boards.len() {
            if self.boards[id].receiving != Some(number) {
                continue;
            }
            self.boards[id].receiving = None;
            let frame = &self.air[at];
            let bad = frame.cut || self.jammed(frame, id);
            if bad || self.random.percent(self.faults.damaged()) {
                self.boards[id].chip.raise(regs::IRQ_CRC_ERROR);
            } else {
                self.boards[id].chip.received(&self.air[at].bytes);
            }
        }
        // The longest frame lasts 45 ms: none on the air met one that ended before that.
        let now = self.now;
        self.air
            .retain(|f| f.number != number && f.end + 100 * MS > now || f.number == number);
    }

    // --- the consoles -------------------------------------------------------------------------------

    fn console(&mut self, id: Id, bytes: &[u8]) {
        for &byte in bytes {
            let console = &mut self.boards[id].console;
            let Some(inner) = console.decoder.push(byte) else {
                continue;
            };
            let heard = match understand(inner, &mut console.mgmt, &mut console.shell) {
                Ok(Some(heard)) => heard,
                Ok(None) => continue,
                Err(e) => {
                    self.rules
                        .broken
                        .push(format!("board {id}: a console frame that does not decode: {e}"));
                    continue;
                }
            };
            if self.trace {
                self.note(id, &format!("{heard:?}"));
            }
            if let Heard::Uplink {
                node_addr, counter, ..
            } = heard
            {
                let (boot, attacked) = (self.boards[id].booted, self.replayed != 0);
                self.rules
                    .uplink(id, boot, attacked, self.now, node_addr, counter);
            }
            self.heard.push((self.now, id, heard));
        }
    }

    fn note(&self, id: Id, text: &str) {
        if self.trace {
            eprintln!("{} board {id} {text}", clock(self.now));
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for b in &mut self.boards {
            let _ = b.process.kill();
            let _ = b.process.wait();
        }
    }
}

impl Board {
    fn pins(&self) -> u8 {
        self.lines | if self.chip.irq() { pins::RADIO_IRQ } else { 0 }
    }

    /// When its question is to be answered.
    fn due(&self, now: u64) -> Option<u64> {
        let request = self.requests.front()?;
        match request.call {
            Call::Program { .. } => Some(request.at + PROGRAM_US),
            Call::Sleep(until) => {
                if self.pins() != self.told || !self.bytes.is_empty() {
                    Some(request.at.max(now))
                } else {
                    until.map(|at| at.max(request.at))
                }
            }
            _ => Some(request.at),
        }
    }
}

impl Rules {
    fn open(&mut self, bytes: &[u8]) -> Option<([u8; 16], Header, Vec<u8>)> {
        // The newest keys first: they are the ones in use.
        for &key in self.keys.iter().rev() {
            let mut copy = bytes.to_vec();
            if let Ok((header, range)) = frame::open_frame(&mut self.ccm, &key, &mut copy) {
                return Some((key, header, copy[range].to_vec()));
            }
        }
        None
    }

    /// A gateway gives an uplink to its host: each one once. Only an attacker can have one taken again,
    /// after a reset of the gateway, and then only one of the last [`P`] it took
    /// (docs/security-model.md: the gateway writes a node's counter down every `P` frames).
    fn uplink(&mut self, id: Id, boot: u64, attacked: bool, now: u64, src: u32, counter: u32) {
        let taken = self.uplinks.entry((id, src)).or_default();
        if let Some(at) = taken.iter().rposition(|&(c, _)| c == counter) {
            let later = taken[at + 1..].iter().filter(|&&(c, _)| c > counter).count();
            if !attacked || taken[at].1 == boot || later > P as usize {
                self.broken.push(format!(
                    "board {id}: uplink {counter} of 0x{src:08x} given to the host again at {}, {later} later ones",
                    clock(now)
                ));
            }
        }
        taken.push((counter, boot));
    }

    /// A board acknowledges a frame: never one older than the last it took (a node not even after a reset;
    /// a gateway can have forgotten the last few, see [`uplink`](Self::uplink)), and the same one only as
    /// often as its sender may repeat it.
    fn ack(&mut self, from: Sender, now: u64, to: u32, key: [u8; 16], counter: u32) {
        let Sender { id, boot, node } = from;
        let last = self.acks.entry((id, to, key)).or_default();
        if last.boot != boot {
            *last = Acked {
                counter: if node { last.counter } else { 0 },
                times: 0,
                boot,
            };
        }
        if counter > last.counter {
            last.counter = counter;
            last.times = 0;
        }
        last.times += 1;
        if counter < last.counter || last.times > MAX_REPS {
            let newest = last.counter;
            self.broken.push(format!(
                "board {id}: frame {counter} of 0x{to:08x} acknowledged at {}, the newest is {newest}",
                clock(now)
            ));
        }
    }

    /// A frame goes out: no key may ever seal two different frames with one nonce.
    fn frame(&mut self, sender: Sender, now: u64, bytes: &[u8]) {
        let from = sender.id;
        let Ok((header, _)) = Header::parse(bytes) else {
            return self.broken.push(format!(
                "board {from}: a frame of another format at {}",
                clock(now)
            ));
        };
        // These are sealed under keys everybody knows, to find the errors of the air and no more
        // (docs/security-model.md). A keyed join is under the node's own.
        let public = match header.frame_type {
            FrameType::Beacon | FrameType::JoinConfirm => true,
            FrameType::JoinReq | FrameType::JoinResp => header.flags & flags::KEYED == 0,
            _ => false,
        };
        if public {
            return;
        }
        let Some((key, _, payload)) = self.open(bytes) else {
            return self.broken.push(format!(
                "board {from}: a frame under no known key at {}",
                clock(now)
            ));
        };
        let nonce = frame::nonce_for(header.src, header.counter, header.bulk_index.unwrap_or(0));
        if header.frame_type == FrameType::Ack
            && let Some(counter) = payload.first_chunk()
        {
            self.ack(sender, now, header.dest, key, u32::from_le_bytes(*counter));
        }
        let first = self.nonces.entry((key, nonce)).or_insert_with(|| bytes.to_vec());
        if first != bytes {
            self.broken.push(format!(
                "board {from}: nonce used twice, 0x{:08x} counter {} at {}",
                header.src,
                header.counter,
                clock(now)
            ));
        }
    }

    fn describe(&mut self, bytes: &[u8]) -> String {
        let Ok((h, len)) = Header::parse(bytes) else {
            return format!("sends {bytes:02x?}");
        };
        let content = match self.open(bytes) {
            Some((.., payload)) => format!("{payload:02x?}"),
            None => format!("{} bytes", bytes.len().saturating_sub(len + TAG_LEN)),
        };
        format!(
            "sends {:?} 0x{:08x} -> 0x{:08x} counter {} flags {:02x}: {content}",
            h.frame_type, h.src, h.dest, h.counter, h.flags
        )
    }
}

fn same_channel(a: u64, b: u64) -> bool {
    a.abs_diff(b) < 100_000
}

/// A time as in a log.
#[must_use]
pub fn clock(us: u64) -> String {
    format!("{}.{:06}", us / SECOND, us % SECOND)
}

fn understand(inner: &[u8], mgmt: &mut Vec<u8>, shell: &mut String) -> Result<Option<Heard>, String> {
    let (kind, _, payload) = decode_frame(inner).map_err(|e| format!("{e:?}"))?;
    let bad = |e: postcard::Error| format!("{kind:?}: {e}");
    let heard = match kind {
        MsgType::Hello => {
            let m: msg::Hello = postcard::from_bytes(payload).map_err(bad)?;
            Heard::Hello {
                name: m.firmware_name.to_owned(),
                session: m.session_id,
            }
        }
        MsgType::Log => {
            let m: msg::Log = postcard::from_bytes(payload).map_err(bad)?;
            Heard::Log {
                level: m.level,
                module: m.module.to_owned(),
                text: m.message.to_owned(),
            }
        }
        MsgType::Uplink => {
            let m: msg::Uplink = postcard::from_bytes(payload).map_err(bad)?;
            Heard::Uplink {
                node_addr: m.node_addr,
                counter: m.counter,
                data: m.data.to_vec(),
            }
        }
        MsgType::GatewayEvent => Heard::Gateway(postcard::from_bytes(payload).map_err(bad)?),
        MsgType::MgmtResponse => {
            let m: msg::MgmtResponse = postcard::from_bytes(payload).map_err(bad)?;
            if m.chunk == 0 {
                mgmt.clear();
            }
            mgmt.extend_from_slice(m.data);
            let Some(result) = m.end else {
                return Ok(None);
            };
            Heard::Mgmt {
                request: m.req_id,
                result,
                data: std::mem::take(mgmt),
            }
        }
        MsgType::ShellResponse => {
            let m: msg::ShellResponse = postcard::from_bytes(payload).map_err(bad)?;
            if m.chunk == 0 {
                shell.clear();
            }
            shell.push_str(m.text);
            let Some(result) = m.end else {
                return Ok(None);
            };
            Heard::Shell {
                command: m.cmd_id,
                result,
                text: std::mem::take(shell),
            }
        }
        MsgType::Dropped => {
            let m: msg::Dropped = postcard::from_bytes(payload).map_err(bad)?;
            Heard::Dropped(m.count)
        }
        _ => return Ok(None),
    };
    Ok(Some(heard))
}
