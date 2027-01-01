//! The taf runtime: one loop that owns the radio for a standard TOWER app.
//!
//! Ported from the `radio_push_button` product app (2026-11-09), whose design notes it keeps: the
//! provisional pairing key and its commit round, the shell-epoch dedup of remote commands, the
//! uplink backoff, the US 915 hop-schedule handling. What was the button app's own (its events,
//! its sensors) is the app's task now; everything else is here, the same for every app.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use embassy_futures::select::{Either4, select4};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_time::{Duration, Instant, Timer};
use log::{info, warn};
use tower_net::handshake::{PUBLIC_LEN, Purpose, Role};
use tower_net::renewal::{self, Message};
use tower_protocol::mgmt::{self, DeviceInfo, DeviceRole, Joined, MgmtOp, ProvisionAck};
use tower_protocol::msg::MgmtRequest;
use tower_protocol::props::{self, Access, Class, Kind};
use tower_protocol::radio::{
    MAX_RADIO_PAYLOAD, MAX_REPORT, NodeCmd, NodeInfo, NodeMsg, NodeShellChunk, RADIO_SHELL_CHUNK,
    RADIO_TABLE_CHUNK, RADIO_TAG, decode_node_cmd, encode_node_msg,
};
use tower_protocol::table::{fingerprint, mark};
use tower_protocol::{MsgType, decode_frame};

use super::{Base, INBOX, PAIR_REQUEST, PAIRING, Pairing, SET_OPEN, WAKE};
use crate::board::UniqueId;
use crate::outlined::Outlined;
use crate::radio::Spirit1;
use crate::radio::config::{self, Band};
use crate::radio::frame::flags;
use crate::radio::net::{
    Access as NetAccess, COMMIT_SETTLE_MS, CommitStep, FhssConfig, FhssRole, FhssState, Net, NetConfig,
    PAIRING_WINDOW, PairedPeer, Received, RetrySpread, SendResult, commit_step, gateway_network_key,
    is_reserved_addr, key_agreement, peer_addr_valid, trng_ephemeral,
};
use crate::shell::{self, Setting};
use crate::storage::{self, APP_NODE_PROVISION, NS_APP, NS_SHELL, Nv};
use crate::{button, console, led, watchdog};

/// The provision record in `NS_APP` (postcard): the gateway, its link key, band and channel. The
/// node's own address is the shell's `addr` setting.
const KEY_PROVISION: u8 = APP_NODE_PROVISION;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
struct Provisioned {
    gw_addr: u32,
    key: [u8; 16],
    band: u8,
    channel: u8,
}

/// The pairing in the store.
fn stored_pairing(kv: Nv) -> Option<Provisioned> {
    kv.scope(NS_APP).get::<Provisioned>(KEY_PROVISION).ok().flatten()
}

/// The gateway of the pairing in the store, for a `node status` that comes before [`start`].
pub(super) fn stored_gateway(kv: Nv) -> Option<u32> {
    stored_pairing(kv).map(|p| p.gw_addr)
}

static LED_CH: led::LedChannel = led::LedChannel::new();
static BTN_CH: button::ButtonChannel = button::ButtonChannel::new();
/// Double-blink background: not paired with any gateway yet.
static UNPROVISIONED: led::Pattern = &[
    led::Step::on(60),
    led::Step::off(120),
    led::Step::on(60),
    led::Step::off(1760),
];
/// Fast blink while an OTA join runs.
static JOINING: led::Pattern = &[led::Step::on(100), led::Step::off(150)];
/// Slow blink: the radio failed to start.
static RADIO_FAILED: led::Pattern = &[led::Step::on(500), led::Step::off(500)];
/// How long the unpaired double-blink runs (it costs LED current on a node that may sit unpaired
/// for months); a press or a cable request shows it again.
const UNPAIRED_CUE: Duration = Duration::from_secs(180);
/// Post-uplink receive window when the gateway's ACK advertises a queued downlink: the gateway
/// transmits ~20 ms after the uplink with one retry (~450 ms worst); 1 s covers it.
const DOWNLINK_WINDOW: Duration = Duration::from_secs(1);
/// How long a pairing node asks on one channel before it tries the next ([`Node::join`]): three
/// requests, 0.6 s apart, after the 0.2 s its key pair takes.
const JOIN_SLICE: Duration = Duration::from_millis(1_800);
/// Remote-shell reply chunks go up with extra reps: the gateway may be busy retrying a downlink, and
/// another node may be answering the same question at the same moment. Simulated, two such answers of
/// five chunks each on EU 868: with 5 reps one answer in 80 was cut short, with 8 none of 400.
const CHUNK_REPS: u8 = 8;
/// How long the node waits for the gateway's DONE in a key renewal: the gateway's key agreement
/// (0.2 s), two EEPROM writes, and the frame with its repeats, on US 915 one per hop slot. A longer
/// wait (its store compacts, 5 s at worst) is not worth the receive current: the gateway asks again.
const RENEWAL_DONE_WAIT: Duration = Duration::from_secs(3);
/// Reps of an event or report uplink (the gesture events of the button app used 5; 3 is enough
/// for the rest, and costs less airtime).
const UPLINK_REPS: u8 = 3;
/// The pairing hold (docs/firmware/taf.md, D35): on a node that is not paired, or whose gateway did
/// not answer its last uplink, a press held this long starts OTA pairing, at any time and whenever
/// it is released. (A node whose gateway answers ignores it: the button is the app's.)
const PAIR_HOLD: Duration = Duration::from_secs(5);
/// How long the LED stays on when a pairing succeeded.
const PAIRED_FLASH_MS: u32 = 2000;
/// The power-up gesture of a paired node (docs/firmware/taf.md): the LED flashes once when the
/// runtime is up, and a press within `GESTURE_START` of it starts the gesture, whose stages are
/// `GESTURE_STAGE` long: held 5 s the LED blinks (released within 10 s: OTA pairing), at 15 s it
/// blinks fast (released: nothing), at 20 s it goes off (released within 5 s: factory reset), at
/// 25 s the button counts as stuck. It cannot start *during* power-up: the button is the BOOT
/// button, and BOOT0 high at reset starts the ROM bootloader instead.
const GESTURE_START: Duration = Duration::from_secs(3);
const GESTURE_STAGE: Duration = Duration::from_secs(5);
const BOOT_FLASH_MS: u32 = 200;
/// The gesture's first blink (released now: pairing) and its second (factory reset next).
static GESTURE_PAIR: led::Pattern = &[led::Step::on(250), led::Step::off(250)];
static GESTURE_RESET: led::Pattern = &[led::Step::on(50), led::Step::off(50)];
/// A listening node begins its first round after a start (the `Info`, everything it reports) at a
/// random moment within this time, on US 915 after it found the hop schedule: when the mains comes
/// back, every one of them is ready at the same moment, and on US 915 they all send right after the
/// same beacon. What is lost all the same goes again ([`tower_radio::repeat_after_ms`]).
const ROUND_SPREAD_MS: u32 = 3_000;
/// Unacknowledged uplinks in a row after which the node hints that its gateway may have forgotten
/// it (once per streak).
const UNACKED_HINT: u8 = 8;
/// And after which the node takes it that no gateway is there, and keeps its retries close together
/// ([`Node::uplink`]).
const UNACKED_QUICK: u8 = 2;
static UNACKED: AtomicU8 = AtomicU8::new(0);

/// How many uplinks in a row the gateway has not acknowledged (`node status`).
pub(super) fn unanswered() -> u8 {
    UNACKED.load(Ordering::Relaxed)
}
/// This node's kind is a listening one: for [`radio_send`], which holds no `Node`.
static LISTENING: AtomicBool = AtomicBool::new(false);
/// A listening node's receive slice: the longest a local event (a button, a report, the cable)
/// waits for the radio loop. A receive is never cancelled mid-frame (that loses the frame: the
/// replay lane has advanced), so the loop polls everything else between slices. (On US 915 the
/// slices are cut by the hop slot's plan, `tower_net::slot`: about as long, up to 80 ms for the
/// one over the gateway's send time, and placed in the slot.)
const LISTEN_SLICE: Duration = Duration::from_millis(50);
/// Hop-slot ticks one send may spend scanning for the schedule (US 915): ~28 s, a hop cycle (in which
/// the gateway passes the rendezvous channel once) and some.
const FHSS_SCAN_TICKS: u16 = 80;
/// A button down for this long is no click but a hold, and a scan ends at its next tick (350 ms): the
/// pairing hold needs the loop back when it is over (5 s). Counted from the press, not from the scan's
/// start: with clicks waiting, each one's scan would take a second of the hold, and the last one its end.
const FHSS_SCAN_HELD: Duration = Duration::from_secs(1);
/// Slots in a row a send may miss the beacon before it gives up, or, on a sleeping node, takes it that
/// the gateway restarted meanwhile and has another schedule.
const FHSS_MISSED_BEACONS: u8 = 8;
/// A hopping node re-anchors this long after its last beacon with nothing to send.
const FHSS_RESYNC: Duration = Duration::from_secs(900);

/// A node's peer table: its gateway, and a new one during a re-pair (the old pairing stays in force
/// until the new one commits). The full table (16) is a gateway's: 448 B of RAM a node never uses.
const NODE_PEERS: usize = 2;

/// What a held button is on its way to.
#[derive(Clone, Copy)]
enum Held {
    /// The pairing hold: an ordinary press (its events are the app's too) that pairs after
    /// [`PAIR_HOLD`] if the node may.
    Pair,
    /// The power-up gesture, and the stage whose LED it shows (the next one is due a stage after
    /// that: computing it from the elapsed time alone would move it past every wake that should act
    /// on it).
    PowerUp(u8),
}

