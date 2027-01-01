//! net_rogue: a hostile board for the bench. It has the same radio as every TOWER board and no key.
//!
//!   just flash example net_rogue
//!
//! What somebody in range can do without a key, one attack per command (`tower exec`), against the
//! gateway and the node it hears; `hil/tests/rogue.rs` runs them all and checks both victims
//! (docs/security-model.md has the claims, docs/test-strategy.md, layer 5, the plan):
//!
//! - `rogue listen`: forget what was recorded and record the next frames on the air, whoever they
//!   are for.
//! - `rogue replay`: send every recorded frame again, byte for byte, three times over.
//! - `rogue forge`: send variants of every recorded frame: bits flipped in the payload, the tag and
//!   the flags, higher counters, sender and receiver swapped, another type, cut short, padded.
//! - `rogue noise`: frames of random length and content, half of them with a header that parses.
//! - `rogue join 0x...`: pairing requests in the name of another node.
//! - `rogue ack on|off`: answer every confirmed frame heard with acknowledgements made up from
//!   its header.
//! - `rogue beacon 0x...`: one hop beacon (US 915) in the name of that gateway, on the channel where
//!   nodes look for it, of the highest session there is. Its key comes from the address.
//!
//! It keeps the band's duty cycle like every sender: an attack past the budget stops and says so.
//! Only for a bench of your own.

#![no_std]
#![no_main]

use core::fmt::Write;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer};
use log::{error, info, warn};
use tower::radio::ccm::{Ccm, TAG_LEN};
use tower::radio::duty::{DutyGovernor, frame_toa_ms};
use tower::radio::frame::{FORMAT, FrameType, HDR_LEN, Header, MAX_FRAME, flags, seal_frame};
use tower::radio::net::{ADDR_BROADCAST, JOIN_FRAME_KEY, gateway_network_key};
use tower::radio::{RadioError, RfConfig, Spirit1, config};
use tower::shell::{Args, Ctx, Entry, Outcome, R_BAD_ARG, R_OK};
use tower::{app, board, board::Board};
use tower_net::handshake::{REQ_LEN, VERSION};

#[derive(Clone, Copy)]
enum Order {
    Listen,
    Replay,
    Forge,
    Noise,
    Join(u32),
    Ack(bool),
    Beacon(u32),
}

/// From the shell's handler to the task that owns the radio. In a queue: an `ack off` replaced by the
/// order right after it left the rogue answering for good.
static ORDERS: Channel<CriticalSectionRawMutex, Order, 4> = Channel::new();

/// Four orders wait already.
const R_BUSY: u8 = 16;

fn order(order: Order) -> Outcome {
    Outcome::code(match ORDERS.try_send(order) {
        Ok(()) => R_OK,
        Err(_) => R_BUSY,
    })
}

/// An attack in the name of the board with the address given.
fn cmd_as(ctx: &mut Ctx<'_>, args: &[&str], attack: fn(u32) -> Order) -> Outcome {
    let addr = args.first().and_then(|a| a.strip_prefix("0x"));
    match addr.and_then(|a| u32::from_str_radix(a, 16).ok()) {
        Some(addr) => order(attack(addr)),
        None => {
            let _ = write!(ctx, "an address is missing: 0x...");
            Outcome::code(R_BAD_ARG)
        }
    }
}

fn cmd_ack(ctx: &mut Ctx<'_>, args: &[&str]) -> Outcome {
    match args {
        ["on"] => order(Order::Ack(true)),
        ["off"] => order(Order::Ack(false)),
        _ => {
            let _ = write!(ctx, "usage: rogue ack on|off");
            Outcome::code(R_BAD_ARG)
        }
    }
}

