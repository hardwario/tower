//! net_collide: two nodes send at the same moment; how many of their frames get through?
//!
//!   TOWER_FEATURES=role-gateway       just flash example net_collide  # the gateway, also the starter
//!   TOWER_FEATURES=role-node          just flash example net_collide  # node A
//!   TOWER_FEATURES=role-node,node-2   just flash example net_collide  # node B
//!
//! The gateway sends a start frame that is addressed to neither node: both hear it, drop it on its
//! clear header after the same few instructions, and send a confirmed frame of 40 bytes (a usual
//! report) in the same millisecond. Their first tries collide, so what the round measures is the
//! retries. The rounds alternate between the two spreads of `Net::set_retry_spread`; the nodes tell
//! them apart by the pause since the last start (4 s: `Quick`, 5 s: `Wide`), so one run compares
//! both under the same conditions. Each node prints its totals every 10 rounds: how many frames got
//! through, how many of them at the first try (no collision, or the stronger of the two), and how long
//! a send took.
//!
//! Of two frames that collide the gateway still hears the one that is some 10 dB stronger, and the
//! other node's retry is then alone on the air. The hard case is two nodes heard equally well, so the
//! gateway prints how well it hears each, and the setting `power` (1 to 7, 6 dB a step) of the
//! stronger node levels them: `system settings set power=5` works from the next round on.
//!
//! Two nodes of one kind that see the same event (motion, a mains switch, a gateway that came
//! back) do this in a real network (docs/firmware/radio.md, "Retries").

#![no_std]
#![no_main]

#[cfg(feature = "role-node")]
use embassy_time::Timer;
use embassy_time::{Duration, Instant};
use log::{error, info};
#[cfg(feature = "role-node")]
use tower::hmi::menu::Values;
use tower::radio::Spirit1;
use tower::radio::config::Band;
use tower::radio::net::{Net, NetConfig};
#[cfg(feature = "role-node")]
use tower::radio::net::{RetrySpread, SendResult};
#[cfg(feature = "role-node")]
use tower::shell::SettingsValues;
use tower::shell::{Kind, Setting};
use tower::{app, board::Board};

const GW_ADDR: u32 = 0x2222_2222;
const NODE_A: u32 = 0x0A0A_0A0A;
const NODE_B: u32 = 0x0B0B_0B0B;
/// Nobody's address: the start frame is for no one, so that both nodes treat it alike.
#[cfg(not(feature = "role-node"))]
const START_ADDR: u32 = 0x0E0E_0E0E;
const KEY: [u8; 16] = [0xC0; 16];

const QUICK_PAUSE: Duration = Duration::from_secs(4);
const WIDE_PAUSE: Duration = Duration::from_secs(5);

/// A send that took less was acknowledged at the first try: the ACK window alone is 200 ms.
#[cfg(feature = "role-node")]
const ONE_TRY: Duration = Duration::from_millis(200);

/// The transmit power of a node: the top of the PA ramp (`Net::set_tx_power`), 7 is full power.
const POWER: u8 = 0x10;
static SETTINGS: &[Setting] = &[Setting {
    key: POWER,
    name: "power",
    kind: Kind::Uint { min: 1, max: 7 },
    default: "7",
}];