/// How the node's half of a key renewal ended ([`Node::agree_key`]).
enum Agreed {
    Key([u8; 16]),
    /// An ordinary downlink of this length came instead: the gateway closed the exchange.
    Downlink(usize),
    No,
}

/// Everything the loop carries.
struct Node {
    net: Net<NODE_PEERS>,
    btn: Option<button::Button>,
    led: led::Led,
    kind: &'static Kind,
    /// The app's property table as the host reads it (`tower_protocol::table`), and its fingerprint.
    table: &'static [u8],
    fingerprint: u32,
    /// What every value carries of the fingerprint.
    mark: u16,
    kv: Nv,
    addr: u32,
    band: Band,
    channel: u8,
    provision: Option<Provisioned>,
    /// Consecutive undelivered uplinks: the heartbeat backs off on them.
    misses: u8,
    /// How often the round (the `Info`, everything the node reports) was put on again since the
    /// last one that arrived whole ([`repeat_round`](Self::repeat_round)).
    repeats: u8,
    /// After an undelivered uplink, periodic reports wait until then: `report-period` doubled per
    /// miss in a row, at most the heartbeat (an undelivered value stays due, so without this every
    /// new sample would retry it, a confirmed uplink a period forever for a gateway that is gone).
    reports_after: Instant,
    next_heartbeat: Instant,
    cue_until: Option<Instant>,
    /// The power-up gesture: a press may start it until then.
    gesture_open: Instant,
    /// The press being held, since when, and what it is on its way to.
    gesture: Option<(Instant, Held)>,
    /// Held through the whole gesture: stuck, ignored until it is released.
    stuck: bool,
    /// A short gesture press ended: the button driver's `Click` right after its `Release` is the
    /// gesture's too, not an event.
    gesture_click: bool,
    /// The gestures since boot (press, release, click, hold), for the log.
    presses: [u32; 4],
    resync_after: Instant,
    /// Running counts of the app's events since boot, by id.
    counts: heapless::Vec<(u8, u32), { super::EVENT_IDS }>,
    /// A `Describe` asked for the `Info` and a full report (sent by the loop, not from inside the
    /// downlink window that received it).
    describe_due: bool,
    /// The host asked for the property table: the next piece begins here. A piece per turn of the loop,
    /// after everything else there is to send.
    table_due: Option<u16>,
    /// The full report an `Info` was followed by waits for the downlinks its ACK announced.
    report_due: bool,
    /// The last uplink's ACK said a downlink waits: the loop opens the receive window as soon as
    /// the uplink returns (the gateway sends ~20 ms after its ACK), and senders stop until then. A
    /// window served from inside the uplink stacked the remote shell's future on top of every
    /// sender's (RAM: the runtime's future is the app's largest static). A listening node takes it
    /// the same way, in its next receive slice ([`listen_slice`](Self::listen_slice)).
    downlink_due: bool,
    /// A listening node on US 915: its loop holds the gateway's hop schedule (as last logged).
    locked: bool,
    /// The gateway asked for a key renewal: its public key. Run at the loop's top level (RAM, as
    /// below).
    renewal_due: Option<[u8; PUBLIC_LEN]>,
    /// An OTA pairing to run from the loop: its window, and the cable request (`JoinOpen`) waiting
    /// for its outcome. Run at the loop's top level, not inside whatever asked for it (RAM, as for
    /// [`downlink_due`](Self::downlink_due)).
    pair_due: Option<(Duration, Option<u16>)>,
}

/// Run the node: never returns. Call it last from the app's `run`, after spawning the app's own
/// task(s); see the module docs.
pub async fn run(base: Base, kind: &'static Kind, settings: &'static [Setting], table: &'static [u8]) -> ! {
    // Built in its own future: a local `Net` moved into the `Node` here would keep its storage for
    // the life of the loop below (measured: 1 KB of this app's RAM twice).
    // Polled in a stack frame of its own, too: what the start needs on the stack (the radio's
    // bring-up, the store's reads) would otherwise be room the loop's frame keeps for good, under
    // everything the node ever does (measured in `radio_control`: 3.5 KB, not 2.1 KB).
    // And written where it stays, as a returned `Node` would pass through this frame.
    let mut place = None;
    Outlined(start(&mut place, base, kind, settings, table)).await;
    let Some(node) = &mut place else { unreachable!() };
    if kind.class == Class::Listening {
        node.listen().await
    } else {
        node.sleep_loop().await
    }
}

/// Bring the node up: watchdog, LED, button, radio, the provisioned gateway.
async fn start(
    place: &mut Option<Node>,
    base: Base,
    kind: &'static Kind,
    settings: &'static [Setting],
    table: &'static [u8],
) {
    // A wedged unit resets itself instead of dying in the field (26 s: the longest nominal
    // timeout, so the feeder's wakes stay rare on a battery node).
    watchdog::enable(base.iwdg, base.spawner, Duration::from_secs(26));
    let led = led::init(
        base.spawner,
        Output::new(base.led, Level::Low, Speed::Low),
        &LED_CH,
        led::Polarity::ActiveHigh,
    );
    let kv = base.kv;
    let addr = shell::radio_addr(kv);
    super::init_shared(kind, settings, kv, led, addr);
    base.spawner
        .spawn(super::sensors::task(base.accel_int, base.i2c).unwrap());
    super::NO_BUTTON.store(base.button.is_none(), Ordering::Relaxed);
    let btn = base.button.map(|pin| {
        let hold = super::param(props::common::HOLD_TIME).clamp(100, 10_000) as u64;
        let click = super::param(props::common::CLICK_TIMEOUT).clamp(50, 5000) as u64;
        let config = button::Config {
            hold_time: Duration::from_millis(hold),
            click_timeout: Duration::from_millis(click),
            debounce_press: Duration::from_millis(30),
            debounce_release: Duration::from_millis(30),
            ..button::Config::default()
        };
        button::init_exti(base.spawner, pin, button::Polarity::ActiveHigh, config, &BTN_CH)
    });

    let mut provision = stored_pairing(kv);
    // Before the radio starts, which takes a moment: a `node status` right after the boot asks.
    super::GATEWAY.store(provision.map_or(0, |p| p.gw_addr), Ordering::Relaxed);
    let (band, channel) = match provision {
        Some(p) => (
            if p.band == mgmt::BAND_US915 {
                Band::Us915
            } else {
                Band::Eu868
            },
            p.channel,
        ),
        None => (
            if super::param(props::common::BAND) == 1 {
                Band::Us915
            } else {
                Band::Eu868
            },
            0,
        ),
    };
    let r = base.radio;
    let radio = Spirit1::new(r.spi, r.sck, r.mosi, r.miso, r.cs, r.sdn, r.irq);
    let net = Net::<NODE_PEERS>::with_peers(
        radio,
        kv,
        NetConfig {
            addr,
            // Not a link key: the node runs registered peers only, so the default key never seals
            // or opens anything (see `set_default_lane` below).
            key: [0u8; 16],
            band,
            channel,
            // A stored key (this node's, or a registry from the board's time as a gateway) means
            // this store held a TX watermark: fail closed if it is gone.
            keys_stored: storage::radio_keys_stored(kv),
        },
    )
    .await;
    let mut net = match net {
        Ok(n) => n,
        Err(e) => {
            log::error!(target: "node", "radio init failed ({e}), running without radio");
            led.set_background(Some(RADIO_FAILED));
            loop {
                Timer::after_secs(3600).await;
            }
        }
    };
    net.set_default_lane(false);
    let listening = kind.class == Class::Listening;
    LISTENING.store(listening, Ordering::Relaxed);
    // Persist the gateway's lane on every accepted downlink, both classes. A lane that lags (the
    // gateway's period of 32) lets recorded downlinks replay into a rebooted node, and a recorded
    // `system reboot` would then reboot it again after every reboot, a loop (the remote-shell dedup
    // is RAM only). The wear is one small record per command: a relay switched a thousand times a
    // day compacts the store about ten times a day (docs/security-model.md, docs/firmware/storage.md).
    net.set_lane_persist_period(1);
    // A key this node had before may still be in the store: the power went right after a renewal or a
    // pairing.
    kv.erase_old_link_keys();
    if let Some(p) = provision
        && !net.add_peer(p.gw_addr, &p.key)
    {
        log::error!(
            target: "node",
            "gateway 0x{:08x} is not a valid peer of 0x{:08x}, radio off: fix addr or re-pair",
            p.gw_addr,
            addr
        );
        provision = None;
    }
    // US 915, both classes: every frame after the pairing goes out on the gateway's hop schedule
    // (FCC §15.247; one fixed channel at full power is not allowed there outside the bench,
    // docs/firmware/radio.md). A sleeping node finds the schedule with its first send, a listening
    // one in its loop, where it then stays on it. Unpaired, a node transmits nothing but its
    // pairing requests (at low power on the rendezvous carrier, see `pair`).
    if let Some(p) = provision
        && band == Band::Us915
    {
        start_hopping(&mut net, p.gw_addr).await;
    }
    if !listening {
        let _ = net.sleep().await;
    }

    let node = place.insert(Node {
        net,
        btn,
        led,
        kind,
        table,
        fingerprint: fingerprint(table),
        mark: mark(fingerprint(table)),
        kv,
        addr,
        band,
        channel,
        provision,
        misses: 0,
        repeats: 0,
        reports_after: Instant::MIN,
        next_heartbeat: Instant::now(),
        cue_until: None,
        gesture_open: Instant::MIN,
        gesture: None,
        stuck: false,
        gesture_click: false,
        presses: [0; 4],
        resync_after: Instant::MIN,
        counts: heapless::Vec::new(),
        describe_due: false,
        table_due: None,
        report_due: false,
        downlink_due: false,
        locked: false,
        renewal_due: None,
        pair_due: None,
    });
    node.paired_changed();
    match node.provision {
        Some(p) => info!(target: "node", "0x{:08x} paired with gateway 0x{:08x}", addr, p.gw_addr),
        None => {
            info!(target: "node", "0x{:08x} not paired: hold the button 5 s (or `node pair`)", addr);
            node.show_unpaired();
        }
    }
    // The runtime is up: one flash, and the power-up gesture may start (a press already held when
    // the runtime came up starts it too).
    node.led.flash(BOOT_FLASH_MS);
    node.gesture_open = Instant::now() + GESTURE_START;
    if node.btn.is_some_and(|b| b.is_pressed()) {
        node.on_press();
    }
}