static COMMANDS: &[Entry] = &[Entry::menu(
    "rogue",
    &[
        Entry::cmd("listen", Args::None, |_, _| order(Order::Listen)),
        Entry::cmd("replay", Args::None, |_, _| order(Order::Replay)),
        Entry::cmd("forge", Args::None, |_, _| order(Order::Forge)),
        Entry::cmd("noise", Args::None, |_, _| order(Order::Noise)),
        Entry::cmd("join", Args::None, |ctx, args| cmd_as(ctx, args, Order::Join)),
        Entry::cmd("ack", Args::Values(&["on", "off"]), cmd_ack),
        Entry::cmd("beacon", Args::None, |ctx, args| cmd_as(ctx, args, Order::Beacon)),
    ],
)];

/// Frames kept: a set, its report and their acknowledgements, twice over, and some more.
const KEPT: usize = 12;
/// How many times a replay goes through the recording.
const ROUNDS: usize = 3;
const NOISE_FRAMES: usize = 100;
const JOIN_REQUESTS: usize = 5;
/// Between two frames of an attack: a receiver needs it to be back at listening, so that every
/// frame is one it has to deal with.
const GAP: Duration = Duration::from_millis(8);
const TX_TIMEOUT: Duration = Duration::from_millis(120);

/// A frame as it was on the air.
#[derive(Clone, Copy)]
struct Raw {
    len: usize,
    buf: [u8; MAX_FRAME],
}

impl Raw {
    const EMPTY: Raw = Raw {
        len: 0,
        buf: [0; MAX_FRAME],
    };

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

/// xorshift32: the forgeries need variety, not secrecy.
struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(4) {
            chunk.copy_from_slice(&self.next().to_le_bytes()[..chunk.len()]);
        }
    }
}

struct Rogue {
    radio: Spirit1,
    duty: DutyGovernor,
    ccm: Ccm,
    random: Random,
    /// Frames sent since the attack began, and whether the duty budget ended it.
    sent: u32,
    spent: bool,
}

impl Rogue {
    async fn send(&mut self, frame: &[u8]) {
        self.spent |= !self.duty.try_tx(frame_toa_ms(frame.len()));
        if self.spent {
            return;
        }
        match self.radio.tx(frame, false, TX_TIMEOUT).await {
            Ok(()) => self.sent += 1,
            Err(e) => warn!(target: "rogue", "not sent: {e}"),
        }
        Timer::after(GAP).await;
    }

    fn begin(&mut self) {
        (self.sent, self.spent) = (0, false);
    }

    fn report(&self, attack: &str) {
        let note = if self.spent {
            ", cut short by the duty cycle"
        } else {
            ""
        };
        info!(target: "rogue", "{attack}: done, {} frames sent{note}", self.sent);
    }

    async fn replay(&mut self, heard: &[Raw]) {
        self.begin();
        for _ in 0..ROUNDS {
            for raw in heard {
                self.send(raw.bytes()).await;
            }
        }
        self.report("replay");
    }

    /// Every variant keeps what it can of the frame, so that it fails as late as possible in the
    /// victim: on the tag, not on the first byte.
    async fn forge(&mut self, heard: &[Raw]) {
        self.begin();
        for raw in heard {
            let Ok((header, hlen)) = Header::parse(raw.bytes()) else {
                continue;
            };
            // The header changed, the sealed part as it was.
            let ahead = |by: u32| header.counter.saturating_add(by);
            let next_type = FrameType::from_u8((header.frame_type as u8 + 1) % 8).unwrap_or(FrameType::Data);
            for changed in [
                Header {
                    counter: ahead(1),
                    ..header
                },
                Header {
                    counter: ahead(1_000_000),
                    ..header
                },
                Header {
                    counter: u32::MAX,
                    ..header
                },
                Header {
                    src: header.dest,
                    dest: header.src,
                    ..header
                },
                Header {
                    flags: header.flags ^ flags::CONFIRMED,
                    ..header
                },
                Header {
                    // The bulk index is part of the layout, not of the type alone.
                    frame_type: if next_type.has_bulk_index() {
                        FrameType::Ack
                    } else {
                        next_type
                    },
                    ..header
                },
            ] {
                let mut forged = *raw;
                changed.encode(&mut forged.buf);
                self.send(forged.bytes()).await;
            }
            // One bit of the payload (of the tag, where there is none), then of the tag's end; then
            // a higher counter as well, the shape of a stolen report with a new value.
            for (at, by) in [(hlen, 0), (raw.len - 1, 0), (hlen, 1)] {
                let mut forged = *raw;
                forged.buf[at] ^= 1 << (self.random.next() % 8);
                Header {
                    counter: ahead(by),
                    ..header
                }
                .encode(&mut forged.buf);
                self.send(forged.bytes()).await;
            }
            // Cut and padded.
            let mut padded = *raw;
            padded.len = MAX_FRAME;
            for len in [raw.len - 1, hlen + TAG_LEN - 1, hlen, HDR_LEN - 1, 1] {
                self.send(&raw.buf[..len.min(raw.len)]).await;
            }
            self.send(padded.bytes()).await;
        }
        self.report("forge");
    }

