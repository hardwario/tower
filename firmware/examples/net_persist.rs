//! net_persist: TX-counter persistence across reboot (docs/firmware/radio.md).
//!
//! Single board. On boot it logs the resumed TX counter, the persisted reserve
//! watermark, and last-seen, then sends unconfirmed frames (advancing the
//! counter). Power-cycle / reset the board: the counter must **resume at the
//! previous watermark** (jumping ahead, never reusing a value), e.g. boot 1
//! starts at 1 (watermark 1025); after a reset it resumes at 1025 (watermark
//! 2049), skipping the unused tail of the reserved block.
//!
//! It also takes a peer's key on trial, as a node does in the commit round of a pairing
//! (`Net::try_peer_key`): a trial that ends gives the peer its replay lane back, and one that a
//! reset cuts off leaves no trace, so the next boot restores the lane as it was.
//!
//!   just flash example net_persist     (then: tower logs; power-cycle to watch the counter resume)

#![no_std]
#![no_main]

use embassy_time::Timer;
use log::{error, info};
use tower::radio::Spirit1;
use tower::radio::config::Band;
use tower::radio::net::{Net, NetConfig};
use tower::{app, board::Board};

const MY_ADDR: u32 = 0x1111_1111;
const PEER_ADDR: u32 = 0x2222_2222;
/// The peer of the key trial, its key, the key on trial, and how far its lane is.
const TRIAL_PEER: u32 = 0x3333_3333;
const TRIAL_PEER_KEY: [u8; 16] = [0x31; 16];
const NEW_KEY: [u8; 16] = [0x32; 16];
const TRIAL_PEER_SEEN: u32 = 500;
const KEY: [u8; 16] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];

async fn run(b: Board) {
    let radio = Spirit1::new(
        b.radio_spi,
        b.radio_sck,
        b.radio_mosi,
        b.radio_miso,
        b.radio_cs,
        b.radio_sdn,
        b.radio_irq,
    );
    let mut net = match Net::new(
        radio,
        b.kv,
        NetConfig {
            addr: MY_ADDR,
            key: KEY,
            band: Band::DEFAULT,
            channel: 0,
            keys_stored: false,
        },
    )
    .await
    {
        Ok(n) => n,
        Err(e) => {
            error!(target: "persist", "net init failed: {e}");
            return;
        }
    };

    info!(
        target: "persist",
        "TX counter resumed at {}, reserve watermark {}, last seen {}",
        net.tx_counter(), net.reserve_watermark(), net.last_seen()
    );
    info!(target: "persist", "reset or power-cycle the board: the counter resumes at the watermark");

    net.add_peer(TRIAL_PEER, &TRIAL_PEER_KEY);
    let seen = |net: &Net| net.peer_last_seen(TRIAL_PEER).unwrap_or(u32::MAX);
    let at_boot = seen(&net);
    net.raise_peer_floor(TRIAL_PEER, TRIAL_PEER_SEEN);
    let on_trial = net.try_peer_key(TRIAL_PEER, &NEW_KEY).map(|trial| {
        let on_trial = seen(&net);
        net.end_key_trial(trial);
        on_trial
    });
    info!(
        target: "persist",
        "peer lane: {} at boot, {} on a trial key, {} after it",
        at_boot, on_trial.unwrap_or(u32::MAX), seen(&net)
    );
    // Cut off by the reset: never ended.
    let _cut_off = net.try_peer_key(TRIAL_PEER, &NEW_KEY);

    // Advance the counter with unconfirmed sends (no ACK needed).
    loop {
        let _ = net.send(PEER_ADDR, b"x", false, 1).await;
        info!(target: "persist", "sent, TX counter now {} (watermark {})", net.tx_counter(), net.reserve_watermark());
        Timer::after_secs(2).await;
    }
}

app!(run);