impl Node {
    fn gw(&self) -> Option<u32> {
        self.provision.map(|p| p.gw_addr)
    }

    fn paired_changed(&mut self) {
        super::GATEWAY.store(self.gw().unwrap_or(0), Ordering::Relaxed);
    }

    fn show_unpaired(&mut self) {
        self.led.set_background(Some(UNPROVISIONED));
        self.cue_until = Some(Instant::now() + UNPAIRED_CUE);
    }

    fn heartbeat_period(&self) -> Duration {
        Duration::from_secs(super::param(props::common::HEARTBEAT).clamp(60, 86_400) as u64)
    }

    /// The sleeping node's loop: the button, the timers, the app's reports and events, the cable.
    async fn sleep_loop(&mut self) -> ! {
        loop {
            let gesture_due = self.gesture_due();
            let resync_due = self
                .net
                .fhss_since_beacon()
                .filter(|_| self.net.access() == NetAccess::Fhss)
                .map(|since| {
                    let rest = FHSS_RESYNC.checked_sub(since).unwrap_or(Duration::from_ticks(0));
                    (Instant::now() + rest).max(self.resync_after)
                });
            let due = self
                .next_heartbeat
                .min(gesture_due.unwrap_or(Instant::MAX))
                .min(self.cue_until.unwrap_or(Instant::MAX))
                .min(resync_due.unwrap_or(Instant::MAX));
            let btn = self.btn;
            let press = async {
                match btn {
                    Some(b) => b.next_event().await,
                    None => core::future::pending().await,
                }
            };
            match select4(press, Timer::at(due), WAKE.wait(), console::mgmt_next()).await {
                Either4::First(ev) => self.on_button(ev).await,
                Either4::Second(()) => {
                    if resync_due.is_some_and(|t| Instant::now() >= t) && !fhss_resync(&mut self.net).await {
                        self.resync_after = Instant::now() + Duration::from_secs(60);
                    }
                    self.on_timer().await;
                }
                Either4::Third(()) => self.on_wake().await,
                Either4::Fourth(frame) => {
                    let cable = Cable::parse(&frame);
                    self.on_cable(cable).await;
                }
            }
            loop {
                self.serve_downlinks().await;
                if self.renewal_due.is_none() {
                    break;
                }
                let mut data = [0u8; MAX_RADIO_PAYLOAD];
                if let Some(n) = self.run_renewal(&mut data).await {
                    self.on_downlink(&data[..n]).await;
                    self.downlink_due = true; // whatever else waits, and then the radio sleeps
                }
            }
            self.run_pairing().await;
        }
    }

    /// The listening node's loop: receive slices, never cancelled; everything else between them.
    async fn listen(&mut self) -> ! {
        self.spread_round();
        loop {
            {
                let mut data = [0u8; MAX_RADIO_PAYLOAD];
                // The received frame lives only in this `match`, so its scope ends before the
                // `on_downlink` await. Kept in scope there (even after a `drop`: a future keeps a
                // local's bytes until its scope ends), it would sit in this future's state for as
                // long as the downlink takes (a remote shell command streams its output), and that
                // path sizes `run`'s future, the main task of every taf app (T32: 92 B).
                let mut n = match self.listen_slice().await {
                    Some(rx) if Some(rx.src) == self.gw() && rx.renewal => {
                        self.on_renewal(rx.data());
                        None
                    }
                    Some(rx) if Some(rx.src) == self.gw() => {
                        let n = rx.data().len().min(MAX_RADIO_PAYLOAD);
                        data[..n].copy_from_slice(&rx.data()[..n]);
                        Some(n)
                    }
                    _ => None,
                };
                // A downlink in `data` goes first: it was acknowledged, and the renewal can wait.
                if n.is_none() && self.renewal_due.is_some() {
                    n = self.run_renewal(&mut data).await;
                }
                if let Some(n) = n {
                    self.on_downlink(&data[..n]).await;
                }
            }
            if let Some(ev) = self.btn.and_then(|b| b.try_event()) {
                self.on_button(ev).await;
            }
            // The timers before the app's reports, as in the sleeping loop: at boot the `Info` goes
            // first and the app's first values ride in its full report. A `Report` ahead of the
            // `Info` would make a host that does not know the kind yet ask for a `Describe`, and
            // then answer two `Info`s (two time syncs, two full reports).
            let now = Instant::now();
            if now >= self.next_heartbeat
                || self.gesture_due().is_some_and(|t| now >= t)
                || self.cue_until.is_some_and(|t| now >= t)
            {
                self.on_timer().await;
            }
            // (Not while an ACK's announced downlink is awaited: the next slice takes it first.)
            if WAKE.signaled() && !self.downlink_due {
                WAKE.reset();
                self.on_wake().await;
            }
            if let Some(frame) = console::mgmt_try_next() {
                let cable = Cable::parse(&frame);
                self.on_cable(cable).await;
            }
            self.run_pairing().await;
        }
    }

    /// One receive slice of the listening loop. On EU 868 the node stays on its channel. On US
    /// 915 it stays on its gateway's hop schedule (FCC §15.247: no fixed channel there): the
    /// slice is on the current slot's channel, and when the slot is over the node hops with the
    /// gateway and re-aligns on its beacon (`Net::fhss_node_listen`; the slices' ends are placed
    /// away from the time the gateway sends at, `tower_net::slot`).
    ///
    /// When the last uplink's ACK announced a downlink, the slice lasts until that has come, at most
    /// [`DOWNLINK_WINDOW`] or, hopping, to the end of the slot's listening (the gateway sends it
    /// there, once, and the next uplink would hop away). An uplink sent instead, such as the full
    /// report right after the `Info` of a start, met the downlink on the air: both were lost, neither
    /// end hears anything while it waits to repeat, and the gateway then paused for 2 s and more
    /// (T70: a command after a start took 5 to 8 s).
    async fn listen_slice(&mut self) -> Option<Received> {
        // Taken on either band: the flag also holds the loop's senders back, and must not outlive
        // the slice that serves it.
        let hold = core::mem::take(&mut self.downlink_due);
        if self.net.access() != NetAccess::Fhss {
            let until = Instant::now() + if hold { DOWNLINK_WINDOW } else { LISTEN_SLICE };
            loop {
                let rx = self
                    .net
                    .recv(until.saturating_duration_since(Instant::now()))
                    .await;
                // While it holds, a frame that is not ours does not end the slice early.
                if rx.is_some() || !hold || Instant::now() >= until {
                    return rx;
                }
            }
        }
        let rx = self.net.fhss_node_listen(hold).await;
        let locked = self.net.fhss_state() == FhssState::Synced;
        if locked != self.locked {
            self.locked = locked;
            // One call for both lines (flash: this code is in every taf app).
            let (level, state) = if locked {
                (log::Level::Info, "locked")
            } else {
                (log::Level::Warn, "lost, scanning")
            };
            log::log!(target: "node", level, "hop schedule {}", state);
            if locked {
                // The gateway is on the air: what waited for the schedule goes up now
                // (`radio_ready`), without the backoff an uplink lost on the way out earned,
                // and a round lost there with it.
                self.note(true);
                if self.repeats > 0 || Instant::now() >= self.next_heartbeat {
                    self.spread_round();
                }
                WAKE.signal(());
            }
        }
        rx
    }

    /// Whether an uplink can go out now. A listening node on US 915 holds its uplinks while it
    /// has no hop schedule: its loop is what looks for it, a slice at a time, and a send that
    /// scanned for it instead would keep the loop (the button, the cable) waiting for up to a
    /// hop cycle. What is due stays due and goes up once the node locked.
    fn radio_ready(&self) -> bool {
        self.kind.class != Class::Listening
            || self.net.access() != NetAccess::Fhss
            || self.net.fhss_state() == FhssState::Synced
    }

    async fn on_button(&mut self, ev: button::Event) {
        if self.stuck {
            // Held through the whole gesture: nothing until it is released.
            self.stuck = ev != button::Event::Release;
            return;
        }
        if core::mem::take(&mut self.gesture_click) && ev == button::Event::Click {
            return;
        }
        if ev == button::Event::Press && !self.in_power_up_gesture() {
            self.on_press();
        }
        if self.in_power_up_gesture() {
            // The gesture's own press, hold and release are not events.
            if ev == button::Event::Release {
                self.end_gesture().await;
            }
            return;
        }
        if ev == button::Event::Release {
            // Let go before the pairing hold was over.
            self.gesture = None;
        }
        if self.provision.is_none() {
            // Someone is at the node: show the unpaired cue again.
            self.show_unpaired();
        } else {
            // Someone is at the node.
            self.end_backoff();
        }
        super::button_event(ev, &mut self.presses);
        let _ = super::BUTTON.try_send(ev);
    }

    // ---- the pairing hold and the power-up gesture ----------------------------------------------

    fn in_power_up_gesture(&self) -> bool {
        matches!(self.gesture, Some((_, Held::PowerUp(_))))
    }

    /// A press begins: the power-up gesture on a paired node that just started, the pairing hold
    /// otherwise (whether the node may pair is asked when the hold is over).
    fn on_press(&mut self) {
        let now = Instant::now();
        if self.provision.is_some() && now < self.gesture_open {
            self.gesture = Some((now, Held::PowerUp(0)));
            self.cue_until = None;
            self.led.set_background(None);
        } else {
            // From the press itself: a send that looks for the hop schedule (US 915) keeps the loop, and
            // the news of it, for another second.
            let held = self.btn.and_then(|b| b.pressed_for()).unwrap_or_default();
            self.gesture = Some((now.checked_sub(held).unwrap_or(now), Held::Pair));
        }
    }