    /// Random frames; every other one is a frame of `victim`'s network by its header.
    async fn noise(&mut self, heard: &[Raw]) {
        self.begin();
        for i in 0..NOISE_FRAMES {
            let mut raw = Raw::EMPTY;
            self.random.fill(&mut raw.buf);
            raw.len = 1 + self.random.next() as usize % MAX_FRAME;
            if i % 2 == 0
                && !heard.is_empty()
                && let Ok((header, _)) = Header::parse(heard[i / 2 % heard.len()].bytes())
            {
                raw.len = raw.len.max(HDR_LEN);
                raw.buf[0] = FORMAT << 5 | (self.random.next() as u8 % 8);
                raw.buf[2..6].copy_from_slice(&header.src.to_le_bytes());
                raw.buf[6..10].copy_from_slice(&header.dest.to_le_bytes());
            }
            self.send(raw.bytes()).await;
        }
        self.report("noise");
    }

    /// Pairing requests as `addr`, as a real joiner sends them: the framing key is public, and any
    /// 32 bytes are an X25519 public key.
    async fn join(&mut self, addr: u32) {
        self.begin();
        for _ in 0..JOIN_REQUESTS {
            let mut request = [0u8; REQ_LEN];
            self.random.fill(&mut request);
            request[0] = VERSION;
            let header = Header {
                frame_type: FrameType::JoinReq,
                flags: 0,
                src: addr,
                dest: 0,
                counter: self.random.next(),
                bulk_index: None,
            };
            let mut out = [0u8; MAX_FRAME];
            if let Ok(len) = seal_frame(&mut self.ccm, &JOIN_FRAME_KEY, &header, &request, &mut out) {
                self.send(&out[..len]).await;
            }
            // The gateway listens for requests between two answers of up to 3.4 s each.
            Timer::after(Duration::from_millis(700)).await;
        }
        self.report("join");
    }

