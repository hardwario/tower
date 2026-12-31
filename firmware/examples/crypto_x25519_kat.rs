//! crypto_x25519_kat: validate the pairing-v4 crypto on the Core Module against RFC 7748 and the
//! host-tested handshake golden, and measure what pairing costs on this MCU. Single board, no
//! radio.
//!
//! Runs the two RFC 7748 §5.2 test vectors, the first step of its iterated test, and the §6.1
//! Diffie-Hellman test (both public keys and the shared secret from both sides), through the
//! same `tower_net::handshake` kernel the pairing uses, logging a MATCH / MISMATCH (a value
//! against its reference) or PASS / FAIL (a property) verdict per check.
//! Then the pairing-v4 handshake between those two keys (node = Alice, gateway = Bob): the
//! link key and both confirmation tags must equal the golden values `crates/net` pins against an
//! independent reference (so the on-target SHA-256 / HMAC / HKDF agree with the host's), and both
//! sides must agree. Six scalar multiplications of very different inputs must take the same number of
//! CPU cycles, give or take the reading of the counter: a time that depended on the secret would give
//! it away. It times one scalar multiplication and the key schedule (SHA-256 +
//! HKDF-SHA256 + two HMACs) with `embassy_time::Instant` (the RTC-backed 32.768 kHz tick, ~31 µs
//! resolution), compares the handshake's critical path (shared secret + schedule, the work inside
//! the JOIN_RESP and JOIN_CONFIRM waits) with the `PEER_KEX_TIME` budget, and reports the stack
//! high-water mark (`tower::stack`, painted at boot).
//!
//! The verdict line `x25519: all checks PASS (...)` (or an `error!` ending `some checks FAIL`) is
//! re-emitted every 5 s with the measurements, so a `tower logs` attached late still sees it.
//!
//!   just flash example crypto_x25519_kat    (watch with: tower logs)

#![no_std]
#![no_main]

use cortex_m::peripheral::{SYST, syst::SystClkSource};
use embassy_time::{Duration, Instant, Timer};
use log::{error, info};
use tower::radio::net::PEER_KEX_TIME;
use tower::{app, board::Board, stack};
use tower_net::handshake::{Ephemeral, Purpose, Role, Transcript, key_schedule, shared_secret};

/// Parse a 64-hex-digit test vector (compile-time constants, so a typo fails the KAT loudly
/// rather than panicking: an invalid digit reads as 0 and the vector mismatches).
const fn h32(s: &str) -> [u8; 32] {
    const fn nib(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => 0,
        }
    }
    let b = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (nib(b[2 * i]) << 4) | nib(b[2 * i + 1]);
        i += 1;
    }
    out
}

const BASEPOINT: [u8; 32] = h32("0900000000000000000000000000000000000000000000000000000000000000");