    /// Whether the pairing hold pairs: not paired, or the gateway did not answer the last uplink (it
    /// forgot this node, or is gone; the `hold` event of the very press asks it, 1 s in), or, on
    /// US 915, a listening node finds no hop schedule. The pairing in force stays unless a new one
    /// commits, so a gateway that was only out of reach for a moment costs nothing.
    fn may_pair(&self) -> bool {
        self.provision.is_none() || UNACKED.load(Ordering::Relaxed) > 0 || !self.radio_ready()
    }

    /// The gesture's stage: whole `GESTURE_STAGE`s held so far.
    fn gesture_stage(&self) -> Option<u64> {
        self.gesture
            .map(|(t, _)| t.elapsed().as_millis() / GESTURE_STAGE.as_millis())
    }

    /// When the held gesture's next stage is due (after the one its LED shows).
    fn gesture_due(&self) -> Option<Instant> {
        let (t, held) = self.gesture?;
        Some(match held {
            Held::Pair => t + PAIR_HOLD,
            Held::PowerUp(shown) => t + GESTURE_STAGE * (u32::from(shown) + 1),
        })
    }

    /// The pairing hold is over, or the held power-up gesture entered a stage: its LED, or the
    /// stuck verdict.
    fn gesture_tick(&mut self) {
        let (Some((t, held)), Some(stage)) = (self.gesture, self.gesture_stage()) else {
            return;
        };
        if !self.btn.is_some_and(|b| b.is_pressed()) {
            // Released, but the Release was lost to a full queue, or waits in it: no gesture.
            self.gesture = None;
            self.restore_cue();
            return;
        }
        if matches!(held, Held::Pair) {
            // Once per press: the next one starts another.
            self.gesture = None;
            if self.may_pair() {
                info!(target: "node", "pairing (button held 5 s)");
                self.pair_due = Some((PAIRING_WINDOW, None));
            }
            return;
        }
        match stage {
            0 | 2 => {}
            1 => self.led.set_background(Some(GESTURE_PAIR)),
            3 => self.led.set_background(Some(GESTURE_RESET)),
            4 => self.led.set_background(None),
            _ => {
                warn!(target: "button", "held over 25 s: stuck, ignored until released");
                self.gesture = None;
                self.stuck = true;
                self.restore_cue();
                return;
            }
        }
        self.gesture = Some((t, Held::PowerUp(stage as u8)));
    }

    /// The power-up gesture's button came up: pairing after 5 to 15 s, the factory reset after 20 to
    /// 25 s, nothing otherwise.
    async fn end_gesture(&mut self) {
        let stage = self.gesture_stage();
        self.gesture = None;
        self.gesture_click = true;
        self.led.set_background(None);
        match stage {
            Some(1 | 2) => {
                info!(target: "node", "pairing (button released after 5 s)");
                self.pair_due = Some((PAIRING_WINDOW, None));
            }
            Some(4) => {
                warn!(target: "node", "factory reset (button released after 20 s), rebooting");
                super::factory_reset().await;
            }
            _ => self.restore_cue(),
        }
    }

    /// Back from the gesture: the unpaired cue again when unpaired.
    fn restore_cue(&mut self) {
        if self.provision.is_none() {
            self.show_unpaired();
        }
    }

    async fn on_timer(&mut self) {
        let now = Instant::now();
        if self.cue_until.is_some_and(|t| now >= t) {
            self.cue_until = None;
            self.led.set_background(None);
        }
        // After the cue, so the gesture's LED wins.
        if self.gesture_due().is_some_and(|t| now >= t) {
            self.gesture_tick();
        }
        // (Not before a pairing that is due: on US 915 the round would look for the schedule first.)
        if now >= self.next_heartbeat && self.radio_ready() && self.pair_due.is_none() {
            // The period, doubled per undelivered uplink in a row, capped at a day.
            let period = self.heartbeat_period().as_secs();
            let wait = tower_radio::uplink_backoff_s(period, 86_400, self.misses);
            self.next_heartbeat = now + Duration::from_secs(wait);
            if self.provision.is_some() {
                let ok = self.send_info().await;
                self.note(ok);
                if ok {
                    self.full_report_after_info().await;
                }
            }
        }
    }

    /// The app reported or raised something, or asked for pairing.
    async fn on_wake(&mut self) {
        // One writer clears it (this loop): a load and a store are enough on the M0+.
        if PAIR_REQUEST.load(Ordering::Relaxed) {
            PAIR_REQUEST.store(false, Ordering::Relaxed);
            self.pair_due = Some((PAIRING_WINDOW, None));
        }
        if !self.radio_ready() {
            // Reports and events wait for the hop schedule; `listen_slice` wakes this again.
            return;
        }
        if self.describe_due && self.provision.is_some() {
            self.describe_due = false;
            // Its full report stands for a pending one too (one full report per wake).
            self.report_due = false;
            if self.send_info().await {
                self.full_report_after_info().await;
            }
        }
        if self.report_due && !self.downlink_due && self.provision.is_some() {
            self.report_due = false;
            self.send_reports(true).await;
        }
        while !self.downlink_due
            && let Ok((id, value)) = super::EVENTS.try_receive()
        {
            let count = self.count(id);
            if self.provision.is_none() {
                continue;
            }
            let event = NodeMsg::Event {
                table: self.mark,
                id,
                value,
                count,
            };
            let ok = self.uplink(&event, UPLINK_REPS).await;
            self.note(ok);
            if self.btn.is_some_and(|b| b.is_pressed()) {
                // The loop's turn after each: a second of scanning for every event that waits
                // (US 915) would take longer than the pairing hold, and nobody would see it end.
                WAKE.signal(());
                return;
            }
        }
        if self.provision.is_some() && !self.downlink_due {
            self.send_reports(false).await;
        }
        if self.provision.is_some() && !self.downlink_due {
            self.send_table().await;
        }
        if self.downlink_due {
            // What is left goes after the downlinks.
            WAKE.signal(());
        }
    }

    fn count(&mut self, id: u8) -> u32 {
        match self.counts.iter_mut().find(|(i, _)| *i == id) {
            Some((_, c)) => {
                *c = c.wrapping_add(1);
                *c
            }
            None => {
                let _ = self.counts.push((id, 1));
                1
            }
        }
    }

    /// Send the reported values that are due (all of them when `full`), and every setting when
    /// `full` or when one changed behind the runtime's back (the USB console), one `Report` of up
    /// to [`MAX_REPORT`] at a time: built per uplink, so no list of every value is held across the
    /// uplink's awaits (RAM: the runtime's future is the app's largest static).
    async fn send_reports(&mut self, full: bool) {
        if !full && (Instant::now() < self.reports_after || super::round_held()) {
            // Backing off after a miss, or the app is still measuring its part of a sampling
            // round (`taf::round`; its `Round` wakes this loop again): what is due waits (a
            // heartbeat's full report still goes).
            return;
        }
        let now_s = Instant::now().as_secs();
        let mut from = Some(0);
        while let Some(at) = from
            && !self.downlink_due
        {
            let mut chunk = heapless::Vec::new();
            from = super::due_reports(full, now_s, at, &mut chunk);
            if chunk.is_empty() {
                break;
            }
            if !self.send_report(chunk, now_s).await {
                return;
            }
        }
        if self.downlink_due {
            // An ACK announced a downlink: the settings go after it (a full report's states went,
            // or are no news to the policy and wait for the next heartbeat).
            if full {
                super::PARAMS_DUE.store(true, Ordering::Relaxed);
            }
            WAKE.signal(());
            return;
        }
        // One writer clears it (this loop): a load and a store are enough on the M0+. A setting
        // report that fails is not retried by itself: the next round carries them all.
        if !(full || super::PARAMS_DUE.load(Ordering::Relaxed)) {
            return;
        }
        super::PARAMS_DUE.store(false, Ordering::Relaxed);
        if self.misses == 0 {
            // A shorter `heartbeat` holds from now on, not once the old one is over. (Uplinks were
            // lost: the backoff decides, and ends within a heartbeat.) Here, where the change is
            // taken off the list: it may have come while an uplink was on its way.
            self.next_heartbeat = self.next_heartbeat.min(Instant::now() + self.heartbeat_period());
        }
        let mut props = self
            .kind
            .all()
            .filter(|p| matches!(p.access, Access::Param | Access::LocalParam));
        loop {
            let mut chunk = heapless::Vec::new();
            for p in props.by_ref() {
                let _ = chunk.push((p.id, super::param(p.id)));
                if chunk.is_full() {
                    break;
                }
            }
            if chunk.is_empty() {
                self.repeats = 0; // the round arrived whole
                return;
            }
            if !self.send_report(chunk, now_s).await {
                return;
            }
            if self.downlink_due {
                // The rest after the downlink: all the settings again (a chunk or two).
                super::PARAMS_DUE.store(true, Ordering::Relaxed);
                WAKE.signal(());
                return;
            }
        }
    }

    /// One `Report` uplink; on delivery, its values count as sent.
    async fn send_report(&mut self, values: heapless::Vec<(u8, i32), MAX_REPORT>, now_s: u64) -> bool {
        let msg = NodeMsg::Report {
            table: self.mark,
            values,
        };
        let ok = self.uplink(&msg, UPLINK_REPS).await;
        self.note(ok);
        if ok && let NodeMsg::Report { values, .. } = &msg {
            super::mark_sent(values, now_s);
        }
        ok
    }