    /// One beacon as `gateway` would send it on the rendezvous channel, far ahead of any real one.
    async fn beacon(&mut self, gateway: u32) {
        self.begin();
        // The session, the hop cycle, the slot in it (`tower::radio::net`, `BEACON_PL_LEN`).
        let mut payload = [0u8; 9];
        payload[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        payload[4..8].copy_from_slice(&1_000_000u32.to_le_bytes());
        let header = Header {
            frame_type: FrameType::Beacon,
            flags: 0,
            src: gateway,
            dest: ADDR_BROADCAST,
            counter: self.random.next(),
            bulk_index: None,
        };
        let (key, mut out) = (gateway_network_key(gateway), [0u8; MAX_FRAME]);
        let carrier = config::fhss_freq_hz(config::FHSS_RENDEZVOUS_CH);
        if let Ok(len) = seal_frame(&mut self.ccm, &key, &header, &payload, &mut out)
            && config::set_freq_hz(&mut self.radio, carrier).await.is_ok()
        {
            self.send(&out[..len]).await;
        }
        // Back to where the other attacks are.
        if let Err(e) = config::apply(&mut self.radio, &HOME).await {
            warn!(target: "rogue", "radio: {e}");
        }
        self.report("beacon");
    }

    /// Three acknowledgements of `heard` under a key of our own, one after another: the first is on
    /// the air before the real one could be.
    async fn acknowledge(&mut self, heard: &Header) {
        let mut key = [0u8; 16];
        self.random.fill(&mut key);
        for _ in 0..3 {
            let header = Header {
                frame_type: FrameType::Ack,
                flags: 0,
                src: heard.dest,
                dest: heard.src,
                counter: self.random.next(),
                bulk_index: None,
            };
            // The counter it acknowledges, a signal strength and no flags (`Net::send_ack`).
            let mut payload = [0u8; 6];
            payload[..4].copy_from_slice(&heard.counter.to_le_bytes());
            let mut out = [0u8; MAX_FRAME];
            if let Ok(len) = seal_frame(&mut self.ccm, &key, &header, &payload, &mut out) {
                self.send(&out[..len]).await;
            }
        }
    }
}

/// Where the rogue listens and attacks: the products' channel on EU 868.
const HOME: RfConfig = RfConfig {
    band: config::Band::DEFAULT,
    channel: 0,
};

async fn run(b: Board) {
    let mut radio = Spirit1::new(
        b.radio_spi,
        b.radio_sck,
        b.radio_mosi,
        b.radio_miso,
        b.radio_cs,
        b.radio_sdn,
        b.radio_irq,
    );
    let ready = async {
        radio.exit_shutdown().await?;
        radio.read_device_id()?;
        config::apply(&mut radio, &HOME).await
    };
    if let Err(e) = ready.await {
        error!(target: "rogue", "radio init failed: {e}");
        return;
    }
    let mut seed = [0u8; 4];
    board::trng_fill(&mut seed);
    let mut rogue = Rogue {
        radio,
        duty: DutyGovernor::eu(),
        ccm: Ccm::new(),
        random: Random(u32::from_le_bytes(seed) | 1),
        sent: 0,
        spent: false,
    };
    let mut heard = [Raw::EMPTY; KEPT];
    let mut kept = 0;
    let (mut recording, mut answering) = (false, false);
    info!(target: "rogue", "ready");
    loop {
        if let Ok(order) = ORDERS.try_receive() {
            // Its own attacks and the victims' answers to them are not worth recording.
            recording = matches!(order, Order::Listen);
            match order {
                Order::Listen => {
                    kept = 0;
                    info!(target: "rogue", "listening");
                }
                Order::Replay => rogue.replay(&heard[..kept]).await,
                Order::Forge => rogue.forge(&heard[..kept]).await,
                Order::Noise => rogue.noise(&heard[..kept]).await,
                Order::Join(addr) => rogue.join(addr).await,
                Order::Beacon(addr) => rogue.beacon(addr).await,
                Order::Ack(on) => {
                    answering = on;
                    info!(target: "rogue", "forged acknowledgements {}", if on { "on" } else { "off" });
                }
            }
        }
        let mut raw = Raw::EMPTY;
        match rogue.radio.rx(&mut raw.buf, Duration::from_millis(100)).await {
            Ok((len, _)) => raw.len = len,
            Err(RadioError::Timeout) => continue,
            Err(_) => {
                Timer::after(Duration::from_millis(1)).await;
                continue;
            }
        }
        let Ok((header, _)) = Header::parse(raw.bytes()) else {
            continue;
        };
        if answering && header.frame_type == FrameType::Data && header.flags & flags::CONFIRMED != 0 {
            rogue.begin();
            rogue.acknowledge(&header).await;
            rogue.report("ack");
        }
        if recording && kept < KEPT {
            heard[kept] = raw;
            kept += 1;
            info!(
                target: "rogue",
                "recorded {kept}: {:?} from 0x{:08x} to 0x{:08x}, counter {}, {} bytes",
                header.frame_type, header.src, header.dest, header.counter, raw.len
            );
        }
    }
}

app!(run, commands: COMMANDS);