// RFC 7748 §5.2 (scalar, input u-coordinate, output u-coordinate).
const V52: [([u8; 32], [u8; 32], [u8; 32]); 2] = [
    (
        h32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
        h32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
        h32("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"),
    ),
    (
        h32("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"),
        h32("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493"),
        h32("95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"),
    ),
];
// RFC 7748 §5.2 iterated test after one iteration (k = u = 9).
const ITER_1: [u8; 32] = h32("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079");
// RFC 7748 §6.1.
const ALICE_SK: [u8; 32] = h32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
const ALICE_PK: [u8; 32] = h32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
const BOB_SK: [u8; 32] = h32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
const BOB_PK: [u8; 32] = h32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
const SHARED: [u8; 32] = h32("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

// The pairing-v4 golden of `crates/net` (`handshake::tests::key_schedule_golden`, pinned against
// an independent Python reference): node = Alice, gateway = Bob, these addresses.
const NODE: u32 = 0x0000_00BB;
const GW: u32 = 0x2222_2222;
const GOLDEN_LINK_KEY: [u8; 16] = [
    0x4b, 0xb5, 0xa8, 0xb2, 0xa2, 0xa3, 0x32, 0xd8, 0x98, 0xd2, 0x58, 0x56, 0x1a, 0xf6, 0x66, 0xd5,
];
const GOLDEN_TAG_GW: [u8; 8] = [0xb8, 0x9a, 0x69, 0x62, 0x1a, 0x20, 0x44, 0x5d];
const GOLDEN_TAG_NODE: [u8; 8] = [0x3b, 0x64, 0x76, 0x4d, 0xbe, 0x84, 0xb0, 0x75];

/// The verdict words of a check: a value against its reference, or a property.
const VALUE: [&str; 2] = ["MATCH", "MISMATCH"];
const PROPERTY: [&str; 2] = ["PASS", "FAIL"];

/// Log one check (its verdict the last word, as the bench reads it) and fold it into the verdict.
fn check(pass: &mut bool, what: &str, ok: bool, words: [&str; 2]) {
    if ok {
        info!(target: "x25519", "{} {}", what, words[0]);
    } else {
        error!(target: "x25519", "{} {}", what, words[1]);
    }
    *pass &= ok;
}

/// Secrets and points as unlike each other as they get, for the comparison of their times. None of
/// the points is of small order: a refused result ends in another branch.
const UNLIKE: [([u8; 32], [u8; 32]); 6] = [
    ([0; 32], BASEPOINT),
    ([0xFF; 32], BASEPOINT),
    ([0; 32], [0xFF; 32]),
    ([0xFF; 32], [0xFF; 32]),
    ([0x55; 32], [0xAA; 32]),
    (ALICE_SK, BOB_PK),
];

/// The CPU cycles of one shared secret, with the interrupts off so that nothing else is counted.
fn cycles(secret: &[u8; 32], peer: &[u8; 32]) -> u32 {
    // SAFETY: nobody else uses the SysTick (embassy keeps the time with the RTC).
    let mut syst = unsafe { cortex_m::Peripherals::steal() }.SYST;
    syst.set_clock_source(SystClkSource::Core);
    syst.set_reload(0x00FF_FFFF); // counts down, 1.05 s at 16 MHz to the wrap
    syst.clear_current();
    syst.enable_counter();
    let taken = cortex_m::interrupt::free(|_| {
        let start = SYST::get_current();
        core::hint::black_box(shared_secret(secret, peer));
        start.wrapping_sub(SYST::get_current()) & 0x00FF_FFFF
    });
    syst.disable_counter();
    taken
}

async fn run(_b: Board) {
    let mut pass = true;
    info!(target: "x25519", "running RFC 7748 vectors");
    // Let the boot backlog drain first: the computations below block the executor.
    Timer::after_millis(200).await;

    for (i, (k, u, out)) in V52.iter().enumerate() {
        let what = if i == 0 {
            "RFC 7748 5.2 vector 1"
        } else {
            "RFC 7748 5.2 vector 2"
        };
        check(&mut pass, what, shared_secret(k, u) == Some(*out), VALUE);
        Timer::after_millis(10).await; // let the console flush between the blocking computations
    }
    check(
        &mut pass,
        "RFC 7748 5.2 iterated, 1 iteration",
        shared_secret(&BASEPOINT, &BASEPOINT) == Some(ITER_1),
        VALUE,
    );
    Timer::after_millis(10).await;

    // §6.1, with the scalar multiplication timed on Alice's public key.
    let t0 = Instant::now();
    let alice = Ephemeral::from_secret(&ALICE_SK);
    let t_mult = t0.elapsed();
    check(
        &mut pass,
        "RFC 7748 6.1 Alice public key",
        alice.public() == &ALICE_PK,
        VALUE,
    );
    Timer::after_millis(10).await;
    let bob = Ephemeral::from_secret(&BOB_SK);
    check(
        &mut pass,
        "RFC 7748 6.1 Bob public key",
        bob.public() == &BOB_PK,
        VALUE,
    );
    Timer::after_millis(10).await;
    check(
        &mut pass,
        "RFC 7748 6.1 shared secret, Alice side",
        shared_secret(&ALICE_SK, bob.public()) == Some(SHARED),
        VALUE,
    );
    Timer::after_millis(10).await;
    check(
        &mut pass,
        "RFC 7748 6.1 shared secret, Bob side",
        shared_secret(&BOB_SK, alice.public()) == Some(SHARED),
        VALUE,
    );
    Timer::after_millis(10).await;

    // The key schedule alone (golden), then the full critical path (shared secret + schedule +
    // tags) as each side runs it, with both sides agreeing.
    let transcript = Transcript {
        node_addr: NODE,
        gw_addr: GW,
        e_node: &ALICE_PK,
        e_gw: &BOB_PK,
    };
    let t0 = Instant::now();
    let schedule = key_schedule(Purpose::Pairing, &SHARED, &transcript);
    let t_schedule = t0.elapsed();
    check(
        &mut pass,
        "handshake: link key and both tags vs the golden",
        schedule.link_key() == &GOLDEN_LINK_KEY
            && schedule.tag(Role::Gateway) == &GOLDEN_TAG_GW
            && schedule.tag(Role::Node) == &GOLDEN_TAG_NODE,
        VALUE,
    );
    Timer::after_millis(10).await;
    let t0 = Instant::now();
    let at_gw = bob.session(Purpose::Pairing, alice.public(), Role::Gateway, NODE, GW);
    let t_handshake = t0.elapsed();
    Timer::after_millis(10).await;
    let at_node = alice.session(Purpose::Pairing, bob.public(), Role::Node, NODE, GW);
    let agree = match (&at_gw, &at_node) {
        (Some(g), Some(n)) => {
            g.link_key() == schedule.link_key()
                && n.link_key() == schedule.link_key()
                && n.verify(Role::Gateway, g.tag(Role::Gateway))
                && g.verify(Role::Node, n.tag(Role::Node))
        }
        _ => false,
    };
    check(
        &mut pass,
        "handshake: both sides agree on the key, accept each other's tag",
        agree,
        PROPERTY,
    );

    // The console's DMA takes bus cycles of its own: let it finish first.
    let (mut least, mut most) = (u32::MAX, 0);
    for (secret, peer) in &UNLIKE {
        tower::console::flush().await;
        Timer::after_millis(5).await;
        let taken = cycles(secret, peer);
        least = least.min(taken);
        most = most.max(taken);
    }
    info!(target: "x25519", "cycles: {} to {} over {} inputs", least, most, UNLIKE.len());
    check(
        &mut pass,
        "time: the same for every input",
        most - least <= 16,
        PROPERTY,
    );

    let ms = |d: Duration| d.as_micros() / 1000;
    let budget_ok = t_handshake < PEER_KEX_TIME;
    info!(
        target: "x25519",
        "timing: scalar mult {} ms, key schedule {} ms, handshake {} ms ({} the {} ms budget{})",
        ms(t_mult),
        ms(t_schedule),
        ms(t_handshake),
        if budget_ok { "within" } else { "over" },
        ms(PEER_KEX_TIME),
        if budget_ok { "" } else { ": raise PEER_KEX_TIME" }
    );

    // Let the verdicts above leave the wire first: a log line that finds the console queue full
    // is dropped (it holds some 20 lines), and the summary is the line the bench waits for.
    tower::console::flush().await;
    loop {
        let (used, total) = (stack::used(), stack::total());
        if pass {
            info!(
                target: "x25519",
                "all checks PASS (scalar mult {} ms, handshake {} ms, stack peak {} of {} B)",
                ms(t_mult),
                ms(t_handshake),
                used,
                total
            );
        } else {
            error!(
                target: "x25519",
                "some checks FAIL (scalar mult {} ms, stack peak {} of {} B)",
                ms(t_mult),
                used,
                total
            );
        }
        Timer::after_secs(5).await;
    }
}

app!(run);