    /// The next piece of the property table, if the host asked for it. Lost, the rest is not sent: the
    /// host asks again from what it has, at the next uplink that reaches it.
    async fn send_table(&mut self) {
        let Some(from) = self.table_due.take() else { return };
        let rest = self.table.get(usize::from(from)..).unwrap_or(&[]);
        let data = &rest[..rest.len().min(RADIO_TABLE_CHUNK)];
        let last = data.len() == rest.len();
        if from == 0 {
            info!(target: "node", "the host asked for the property table ({} B)", self.table.len());
        }
        let ok = self
            .uplink(&NodeMsg::Table { from, last, data }, CHUNK_REPS)
            .await;
        self.note(ok);
        if ok && !last {
            self.table_due = Some(from + data.len() as u16);
            WAKE.signal(());
        }
    }

    /// Report again as if nothing had been lost: what is due goes at once, and the heartbeat, which
    /// the misses may have put off by up to a day, comes within its period.
    fn end_backoff(&mut self) {
        self.reports_after = Instant::MIN;
        if self.misses > 0 {
            self.misses = 0;
            self.next_heartbeat = self.next_heartbeat.min(Instant::now() + self.heartbeat_period());
        }
    }

    fn note(&mut self, delivered: bool) {
        if delivered {
            self.end_backoff();
        } else {
            self.misses = self.misses.saturating_add(1);
            let period = super::param(props::common::REPORT_PERIOD).clamp(5, 86_400) as u64;
            let cap = self.heartbeat_period().as_secs();
            let wait = tower_radio::uplink_backoff_s(period, cap, self.misses);
            self.reports_after = Instant::now() + Duration::from_secs(wait);
        }
    }

    // ---- uplink and downlink ------------------------------------------------------------------

