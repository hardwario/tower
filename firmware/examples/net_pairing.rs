//! net_pairing: OTA pairing by X25519 key agreement (pairing v4, docs/firmware/radio.md).
//!
//!   TOWER_FEATURES=role-gateway just flash example net_pairing   # host: opens a window
//!   TOWER_FEATURES=role-node    just flash example net_pairing   # joiner: requests to join
//!
//! The host precomputes its ephemeral key and opens a 1-minute pairing window
//! ([`PAIRING_WINDOW`]); the joiner sends JOIN_REQ with its own ephemeral public key, the host
//! answers with its public key and a tag that proves it holds the derived link key (JOIN_RESP),
//! and the joiner checks the tag and confirms under that key (JOIN_CONFIRM). No key travels on
//! air: both ends derive the same link key. The **joiner chooses its own address** and keeps it.
//! Both log the first key bytes (they must match) and the joiner's address (the same on both
//! sides).
//!
//! This example stops at the handshake. A product node treats the joined key as provisional
//! and commits it only once the gateway acknowledges a confirmed uplink under it (the commit
//! round of `src/taf/node.rs`, docs/firmware/radio.md "OTA pairing").

#![no_std]
#![no_main]

use embassy_time::Timer;
use log::{error, info, warn};
use tower::radio::Spirit1;
use tower::radio::config::Band;
use tower::radio::net::{Net, NetConfig, PAIRING_WINDOW};
#[cfg(not(feature = "role-node"))]
use tower::radio::net::{PairingHost, WindowHeard};
use tower::{app, board::Board};

#[cfg(not(feature = "role-node"))]
const HOST_ADDR: u32 = 0x2222_2222;
// The joiner's OWN, self-chosen address (kept after pairing, not assigned by the host).
#[cfg(feature = "role-node")]
const MY_ADDR: u32 = 0x0000_00BB;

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

    #[cfg(feature = "role-node")]
    let addr = MY_ADDR;
    #[cfg(not(feature = "role-node"))]
    let addr = HOST_ADDR;

    // The Net's own (default-lane) key is unused during pairing: the JOIN frames use the public
    // framing key and then the derived link key.
    let mut net = match Net::new(
        radio,
        b.kv,
        NetConfig {
            addr,
            key: [0; 16],
            band: Band::DEFAULT,
            channel: 0,
            keys_stored: false,
        },
    )
    .await
    {
        Ok(n) => n,
        Err(e) => {
            error!(target: "pair", "net init failed: {e}");
            return;
        }
    };

    #[cfg(not(feature = "role-node"))]
    {
        info!(
            target: "pair",
            "host 0x{:08x}: opening pairing windows, {} s each",
            HOST_ADDR,
            PAIRING_WINDOW.as_secs()
        );
        loop {
            // A fresh window, a fresh precomputed ephemeral (TRNG only; refused without it).
            let Some(mut host) = PairingHost::prepare(PAIRING_WINDOW) else {
                error!(target: "pair", "pairing refused, TRNG unavailable");
                Timer::after_secs(10).await;
                continue;
            };
            let paired = loop {
                match net.open_pairing(&mut host, PAIRING_WINDOW).await {
                    Some(WindowHeard::Paired(peer)) => break Some(peer),
                    // Anything else heard ends the call, not the window.
                    Some(_) => {}
                    None => break None,
                }
            };
            match paired {
                // The joiner brought its own address; the host installs (peer.addr, peer.key).
                Some(peer) => info!(
                    target: "pair",
                    "paired node 0x{:08x}, key {:02x}{:02x}{:02x}{:02x} (first 4 bytes; address chosen by the node)",
                    peer.addr, peer.key[0], peer.key[1], peer.key[2], peer.key[3]
                ),
                None => warn!(target: "pair", "window closed unpaired (no joiner, or the confirm was lost)"),
            }
            Timer::after_secs(2).await;
        }
    }

    #[cfg(feature = "role-node")]
    {
        info!(
            target: "pair",
            "joiner 0x{:08x} (its own address): looking for a pairing window, {} s",
            MY_ADDR,
            PAIRING_WINDOW.as_secs()
        );
        loop {
            match net.join(MY_ADDR, PAIRING_WINDOW).await {
                Some(peer) => info!(
                    target: "pair",
                    "joined host 0x{:08x} as 0x{:08x}, key {:02x}{:02x}{:02x}{:02x} (first 4 bytes; uid {})",
                    peer.addr, MY_ADDR, peer.key[0], peer.key[1], peer.key[2], peer.key[3], tower::board::UniqueId::read()
                ),
                None => warn!(target: "pair", "join failed: no host in range"),
            }
            Timer::after_secs(3).await;
        }
    }
}

app!(run);