async fn run(b: Board) {
    #[cfg(feature = "role-node")]
    let settings = SettingsValues::new(b.kv, SETTINGS);
    let radio = Spirit1::new(
        b.radio_spi,
        b.radio_sck,
        b.radio_mosi,
        b.radio_miso,
        b.radio_cs,
        b.radio_sdn,
        b.radio_irq,
    );
    let addr = if cfg!(not(feature = "role-node")) {
        GW_ADDR
    } else if cfg!(feature = "node-2") {
        NODE_B
    } else {
        NODE_A
    };
    let cfg = NetConfig {
        addr,
        key: KEY,
        band: Band::DEFAULT,
        channel: 0,
        keys_stored: false,
    };
    let mut net = match Net::new(radio, b.kv, cfg).await {
        Ok(n) => n,
        Err(e) => {
            error!(target: "collide", "net init failed: {e}");
            return;
        }
    };

    #[cfg(not(feature = "role-node"))]
    {
        net.add_peer(NODE_A, &KEY);
        net.add_peer(NODE_B, &KEY);
        info!(target: "collide", "gateway: a start every 4 and 5 s in turn");
        let (mut round, mut got) = (0u32, [0u32; 2]);
        // Heard since the last report: how many frames, and the sum of their dBm.
        let mut heard = [(0i32, 0i32); 2];
        let mut next = Instant::now();
        loop {
            let _ = net.send(START_ADDR, b"start", false, 1).await;
            // The pause that begins here says which spread the *next* start is for.
            next += if round.is_multiple_of(2) {
                QUICK_PAUSE
            } else {
                WIDE_PAUSE
            };
            round += 1;
            while let left = next.saturating_duration_since(Instant::now())
                && left > Duration::from_millis(0)
            {
                if let Some(rx) = net.recv(left).await {
                    let node = usize::from(rx.src == NODE_B);
                    got[node] += 1;
                    heard[node].0 += 1;
                    heard[node].1 += i32::from(rx.rssi);
                }
            }
            if round.is_multiple_of(10) {
                let dbm = heard.map(|(frames, sum)| sum / frames.max(1));
                info!(
                    target: "collide",
                    "gateway: {round} starts, {} frames from A, {} from B, at {} and {} dBm",
                    got[0], got[1], dbm[0], dbm[1]
                );
                heard = [(0, 0); 2];
            }
        }
    }

    #[cfg(feature = "role-node")]
    {
        let name = if addr == NODE_A { 'A' } else { 'B' };
        info!(target: "collide", "node {name}: waiting for a start");
        // `Quick` and `Wide`: sent, delivered, delivered by the first try, and the time of them all.
        let (mut sent, mut delivered) = ([0u32; 2], [0u32; 2]);
        let (mut first, mut took_ms) = ([0u32; 2], [0u32; 2]);
        let mut last: Option<Instant> = None;
        loop {
            // Before the start: an EEPROM read takes longer on the fuller store, and would keep the
            // two nodes from sending in the same millisecond.
            if let Err(e) = net.set_tx_power(settings.get(u16::from(POWER)) as u8).await {
                error!(target: "collide", "tx power: {e}");
            }
            // The other node's retries end `recv` too: listen only from when a start can come.
            if let Some(last) = last {
                Timer::at(last + QUICK_PAUSE - Duration::from_millis(100)).await;
            }
            // A start is a frame for someone else: `recv` drops it and returns at once.
            let limit = Duration::from_millis(1300);
            let begin = Instant::now();
            let _ = net.recv(limit).await;
            let now = Instant::now();
            if now - begin >= limit {
                last = None; // no start: out of step, take the next one as the first
                continue;
            }
            let pause = last.map(|l| now - l);
            last = Some(now);
            let Some(pause) = pause else { continue };
            let wide = pause > (QUICK_PAUSE + WIDE_PAUSE) / 2;
            net.set_retry_spread(if wide {
                RetrySpread::Wide
            } else {
                RetrySpread::Quick
            });
            let begin = Instant::now();
            let result = net.send(GW_ADDR, b"a usual report, 18", true, 3).await;
            let took = begin.elapsed();
            let i = usize::from(wide);
            sent[i] += 1;
            took_ms[i] += took.as_millis() as u32;
            if matches!(result, SendResult::Delivered) {
                delivered[i] += 1;
                first[i] += u32::from(took < ONE_TRY);
            }
            if (sent[0] + sent[1]).is_multiple_of(10) {
                for i in 0..2 {
                    info!(
                        target: "collide",
                        "node {name}, {}: {} of {} delivered, {} by the first try, {} ms on average",
                        ["quick", "wide"][i],
                        delivered[i],
                        sent[i],
                        first[i],
                        took_ms[i] / sent[i].max(1)
                    );
                }
            }
        }
    }
}

app!(run, commands: &[], settings: SETTINGS);