    fn info(&self) -> NodeInfo<'static> {
        NodeInfo {
            firmware_name: "",
            firmware_version: console::firmware_version(),
            session_id: console::session_id(),
            sleeping: self.kind.class == Class::Sleeping,
            wants_time: super::wants_time(self.kind),
            table: self.fingerprint,
        }
    }

    async fn send_info(&mut self) -> bool {
        let name = console::firmware_name();
        let info = NodeInfo {
            firmware_name: name.as_str(),
            ..self.info()
        };
        self.uplink(&NodeMsg::Info(info), UPLINK_REPS).await
    }

    /// An uplink was lost: the heartbeat, which is the whole round, comes soon, and ever later while
    /// none arrives whole. The host needs the `Info` (the node's kind after its own restart, a time
    /// sync) and the values (it shows the old ones until then), and not a heartbeat (15 min) later.
    /// For a lost event too: the event is gone, but what it did, such as a relay that a click
    /// switched, is a report that waits behind it ([`note`](Self::note) puts the reports off).
    fn repeat_round(&mut self) {
        let wait = tower_radio::repeat_after_ms(self.repeats, self.net.rand_u32());
        self.repeats = self.repeats.saturating_add(1);
        self.next_heartbeat = self
            .next_heartbeat
            .min(Instant::now() + Duration::from_millis(wait.into()));
    }

    /// The round that is due begins within [`ROUND_SPREAD_MS`], and the reports wait for it: the
    /// `Info` goes first (the listening loop says why).
    fn spread_round(&mut self) {
        self.repeats = 0;
        let wait = self.net.rand_u32() % ROUND_SPREAD_MS;
        self.next_heartbeat = Instant::now() + Duration::from_millis(wait.into());
        self.reports_after = self.next_heartbeat;
    }

    /// After an `Info` (a heartbeat, a `Describe`): the full report, unless a downlink came first
    /// (then after it).
    async fn full_report_after_info(&mut self) {
        if self.downlink_due {
            // Not the `Info` again: a second one would ask the host for the time twice.
            self.report_due = true;
            WAKE.signal(());
        } else {
            self.send_reports(true).await;
        }
    }

    /// One confirmed uplink. On a sleeping node the radio sleeps after it, unless its ACK says a
    /// downlink waits: then the radio stays up and [`downlink_due`](Self::downlink_due) is set, and
    /// the caller returns to the loop, which serves it at once.
    async fn uplink(&mut self, msg: &NodeMsg<'_>, reps: u8) -> bool {
        let Some(gw) = self.gw() else { return false };
        let listening = self.kind.class == Class::Listening;
        if !listening {
            let _ = self.net.wake().await;
        }
        // The wide spread is for a gateway that hears two nodes at once. While none answers at all
        // it only makes the send longer, and with it the time this node's button waits.
        self.net
            .set_retry_spread(if UNACKED.load(Ordering::Relaxed) < UNACKED_QUICK {
                RetrySpread::Wide
            } else {
                RetrySpread::Quick
            });
        // A hold ends a scan for the hop schedule (US 915): the one that may become a pairing, or one
        // that begins meanwhile. Not a button that has been down for longer: it may never come up.
        let btn = self
            .btn
            .filter(|b| self.gesture.is_some() || b.pressed_for().is_none_or(|t| t < PAIR_HOLD));
        let result = {
            let mut buf = [0u8; MAX_RADIO_PAYLOAD];
            let Ok(n) = encode_node_msg(msg, &mut buf) else {
                warn!(target: "node", "uplink not encoded");
                return false;
            };
            radio_send(&mut self.net, btn, gw, &buf[..n], flags::CONFIRMED, reps).await
        };
        let delivered = matches!(result, SendResult::Delivered);
        if delivered {
            UNACKED.store(0, Ordering::Relaxed);
        } else {
            self.repeat_round();
            let what = match msg {
                NodeMsg::Info(_) => "info",
                NodeMsg::Report { .. } => "report",
                NodeMsg::Event { .. } => "event",
                NodeMsg::Shell(_) => "shell reply",
                NodeMsg::Table { .. } => "table",
            };
            warn!(target: "node", "{} uplink {}", what, result);
            let streak = match result {
                SendResult::DutyLimited => UNACKED.load(Ordering::Relaxed),
                _ => UNACKED.load(Ordering::Relaxed).saturating_add(1),
            };
            UNACKED.store(streak, Ordering::Relaxed);
            if streak == UNACKED_HINT && !matches!(result, SendResult::DutyLimited) {
                warn!(
                    target: "node",
                    "gateway 0x{:08x}: {} uplinks unacknowledged; if it forgot this node, pair it again",
                    gw,
                    streak
                );
            }
        }
        self.end_uplink().await;
        delivered
    }

    /// The radio after an uplink: asleep on a sleeping node, unless the ACK said that a downlink
    /// waits (then the node's next uplink waits for that one: [`downlink_due`](Self::downlink_due)).
    async fn end_uplink(&mut self) {
        // Both classes wait for the announced downlink: the gateway sends it right after its ACK, and
        // the next uplink would go out at the same moment. A listening node takes it in its next
        // receive slice (`listen_slice`).
        if self.net.last_ack().is_some_and(|m| m.pending) {
            self.downlink_due = true;
        } else if self.kind.class != Class::Listening {
            let _ = self.net.sleep().await;
        }
    }

    /// Serve the downlinks the last uplink's ACK announced: one receive window each, chained while
    /// the replies' ACKs announce more; then the radio sleeps.
    async fn serve_downlinks(&mut self) {
        if !self.downlink_due {
            return;
        }
        self.downlink_due = false;
        let Some(gw) = self.gw() else { return };
        // After a command without a reply (a `set`, the time) the last ACK is still the one that
        // announced it, so one more window opens. Nothing new comes in it, but a repeat does when the
        // ACK of the command was lost: `recv` acknowledges it again, and the gateway does not keep a
        // command that was carried out for the next uplink.
        while self.net.last_ack().is_some_and(|m| m.pending) {
            if !self.downlink_window(gw).await {
                break;
            }
        }
        let _ = self.net.sleep().await;
    }

    /// Hold RX open for one queued downlink and handle it; whether one arrived.
    async fn downlink_window(&mut self, gw: u32) -> bool {
        let deadline = Instant::now()
            + if self.net.access() == NetAccess::Fhss {
                self.net.fhss_slot_left()
            } else {
                DOWNLINK_WINDOW
            };
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.as_ticks() == 0 {
                return false;
            }
            let mut data = [0u8; MAX_RADIO_PAYLOAD];
            // The frame's scope ends before the `on_downlink` await, as in `listen` (T32).
            let n = {
                // `None` is a timeout, or a frame that is not ours: neither ends the window early.
                let Some(rx) = self.net.recv(remaining).await else {
                    continue;
                };
                if rx.src != gw {
                    continue;
                }
                if rx.renewal {
                    self.on_renewal(rx.data());
                    return false; // the loop runs it now; what else waits is announced again
                }
                let n = rx.data().len().min(MAX_RADIO_PAYLOAD);
                data[..n].copy_from_slice(&rx.data()[..n]);
                n
            };
            return self.on_downlink(&data[..n]).await;
        }
    }

    /// One command from the gateway; whether it decoded (a sleeping node keeps chaining).
    async fn on_downlink(&mut self, data: &[u8]) -> bool {
        let Some(gw) = self.gw() else { return false };
        // The gateway is there and knows this node: a set must not wait for its confirmation until
        // the backoff of lost uplinks ends (up to the heartbeat).
        UNACKED.store(0, Ordering::Relaxed);
        self.end_backoff();
        match decode_node_cmd(data) {
            Ok(NodeCmd::Shell { epoch, cmd_id, line }) => {
                remote_shell(&mut self.net, gw, epoch, cmd_id, line).await;
                true
            }
            Ok(NodeCmd::Set { table, id, value }) => {
                if table == self.mark {
                    self.on_set(id, value);
                } else {
                    // It was made for the app this board had before: the host has not heard yet.
                    warn!(target: "node", "set of property {} is another app's, ignored", id);
                    self.describe_due = true;
                    WAKE.signal(());
                }
                true
            }
            Ok(NodeCmd::Time { unix, utc_offset_min }) => {
                super::sync_clock(unix, utc_offset_min);
                if let Some(t) = super::local_time() {
                    info!(
                        target: "node",
                        "time synced: {} {:02}:{:02}:{:02} (UTC{:+} min)",
                        tower_taf::program::DAY_NAMES[t.weekday as usize],
                        t.hour(),
                        t.minute_of_hour(),
                        t.second,
                        utc_offset_min
                    );
                }
                true
            }
            Ok(NodeCmd::Describe) => {
                self.describe_due = true;
                WAKE.signal(());
                true
            }
            Ok(NodeCmd::Table { from }) => {
                self.table_due = Some(from);
                WAKE.signal(());
                true
            }
            Err(tower_protocol::Error::SchemaMismatch { got }) => {
                warn!(
                    target: "node",
                    "downlink schema {:#06x}, expected {:#06x}: build host and node from one checkout",
                    got,
                    RADIO_TAG
                );
                false
            }
            Err(_) => {
                warn!(target: "node", "downlink malformed, dropped");
                false
            }
        }
    }

    /// A `set` from the host: a setting is stored here, a control goes to the app. Either way the
    /// property is reported back (the confirmation the host waits for) by the loop, after the
    /// downlink chain: an uplink from inside the window that received the command would open a
    /// window of its own. A control's report is made due here and goes up once the app applied it
    /// (its own report of a change, or its next [`next_set`](super::next_set) for no change).
    fn on_set(&mut self, id: u8, value: i32) {
        let Some(prop) = self.kind.prop(id) else {
            warn!(target: "node", "set of unknown property {}", id);
            return;
        };
        if !prop.ty.accepts(value) {
            warn!(target: "node", "set {} refused: {} out of range", prop.name, value);
            return;
        }
        match prop.access {
            Access::Param => {
                if super::set_param(id, value) {
                    info!(target: "node", "set {} = {}", prop.name, prop.ty.display(value));
                    // Confirmed by the settings report (all of them, after the downlinks), not
                    // through a report slot: a setting in a slot would be resent from there,
                    // stale, once the console changed it, and would take a slot a state needs.
                    super::setting_changed(props::setting_key(self.kind, id));
                } else {
                    warn!(target: "node", "set {} not stored", prop.name);
                }
            }
            Access::Control => {
                info!(target: "node", "set {} = {}", prop.name, prop.ty.display(value));
                super::force_report(id);
                if INBOX.try_send((id, value)).is_err() {
                    warn!(target: "node", "set {} dropped (the app is busy)", prop.name);
                } else {
                    SET_OPEN.store(true, Ordering::Relaxed);
                }
            }
            _ => warn!(target: "node", "set {} refused: not settable over the radio", prop.name),
        }
    }

    // ---- key renewal (docs/firmware/radio.md, tower_net::renewal) --------------------------------

    /// A message of a key renewal while none runs: only a request means anything (another one belongs
    /// to an exchange this node gave up).
    fn on_renewal(&mut self, message: &[u8]) {
        UNACKED.store(0, Ordering::Relaxed);
        self.end_backoff();
        match Message::parse(message) {
            Ok(Message::Request { e_gw }) => self.renewal_due = Some(*e_gw),
            Ok(_) => {}
            Err(e) => warn!(target: "node", "key renewal: request {}", e),
        }
    }

    /// Run the key renewal the gateway asked for, if it did: the node answers, waits for the gateway
    /// to have the new key saved, saves it in place of the old one, and says so under it.
    ///
    /// It sends nothing else meanwhile, and until the new key is saved nothing has changed: an
    /// exchange that ends early, by a lost frame or a power cut, leaves the pairing as it is, and the
    /// gateway asks again. An ordinary downlink that came instead of its end is handed back in
    /// `downlink`: the node has acknowledged it, so it has to act on it.
    async fn run_renewal(&mut self, downlink: &mut [u8; MAX_RADIO_PAYLOAD]) -> Option<usize> {
        let e_gw = self.renewal_due.take()?;
        let old = self.provision?;
        let key = match self.agree_key(&old, &e_gw, downlink).await {
            Agreed::Key(key) => key,
            Agreed::Downlink(n) => return Some(n),
            Agreed::No => {
                if self.kind.class == Class::Sleeping {
                    let _ = self.net.sleep().await;
                }
                return None;
            }
        };
        let rec = Provisioned { key, ..old };
        // What reads back decides, not what the write reported: the key in RAM has to be the one the
        // next boot finds. A write to a worn cell can report success and leave the old record the
        // newest; one that reports an error can have landed, and with the old key in use here the
        // gateway would replace the new one, the only key this node has after its next reset.
        let _ = self.kv.scope(NS_APP).set(KEY_PROVISION, &rec);
        if stored_pairing(self.kv).is_none_or(|p| p.key != key) {
            warn!(target: "node", "key renewal: new key not saved (EEPROM), the old one stays");
            if self.kind.class == Class::Sleeping {
                let _ = self.net.sleep().await;
            }
            return None;
        }
        self.provision = Some(rec);
        self.net.renew_peer_key(rec.gw_addr, &key);
        self.kv.erase_old_link_keys();
        info!(target: "node", "link key renewed");
        // Said at once, so that the gateway drops the old key. If it is lost, the next uplink says it.
        let _ = self.send_renewal(rec.gw_addr, &Message::Saved, UPLINK_REPS).await;
        self.end_uplink().await;
        None
    }

    /// The node's half of the exchange: the new key, once the gateway has it saved.
    async fn agree_key(
        &mut self,
        old: &Provisioned,
        e_gw: &[u8; PUBLIC_LEN],
        downlink: &mut [u8; MAX_RADIO_PAYLOAD],
    ) -> Agreed {
        let Some(own) = trng_ephemeral(true) else {
            return Agreed::No;
        };
        // Two calculations of 0.2 s: the app's tasks get a turn in between.
        embassy_futures::yield_now().await;
        let session = key_agreement(
            Purpose::Renewal(&old.key),
            &own,
            e_gw,
            Role::Node,
            self.addr,
            old.gw_addr,
        );
        let Some(session) = session else {
            warn!(target: "node", "key renewal: the gateway's key is not valid");
            return Agreed::No;
        };
        let answer = Message::Answer {
            e_node: own.public(),
            tag: session.tag(Role::Node),
        };
        let _ = self.net.wake().await;
        let sent = self.send_renewal(old.gw_addr, &answer, CHUNK_REPS).await;
        if !matches!(sent, SendResult::Delivered) {
            warn!(target: "node", "key renewal: answer {}", sent);
            return Agreed::No;
        }
        let deadline = Instant::now() + RENEWAL_DONE_WAIT;
        while Instant::now() < deadline {
            let rx = if self.net.access() == NetAccess::Fhss {
                self.net.fhss_node_listen(true).await
            } else {
                let left = deadline.saturating_duration_since(Instant::now());
                self.net.recv(left).await
            };
            let Some(rx) = rx.filter(|rx| rx.src == old.gw_addr) else {
                continue;
            };
            if !rx.renewal {
                // The gateway sends none before the end, so it gave this exchange up.
                let n = rx.data().len().min(MAX_RADIO_PAYLOAD);
                downlink[..n].copy_from_slice(&rx.data()[..n]);
                return Agreed::Downlink(n);
            }
            match Message::parse(rx.data()) {
                Ok(Message::Done { tag }) if session.verify(Role::Gateway, tag) => {
                    return Agreed::Key(*session.link_key());
                }
                Ok(Message::Request { e_gw }) => {
                    // It gave this exchange up, and starts another.
                    self.renewal_due = Some(*e_gw);
                    return Agreed::No;
                }
                _ => {}
            }
        }
        warn!(target: "node", "key renewal: not confirmed by the gateway, the old key stays");
        Agreed::No
    }

    async fn send_renewal(&mut self, gw: u32, message: &Message<'_>, reps: u8) -> SendResult {
        let mut buf = [0u8; renewal::MAX_LEN];
        let n = message.encode(&mut buf);
        const FLAGS: u8 = flags::CONFIRMED | flags::KEY_RENEWAL;
        radio_send(&mut self.net, None, gw, &buf[..n], FLAGS, reps).await
    }

    // ---- pairing ------------------------------------------------------------------------------

    /// OTA pairing: the handshake for `window`, then the commit round; the credentials persist
    /// only once the gateway acknowledged an uplink under the new key. The pairing in force before
    /// stays unless the new one commits. The error is what a cable request is answered with.
    async fn pair(&mut self, window: Duration) -> Result<Provisioned, u8> {
        let current = self.provision;
        // US 915: pairing is a fixed-channel exchange on the rendezvous carrier at FCC §15.249
        // power, off the hop schedule; the gateway parks there for its window.
        let us915 = self.band == Band::Us915;
        if us915 {
            let _ = self.net.fhss_suspend(Band::Us915).await;
            let _ = self.net.set_band(Band::Us915, 0).await;
            let _ = self.net.set_tx_power(config::PA_INDEX_LOW).await;
        }
        let outcome = self.pair_on_air(window, current).await;
        if us915 {
            let _ = self.net.set_tx_power(config::PA_INDEX_FULL).await;
            match outcome {
                Ok(rec) => start_hopping(&mut self.net, rec.gw_addr).await,
                Err(_) if current.is_some() => self.net.fhss_resume(),
                Err(_) => {}
            }
        } else {
            match outcome {
                Ok(rec) => self.channel = rec.channel,
                Err(_) => {
                    // Back from the channels it looked on.
                    let _ = self.net.set_channel(self.band, self.channel).await;
                }
            }
        }
        if self.kind.class == Class::Sleeping {
            let _ = self.net.sleep().await;
        }
        if let Ok(rec) = outcome {
            self.provision = Some(rec);
            self.paired_changed();
            self.end_backoff();
            self.cue_until = None;
            // (A new gateway's schedule is still to be found: no "lost" line for the old one.)
            self.locked = false;
            super::forget_sent();
            // The new gateway has seen nothing: the full picture, now.
            self.next_heartbeat = Instant::now();
            self.repeats = 0;
        } else if self.provision.is_none() {
            self.show_unpaired();
        }
        outcome
    }

    /// The pairing handshake, for `window`: the gateway that answered, and the channel it did on.
    ///
    /// On EU 868 a gateway's window is on the channel it runs on (its `channel` setting), which the
    /// node cannot know: it asks on its own first (0 on a new one, the default), then on each of the
    /// others in turn. On US 915 every window is on the rendezvous carrier.
    async fn join(&mut self, window: Duration) -> (Option<PairedPeer>, u8) {
        let us915 = self.band == Band::Us915;
        let deadline = Instant::now() + window;
        let mut channel = if us915 { 0 } else { self.channel };
        loop {
            // (It wakes the radio, too.)
            let _ = self.net.set_channel(self.band, channel).await;
            let left = deadline.saturating_duration_since(Instant::now());
            let slice = if us915 { left } else { left.min(JOIN_SLICE) };
            let slice_end = Instant::now() + slice;
            let joined = self.net.join(self.addr, slice).await;
            // Back before the slice was over: refused (logged), and so it would be on any channel.
            if joined.is_some() || slice == left || Instant::now() < slice_end {
                return (joined, channel);
            }
            channel = if channel == mgmt::MAX_CHANNEL {
                0
            } else {
                channel + 1
            };
        }
    }

    async fn pair_on_air(
        &mut self,
        window: Duration,
        current: Option<Provisioned>,
    ) -> Result<Provisioned, u8> {
        info!(target: "node", "pairing: looking for a gateway window, {} s", window.as_secs());
        self.led.set_background(Some(JOINING));
        let listening = self.kind.class == Class::Listening;
        let (joined, channel) = self.join(window).await;
        if !listening {
            let _ = self.net.sleep().await;
        }
        let idle_led = if current.is_some() {
            None
        } else {
            Some(UNPROVISIONED)
        };
        let Some(peer) = joined else {
            warn!(target: "node", "pairing failed: no gateway window in range");
            self.led.set_background(idle_led);
            return Err(mgmt::MGMT_TIMEOUT);
        };
        let rec = Provisioned {
            gw_addr: peer.addr,
            key: peer.key,
            band: if self.band == Band::Us915 {
                mgmt::BAND_US915
            } else {
                mgmt::BAND_EU868
            },
            channel,
        };
        // On trial until an uplink under it is acknowledged: nothing of it in the EEPROM, so a
        // failed commit, or a reset in the middle, leaves the pairing before it whole, with its
        // replay lane.
        let Some(trial) = self.net.try_peer_key(rec.gw_addr, &rec.key) else {
            warn!(target: "node", "pairing: gateway 0x{:08x} is not a valid peer, discarded", rec.gw_addr);
            self.led.set_background(idle_led);
            return Err(mgmt::MGMT_TIMEOUT);
        };
        Timer::after_millis(COMMIT_SETTLE_MS as u64).await;
        let mut attempt = 0u8;
        loop {
            attempt += 1;
            match commit_step(attempt, self.commit_uplink(rec.gw_addr).await) {
                CommitStep::Commit => break,
                CommitStep::Retry { after_ms } => Timer::after_millis(after_ms as u64).await,
                CommitStep::Discard => {
                    self.net.end_key_trial(trial);
                    warn!(
                        target: "node",
                        "pairing: gateway 0x{:08x} did not confirm (no ACK), key discarded{}",
                        rec.gw_addr,
                        if current.is_some() { ", the previous pairing stays" } else { ", try again" }
                    );
                    self.led.set_background(idle_led);
                    return Err(mgmt::MGMT_TIMEOUT);
                }
            }
        }
        // Saved, or it did not happen: a pairing that works until the next reboot is found out
        // when nobody remembers it, and the frames accepted under it would by then have written
        // over the replay lane of the pairing that comes back.
        if self.kv.scope(NS_APP).set(KEY_PROVISION, &rec).is_err() {
            self.net.end_key_trial(trial);
            warn!(
                target: "node",
                "pairing: cannot save the key of gateway 0x{:08x} (EEPROM), discarded; remove this node there",
                rec.gw_addr
            );
            self.led.set_background(idle_led);
            return Err(mgmt::MGMT_STORAGE);
        }
        if let Some(c) = current
            && c.gw_addr != rec.gw_addr
        {
            self.net.remove_peer(c.gw_addr);
        }
        self.kv.erase_old_link_keys();
        UNACKED.store(0, Ordering::Relaxed);
        info!(
            target: "node",
            "paired with gateway 0x{:08x} (uid {})",
            rec.gw_addr,
            UniqueId::read()
        );
        self.led.set_background(None);
        self.led.flash(PAIRED_FLASH_MS);
        Ok(rec)
    }

    /// One commit attempt: the `Info`, confirmed, under the new key. No downlink window.
    async fn commit_uplink(&mut self, gw_addr: u32) -> bool {
        let name = console::firmware_name();
        let info = NodeInfo {
            firmware_name: name.as_str(),
            ..self.info()
        };
        let mut buf = [0u8; MAX_RADIO_PAYLOAD];
        let Ok(n) = encode_node_msg(&NodeMsg::Info(info), &mut buf) else {
            return false;
        };
        let listening = self.kind.class == Class::Listening;
        let _ = self.net.wake().await;
        let result = self.net.send(gw_addr, &buf[..n], true, 3).await;
        if !listening {
            let _ = self.net.sleep().await;
        }
        if !matches!(result, SendResult::Delivered) {
            warn!(target: "node", "pairing: commit uplink {result}");
            return false;
        }
        true
    }

    // ---- the cable (management over USB) ------------------------------------------------------

    /// Run the pairing [`pair_due`](Self::pair_due) asks for, and answer its cable request.
    async fn run_pairing(&mut self) {
        let Some((window, req)) = self.pair_due.take() else {
            return;
        };
        // For an app's screen (`taf::pairing`): the start, then how it ended.
        PAIRING.signal(Pairing::Started);
        let outcome = self.pair(window).await;
        PAIRING.signal(match outcome {
            Ok(_) => Pairing::Paired,
            Err(_) => Pairing::Failed,
        });
        if let Some(req_id) = req {
            match outcome {
                Ok(rec) => respond_record(req_id, &Joined { gw_addr: rec.gw_addr }).await,
                Err(why) => respond_empty(req_id, why).await,
            }
        }
    }

    async fn on_cable(&mut self, cable: Option<Cable>) {
        let Some(cable) = cable else { return };
        self.handle_mgmt(cable).await;
        self.end_backoff();
        if self.provision.is_some() {
            self.led.set_background(None);
            self.cue_until = None;
        } else {
            self.show_unpaired();
        }
    }

    async fn handle_mgmt(&mut self, cable: Cable) {
        match cable {
            Cable::Describe(req_id) => {
                let name = console::firmware_name();
                respond_record(
                    req_id,
                    &DeviceInfo {
                        role: DeviceRole::Node,
                        addr: self.addr,
                        band: match self.band {
                            Band::Eu868 => mgmt::BAND_EU868,
                            Band::Us915 => mgmt::BAND_US915,
                        },
                        channel: self.channel,
                        node_capacity: 0,
                        node_count: 0,
                        provisioned: self.provision.is_some(),
                        gw_addr: self.gw().unwrap_or(0),
                        firmware_name: name.as_str(),
                        firmware_version: console::firmware_version(),
                    },
                )
                .await;
            }
            Cable::Provision(req_id, p) => {
                let override_addr = p.addr.filter(|&a| a != 0);
                let effective_addr = override_addr.unwrap_or(self.addr);
                if p.band > mgmt::BAND_US915
                    || p.channel > mgmt::MAX_CHANNEL
                    || is_reserved_addr(effective_addr)
                    || !peer_addr_valid(p.gw_addr, effective_addr)
                {
                    respond_empty(req_id, mgmt::MGMT_BAD_ARG).await;
                    return;
                }
                // The key is minted for this provision (it rides this board's TX counter from
                // wherever it stands; see docs/security-model.md, 4.1).
                let rec = Provisioned {
                    gw_addr: p.gw_addr,
                    key: p.key,
                    band: p.band,
                    channel: p.channel,
                };
                // The address pin first: the provision record below is the single commit point.
                if let Some(override_addr) = override_addr
                    && self
                        .kv
                        .scope(NS_SHELL)
                        .set_bytes(shell::ADDR_KEY, &override_addr.to_le_bytes())
                        .is_err()
                {
                    respond_empty(req_id, mgmt::MGMT_STORAGE).await;
                    return;
                }
                if self.kv.scope(NS_APP).set(KEY_PROVISION, &rec).is_err() {
                    respond_empty(req_id, mgmt::MGMT_STORAGE).await;
                    return;
                }
                respond_record(req_id, &ProvisionAck { addr: effective_addr }).await;
                info!(target: "node", "provisioned for gateway 0x{:08x}, rebooting", p.gw_addr);
                console::flush().await;
                cortex_m::peripheral::SCB::sys_reset();
            }
            Cable::JoinOpen(req_id, window) => {
                if window == 0 {
                    respond_empty(req_id, mgmt::MGMT_BAD_ARG).await;
                    return;
                }
                // The same pairing as the button's, commit round included; answered when it ends.
                self.pair_due = Some((Duration::from_secs(window as u64), Some(req_id)));
            }
            Cable::Other(req_id) => respond_empty(req_id, mgmt::MGMT_UNSUPPORTED).await,
        }
    }
}

/// A management request from the cable, decoded out of its frame (which is dropped before
/// anything awaits: RAM).
enum Cable {
    Describe(u16),
    Provision(u16, mgmt::Provision),
    JoinOpen(u16, u16),
    Other(u16),
}

impl Cable {
    fn parse(frame: &[u8]) -> Option<Self> {
        let Ok((MsgType::MgmtRequest, _seq, payload)) = decode_frame(frame) else {
            return None;
        };
        let req = postcard::from_bytes::<MgmtRequest>(payload).ok()?;
        Some(match req.op {
            MgmtOp::Describe => Cable::Describe(req.req_id),
            MgmtOp::Provision(p) => Cable::Provision(req.req_id, p),
            MgmtOp::JoinOpen { window } => Cable::JoinOpen(req.req_id, window),
            _ => Cable::Other(req.req_id),
        })
    }
}

async fn respond_empty(req_id: u16, result: u8) {
    console::mgmt_chunk(req_id, result, 0, true, &[]).await;
}

async fn respond_record<T: serde::Serialize>(req_id: u16, record: &T) {
    let mut buf = [0u8; 192];
    match postcard::to_slice(record, &mut buf) {
        Ok(bytes) => {
            let n = bytes.len();
            console::mgmt_chunk(req_id, mgmt::MGMT_OK, 0, true, &buf[..n]).await;
        }
        Err(_) => respond_empty(req_id, mgmt::MGMT_STORAGE).await,
    }
}

// ---- US 915 hop schedule ----------------------------------------------------------------------

/// US 915: follow gateway `gw_addr`'s hop schedule (FCC §15.247). Its beacons are sealed under its
/// address-derived network key, which also seeds the schedule; the first send scans for it.
async fn start_hopping(net: &mut Net<NODE_PEERS>, gw_addr: u32) {
    let cfg = FhssConfig {
        network_key: Some(gateway_network_key(gw_addr)),
        ..FhssConfig::default()
    };
    if let Err(e) = net.enable_fhss(FhssRole::Node, cfg).await {
        warn!(target: "node", "hopping not started ({e})");
    }
}

/// A confirmed send to the gateway (`flags` say so: `radio::frame::flags`), `reps` tries: on a hop
/// slot whose beacon the node just heard (US 915), else the duty-mode send. A hold of `btn` ends a scan
/// for the hop schedule.
async fn radio_send(
    net: &mut Net<NODE_PEERS>,
    btn: Option<button::Button>,
    dest: u32,
    data: &[u8],
    flags: u8,
    reps: u8,
) -> SendResult {
    if net.access() != NetAccess::Fhss {
        return net.send_frame(dest, data, flags, reps).await;
    }
    let (mut tries, mut scans, mut missed) = (0u8, 0u16, 0u8);
    loop {
        let slot = net.fhss_node_tick().await;
        match slot.state {
            FhssState::Scanning => {
                scans += 1;
                let held = btn.and_then(|b| b.pressed_for());
                // A listening node does not scan inside a send: its loop does, a slice at a time
                // (`listen_slice`), and a send that lost the schedule on its way gives the loop
                // back at once (the button would wait a hop cycle otherwise).
                if scans >= FHSS_SCAN_TICKS
                    || held.is_some_and(|t| t >= FHSS_SCAN_HELD)
                    || console::mgmt_pending()
                    || LISTENING.load(Ordering::Relaxed)
                {
                    return SendResult::NotSynced;
                }
                continue;
            }
            FhssState::Synced if !slot.got_beacon => {
                missed += 1;
                if missed >= FHSS_MISSED_BEACONS {
                    if LISTENING.load(Ordering::Relaxed) {
                        return SendResult::NotDelivered; // its loop goes on looking
                    }
                    // A sleeping node hears of a gateway's restart in no other way, and only has its
                    // sends to look for the new schedule: three of them were lost until the misses
                    // added up to a rescan (`REACQUIRE_LIMIT`), and a fourth by the scan.
                    net.fhss_rescan();
                    missed = 0;
                }
                continue;
            }
            FhssState::Synced => {}
        }
        match net.fhss_send_frame(dest, data, flags).await {
            SendResult::Delivered => return SendResult::Delivered,
            SendResult::DutyLimited => {}
            SendResult::NotDelivered => {
                tries += 1;
                if tries >= reps.max(1) {
                    return SendResult::NotDelivered;
                }
                net.fhss_retry_backoff(tries).await;
            }
            other => return other,
        }
    }
}

/// Re-anchor to the hop schedule with nothing to send; `false` if no beacon was heard.
async fn fhss_resync(net: &mut Net<NODE_PEERS>) -> bool {
    let _ = net.wake().await;
    let mut heard = false;
    for _ in 0..4 {
        let slot = net.fhss_node_tick().await;
        if slot.state == FhssState::Synced && slot.got_beacon {
            heard = true;
            break;
        }
        if slot.state == FhssState::Scanning {
            break;
        }
    }
    let _ = net.sleep().await;
    heard
}

// ---- the remote shell -------------------------------------------------------------------------

/// The last remote command run, for at-least-once dedup: bit 24 = valid, bits 23..16 = result,
/// bits 15..0 = cmd_id. RAM only (the delivery retries that matter are within a boot).
static LAST_REMOTE_CMD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The host-process `epoch` of the last remote command; the dedup keys on `(epoch, cmd_id)`.
static LAST_REMOTE_EPOCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// 0 if the last command's reply all went up, else its first undelivered chunk + 1.
static LAST_REMOTE_LOST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The text of a remote reply that one run of its handler gives ([`shell::remote_page`]): whole radio
/// chunks, so that none goes up part full, and enough of them for a status to come from one run.
const REPLY_PAGE: usize = 4 * RADIO_SHELL_CHUNK;

/// Run one remote-shell line (de-duplicated against the gateway's re-deliveries) and stream its
/// reply.
async fn remote_shell(net: &mut Net<NODE_PEERS>, gw: u32, epoch: u32, cmd_id: u16, line: &str) {
    use core::sync::atomic::Ordering::Relaxed;
    let mut reply = Reply {
        net,
        gw,
        cmd_id,
        chunk: 0,
        lost: None,
    };
    let last = LAST_REMOTE_CMD.load(Relaxed);
    if last & (1 << 24) != 0 && (last & 0xFFFF) as u16 == cmd_id && LAST_REMOTE_EPOCH.load(Relaxed) == epoch {
        let result = ((last >> 16) & 0xFF) as u8;
        let lost = LAST_REMOTE_LOST.load(Relaxed);
        if lost == 0 {
            info!(target: "node", "remote shell: command {} repeated, not run again", cmd_id);
            reply.send("", Some(result)).await;
            return;
        }
        // The first run's reply never all went up: number the repeat past the lost chunk (and the
        // one after it), so the host sees a gap and reports the reply truncated.
        warn!(target: "node", "remote shell: command {} repeated, its reply was lost", cmd_id);
        reply.chunk = (lost as u16).wrapping_add(1);
        reply
            .send(
                "(reply lost on the air: ran once, not run again)\r\n",
                Some(result),
            )
            .await;
        return;
    }
    info!(target: "node", "remote shell: {}", line);
    let mut text = heapless::String::<REPLY_PAGE>::new();
    let mut skip = 0usize;
    let (result, reboot) = loop {
        let page = shell::remote_page(line, skip, &mut text);
        let end = page.next.is_none().then_some(page.result);
        let sent = reply.send(&text, end).await;
        match page.next {
            Some(next) if sent => skip = next,
            _ => break (page.result, page.reboot),
        }
    };
    LAST_REMOTE_EPOCH.store(epoch, Relaxed);
    LAST_REMOTE_LOST.store(reply.lost.map_or(0, |c| u32::from(c) + 1), Relaxed);
    LAST_REMOTE_CMD.store((1 << 24) | ((result as u32) << 16) | cmd_id as u32, Relaxed);
    if reboot {
        cortex_m::peripheral::SCB::sys_reset();
    }
}

/// A remote-shell reply on its way up, as `NodeShellChunk` uplinks (at most [`RADIO_SHELL_CHUNK`]
/// bytes each, confirmed), numbered on from one [`send`](Reply::send) to the next.
struct Reply<'a> {
    net: &'a mut Net<NODE_PEERS>,
    gw: u32,
    cmd_id: u16,
    /// The next chunk's number.
    chunk: u16,
    /// The first chunk that was not delivered.
    lost: Option<u16>,
}

impl Reply<'_> {
    /// Send `text`; `end` is the command's result, with the reply's last text (which may be empty).
    /// `false` once a chunk is not delivered: the rest is not sent, and the reply is over.
    async fn send(&mut self, text: &str, end: Option<u8>) -> bool {
        let mut rest = text;
        loop {
            let head = console::clip_str(rest, RADIO_SHELL_CHUNK);
            rest = rest.get(head.len()..).unwrap_or("");
            let result = end.filter(|_| rest.is_empty());
            if head.is_empty() && result.is_none() {
                return true;
            }
            let mut wire = [0u8; MAX_RADIO_PAYLOAD];
            let msg = NodeMsg::Shell(NodeShellChunk {
                cmd_id: self.cmd_id,
                result: result.unwrap_or(0),
                chunk: self.chunk,
                last: result.is_some(),
                text: head,
            });
            let delivered = match encode_node_msg(&msg, &mut wire) {
                Ok(n) => matches!(
                    radio_send(self.net, None, self.gw, &wire[..n], flags::CONFIRMED, CHUNK_REPS).await,
                    SendResult::Delivered
                ),
                Err(_) => false,
            };
            if !delivered {
                warn!(target: "node", "remote shell: response chunk {} not delivered, rest dropped", self.chunk);
                self.lost.get_or_insert(self.chunk);
                return false;
            }
            self.chunk = self.chunk.wrapping_add(1);
            if result.is_some() {
                return true;
            }
        }
    }
}
