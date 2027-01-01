//! HIL extended group: the full example-matrix sweep the two-board bench can exercise
//! (docs/firmware/test-plan.md scope, beyond the committed smoke/radio groups).
//!
//! Single-board KATs (crypto, frame-codec edges) run on the Dongle slot, the two about the Core Module
//! itself (the sleep in STOP, a stuck I²C bus) on the Core slot; two-board RF scenarios (P2P, secure
//! ping, OTA pairing, bulk pull, rapid-fire ordering) use the `core` slot as the second radio peer: the bench's TOWER Core Module, alongside the TOWER
//! Radio Dongle. Both are flashed over the UART bootloader via their FTDI (`tower flash`), so the
//! J-Link/PPK2 wiring the power group needs is not required here.
//!
//! `#[ignore]`d like the other groups: `cargo test` only compiles them; run on the bench with
//! `just bench ext` (`--test-threads=1`; the serial ports are exclusive).

use std::time::{Duration, Instant};

use tower_hil::{Bench, Console, Frame, Role, bench_or_fail, build_image, frame_text};

/// Build an example (`features` empty = none; `build_image` always sets TOWER_FEATURES explicitly)
/// and flash it to the board in `role`, identity re-checked right before the erase. Sequential by
/// design: concurrent FTDI flashing is unreliable (docs/firmware/test-plan.md, section 3).
fn build_and_flash(bench: &Bench, role: Role, example: &str, features: &str) -> Result<(), String> {
    let bin = build_image("example", example, features)?;
    bench.flash(role, &bin)
}

/// The summary verdict a self-checking example logs when every check passed (firmware/AGENTS.md,
/// "Log messages"): the last word of a verdict line is `PASS`, `FAIL`, `MATCH` or `MISMATCH`.
const ALL_PASS: &str = "all checks PASS";
/// The verdict words that fail a KAT: any failed check or a failed summary.
const FAILS: &[&str] = &["FAIL", "MISMATCH"];

/// [`run_kat_on`] the Dongle, for a test that any board can run.
fn run_kat(example: &str, pass: &str, fails: &[&str], secs: u64) {
    run_kat_on(Role::Dongle, example, pass, fails, secs);
}

/// Flash a one-shot KAT to the board in `role`, reset, and await its verdict: pass only if a frame contains
/// `pass` AND none of `fails` (so a pass token that is the tail of a fail token, like `MATCH` in
/// `MISMATCH`, can never pass), fail fast on any frame containing one of `fails`. Tracks the
/// device's `Dropped` markers so a verdict lost to the console writer's drop-newest queue
/// (TX_RING) is diagnosed as such, not as "did it boot?". Also asserts gap-free transport (seq gaps ≠ writer drops:
/// the writer assigns seq at encode, so its drops surface ONLY via the Dropped marker).
fn run_kat_on(role: Role, example: &str, pass: &str, fails: &[&str], secs: u64) {
    let bench = bench_or_fail();
    build_and_flash(&bench, role, example, "").expect("build+flash KAT");

    let mut console = Console::open(&bench.board(role).serial).expect("open the board's console");
    console.reset_into_app().expect("reset the board into the app");

    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut dropped: u32 = 0;
    let mut verdict: Option<String> = None;
    while Instant::now() < deadline {
        match console.next(Duration::from_millis(500)).expect("console read") {
            Some(Frame::Dropped { count }) => dropped += count,
            Some(f) => {
                if let Some(t) = frame_text(&f)
                    && (t.contains(pass) || fails.iter().any(|n| t.contains(n)))
                {
                    verdict = Some(t.to_string());
                    break;
                }
            }
            None => {}
        }
    }

    let text = verdict.unwrap_or_else(|| {
        if dropped > 0 {
            panic!(
                "{example}: no verdict within {secs} s, and the device reported {dropped} \
                 dropped console frame(s); the verdict line likely fell to the writer's \
                 drop-newest queue (src/console.rs TX_RING); flush the console before it"
            )
        }
        panic!("{example}: no verdict within {secs} s; did it boot?")
    });
    assert!(
        text.contains(pass) && !fails.iter().any(|n| text.contains(n)),
        "{example} reported a failure: {text:?}"
    );
    assert_eq!(
        console.seq_gaps(),
        0,
        "{example}: transport dropped frames during the KAT"
    );
}

/// Parse the decimal number right after `key` in `text` (e.g. `resumed at ` -> 1025).
fn field_u64(text: &str, key: &str) -> Option<u64> {
    let rest = &text[text.find(key)? + key.len()..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Parse the 8 hex digits right after `key`, with or without a `0x` prefix (e.g. `paired node `
/// -> 0x000000bb in `paired node 0x000000bb, ...`, `key ` -> 0x1a2b3c4d in `key 1a2b3c4d`).
fn field_hex32(text: &str, key: &str) -> Option<u32> {
    let rest = &text[text.find(key)? + key.len()..];
    let rest = rest.strip_prefix("0x").unwrap_or(rest);
    u32::from_str_radix(rest.get(..8)?, 16).ok()
}

/// Whether a send outcome line reports a delivery (`#3 delivered (35 ms)`, `A: PING 3
/// delivered`): `delivered` is also the tail of `not delivered`, so that one is excluded.
fn delivered(text: &str) -> bool {
    text.contains("delivered") && !text.contains("not delivered")
}

/// net_persist's boot line, `TX counter resumed at 1025, reserve watermark 2049, last seen 0`:
/// the live counter follows `RESUMED`, the reserved watermark `WATERMARK`.
const RESUMED: &str = "TX counter resumed at ";
const WATERMARK: &str = "reserve watermark ";

/// The parsers above against the lines the examples log (host only: runs in a plain `cargo test`),
/// so a reworded log line fails here before it fails on the bench.
#[test]
fn parsers_read_the_example_lines() {
    let resumed = "TX counter resumed at 1025, reserve watermark 2049, last seen 0";
    assert!(resumed.starts_with(RESUMED));
    assert_eq!(field_u64(resumed, RESUMED), Some(1025));
    assert_eq!(field_u64(resumed, WATERMARK), Some(2049));

    let host = "paired node 0x000000bb, key 1a2b3c4d (first 4 bytes; address chosen by the node)";
    let joiner = "joined host 0x22222222 as 0x000000bb, key 1a2b3c4d (first 4 bytes; uid 0042001F-...)";
    assert_eq!(field_hex32(host, "paired node "), Some(0xbb));
    assert_eq!(field_hex32(joiner, " as "), Some(0xbb));
    assert_eq!(field_hex32(host, "key "), Some(0x1a2b_3c4d));
    assert_eq!(field_hex32(joiner, "key "), Some(0x1a2b_3c4d));

    assert!(delivered("#3 delivered (35 ms)"));
    assert!(!delivered("#3 not delivered, no ACK (1200 ms)"));
    assert!(delivered("A: PING 3 delivered"));
    assert!(!delivered("A: PING 3 not delivered (no ACK)"));

    // A pass token never matches inside its failing counterpart.
    assert!(!"FIPS-197 vector MISMATCH (AES-128 ECB)".contains("vector MATCH"));
    assert!("FIPS-197 vector MATCH (AES-128 ECB)".contains("vector MATCH"));
    assert!(!"frame limits, some checks FAIL".contains(ALL_PASS));
    assert!("frame limits, all checks PASS".contains(ALL_PASS));
    assert!(!FAILS.iter().any(|f| "frame limits, all checks PASS".contains(f)));
}

// ---------------------------------------------------------------------------
// Single-board KATs (Dongle slot)
// ---------------------------------------------------------------------------

/// L0 hardware AES vs the FIPS-197 App. B vector (key load, byte order, block compute).
#[test]
#[ignore = "requires the HIL bench (TOWER Radio Dongle on the fixture port)"]
fn ext_crypto_aes_kat() {
    // The verdict with the word before it, not a bare "MATCH" (the tail of a "MISMATCH").
    run_kat("crypto_aes_kat", "vector MATCH", FAILS, 8);
}

/// Frame codec + nonce + CCM loopback, incl. tamper + wrong-key rejection.
#[test]
#[ignore = "requires the HIL bench (TOWER Radio Dongle on the fixture port)"]
fn ext_crypto_frame_loopback() {
    // 12 s: the example re-emits its verdict every 5 s (the boot-burst copy can be a casualty
    // of the TX queue), so the window must cover at least one re-emission cycle.
    run_kat("crypto_frame_loopback", ALL_PASS, FAILS, 12);
}

/// The pairing-v4 crypto on the MCU: X25519 vs RFC 7748 §5.2 / §6.1, then the handshake golden
/// (link key, tags) the host tests pin; ~12 s of compute before the verdict,
/// which repeats every 5 s with the timing and the stack high-water.
#[test]
#[ignore = "requires the HIL bench (TOWER Radio Dongle on the fixture port)"]
fn ext_crypto_x25519_kat() {
    run_kat("crypto_x25519_kat", ALL_PASS, FAILS, 40);
}

/// Radio state machine recovery: must never wedge.
#[test]
#[ignore = "requires the HIL bench (TOWER Radio Dongle on the fixture port)"]
fn ext_edge_recovery() {
    run_kat("edge_recovery", ALL_PASS, FAILS, 25);
}

// ---------------------------------------------------------------------------
// The Core Module itself (Core slot)
// ---------------------------------------------------------------------------

/// The sleep of a node on batteries, with the cable in: the board takes its console down, goes to
/// STOP, and every wake (by the timer, by the radio's pin) keeps its event and runs at full speed,
/// the time base on the crystal's time.
#[test]
#[ignore = "requires the HIL bench (TOWER Core Module r2 on the fixture port)"]
fn ext_stop_wake() {
    run_kat_on(Role::Core, "stop_wake", ALL_PASS, FAILS, 30);
}

/// A sensor that holds the I²C bus is freed, 20 times, without a lost read.
#[test]
#[ignore = "requires the HIL bench (TOWER Core Module r2 on the fixture port)"]
fn ext_edge_i2c_stuck() {
    run_kat_on(Role::Core, "edge_i2c_stuck", ALL_PASS, FAILS, 30);
}

// ---------------------------------------------------------------------------
// Two-board RF scenarios (core slot = second Dongle as radio peer)
// ---------------------------------------------------------------------------

/// Bidirectional confirmed P2P: A pings (delivered), B receives + pongs (delivered),
/// A receives the pong: both directions of the half-duplex link with per-link keys.
#[test]
#[ignore = "requires the HIL bench (two TOWER boards in RF range)"]
fn ext_net_p2p_bidirectional() {
    let bench = bench_or_fail();
    let start = || {
        build_and_flash(&bench, Role::Dongle, "net_p2p", "role-peer-b").expect("flash peer B");
        build_and_flash(&bench, Role::Core, "net_p2p", "").expect("flash peer A");
        let mut a = Console::open(&bench.core.serial).expect("open A console");
        let mut b = Console::open(&bench.dongle.serial).expect("open B console");
        b.reset_into_app().expect("reset B");
        a.reset_into_app().expect("reset A");
        (a, b)
    };
    let (mut a, mut b) = start();
    // Their key is in the firmware, and each keeps the other's last counter: a board wiped since the
    // last run starts below it, and to the other one its frames are replays. Then both start anew.
    let replays = |c: &mut Console| {
        c.wait_for_text(Duration::from_secs(6), "replay from")
            .expect("console read")
    };
    if replays(&mut a) || replays(&mut b) {
        drop((a, b));
        println!("one board was wiped since the last run: wiping both");
        for role in [Role::Dongle, Role::Core] {
            build_and_flash(&bench, role, "kv_wipe", "").expect("flash kv_wipe");
            // Up to 5.2 s (docs/firmware/storage.md); it has no console to say that it is done.
            std::thread::sleep(Duration::from_secs(8));
        }
        (a, b) = start();
    }

    // A: confirmed PING delivered, and B's PONG received back. `delivered` is also the tail of
    // `not delivered`, so that one is excluded explicitly.
    let a_ping = a
        .wait_for(Duration::from_secs(30), |f| {
            frame_text(f).is_some_and(|t| t.contains("PING") && delivered(t))
        })
        .expect("A console read");
    assert!(a_ping.is_some(), "A never reported a delivered PING within 30 s");
    assert!(
        a.wait_for_text(Duration::from_secs(15), "A: rx")
            .expect("A console read"),
        "A never received B's PONG"
    );

    // B: received A's PING (auto-ACKed) and its own confirmed PONG delivered.
    assert!(
        b.wait_for_text(Duration::from_secs(15), "B: rx")
            .expect("B console read"),
        "B never logged A's PING"
    );
    let b_pong = b
        .wait_for(Duration::from_secs(15), |f| {
            frame_text(f).is_some_and(|t| t.contains("PONG") && delivered(t))
        })
        .expect("B console read");
    assert!(b_pong.is_some(), "B never reported a delivered PONG");
}

/// Full stack over the air: CCM-sealed DATA sent by the node, authenticated + decrypted by
/// the gateway (`authenticated from ...`), with no authentication failures in the capture window.
#[test]
#[ignore = "requires the HIL bench (two TOWER boards in RF range)"]
fn ext_net_secure_ping_auth() {
    let bench = bench_or_fail();
    build_and_flash(&bench, Role::Dongle, "net_secure_ping", "").expect("flash gateway");
    build_and_flash(&bench, Role::Core, "net_secure_ping", "role-node").expect("flash node");

    let mut node = Console::open(&bench.core.serial).expect("open node console");
    let mut gw = Console::open(&bench.dongle.serial).expect("open gateway console");
    gw.reset_into_app().expect("reset gateway");
    node.reset_into_app().expect("reset node");

    assert!(
        node.wait_for_text(Duration::from_secs(20), "sent counter")
            .expect("node console read"),
        "node never sent a sealed frame"
    );
    let frames = gw
        .collect_for(Duration::from_secs(15))
        .expect("gateway console read");
    let auth_ok = frames
        .iter()
        .filter_map(frame_text)
        .filter(|t| t.starts_with("authenticated from"))
        .count();
    let auth_fail = frames
        .iter()
        .filter_map(frame_text)
        .filter(|t| t.contains("authentication failed"))
        .count();
    assert!(
        auth_ok > 0,
        "gateway never authenticated a frame (frames: {frames:?})"
    );
    assert_eq!(auth_fail, 0, "gateway saw CCM auth failures");
}

/// OTA pairing (v4, X25519 key agreement: JOIN_REQ, JOIN_RESP, JOIN_CONFIRM): host opens a
/// window, joiner joins with its own address; both sides must log the SAME node address and the
/// same derived key prefix, and the joiner must never have seen a response that fails its tag.
#[test]
#[ignore = "requires the HIL bench (two TOWER boards in RF range)"]
fn ext_net_pairing_handshake() {
    let bench = bench_or_fail();
    build_and_flash(&bench, Role::Dongle, "net_pairing", "").expect("flash host (gateway role)");
    build_and_flash(&bench, Role::Core, "net_pairing", "role-node").expect("flash joiner");

    let mut host = Console::open(&bench.dongle.serial).expect("open host console");
    let mut joiner = Console::open(&bench.core.serial).expect("open joiner console");
    // Host first: it opens the pairing window the joiner's JOIN_REQ must land in.
    host.reset_into_app().expect("reset host");
    joiner.reset_into_app().expect("reset joiner");

    // The joiner logs `joined`, or `join failed` when the window passed unjoined. A response that
    // fails key confirmation is what a broken handshake looks like on a bench with only the two
    // boards: fail on it.
    let joined = joiner
        .wait_for(Duration::from_secs(70), |f| {
            frame_text(f).is_some_and(|t| {
                t.starts_with("joined host")
                    || t.contains("join failed")
                    || t.contains("failed key confirmation")
            })
        })
        .expect("joiner console read")
        .expect("joiner never concluded the handshake within 70 s");
    let jt = frame_text(&joined).unwrap_or("").to_string();
    assert!(
        jt.starts_with("joined host"),
        "the joiner did not pair with the host: {jt:?}"
    );

    let paired = host
        .wait_for(Duration::from_secs(10), |f| {
            frame_text(f).is_some_and(|t| t.starts_with("paired node"))
        })
        .expect("host console read")
        .expect("host never logged a `paired` line");
    let ht = frame_text(&paired).unwrap_or("").to_string();

    // No key travels on air: both ends DERIVE it, so the prefixes must agree (and differ per run).
    let host_key = field_hex32(&ht, "key ").expect("host `paired` line has no key prefix");
    let joiner_key = field_hex32(&jt, "key ").expect("joiner `joined` line has no key prefix");
    assert_eq!(
        host_key, joiner_key,
        "the two ends derived different keys: {ht:?} / {jt:?}"
    );

    // The joiner chooses its address; the host must have learned exactly that address (the host
    // logs `paired node 0x...`, the joiner `joined host 0x... as 0x...`).
    let host_addr = field_hex32(&ht, "paired node ").expect("host `paired` line has no address");
    let joiner_addr = field_hex32(&jt, " as ").expect("joiner `joined` line has no address");
    assert_eq!(
        host_addr, joiner_addr,
        "host installed a different node address than the joiner chose"
    );
}

/// Bulk pull: requester fetches the 200-byte blob in ≤64 B chunks and verifies the pattern.
#[test]
#[ignore = "requires the HIL bench (two TOWER boards in RF range)"]
fn ext_net_bulk_pull() {
    let bench = bench_or_fail();
    build_and_flash(&bench, Role::Dongle, "net_bulk", "").expect("flash sender (gateway role)");
    build_and_flash(&bench, Role::Core, "net_bulk", "role-node").expect("flash requester");

    let mut req = Console::open(&bench.core.serial).expect("open requester console");
    let mut snd = Console::open(&bench.dongle.serial).expect("open sender console");

    // RF flake tolerance: a chunked bulk session can die to a single lost window mid-air
    // (a failed fetch, observed once on 2026-07-05, clean on retry). The boards
    // are flashed once; a retry is just a re-reset + re-observe. ONLY that transport failure is
    // retried: a `MISMATCH` is corrupted data (never RF luck) and no verdict at all means the
    // requester never ran; both fail at once. One retry keeps a real regression loud: two
    // consecutive full-session failures is not RF luck.
    let mut last = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            eprintln!("HIL: bulk pull attempt 1 failed ({last:?}); resetting both boards for one retry");
        }
        snd.reset_into_app().expect("reset sender");
        req.reset_into_app().expect("reset requester");

        let verdict = req
            .wait_for(Duration::from_secs(40), |f| {
                frame_text(f).is_some_and(|t| {
                    t.contains("pattern MATCH") || t.contains("MISMATCH") || t.contains("fetch failed")
                })
            })
            .expect("requester console read")
            .expect("bulk pull: no verdict frame within 40 s; did the requester run?");
        let t = frame_text(&verdict).unwrap_or("");
        if t.contains("pattern MATCH") {
            assert!(t.contains("fetched 200 B "), "unexpected blob size: {t:?}");
            return;
        }
        assert!(
            t.contains("fetch failed"),
            "bulk pull returned corrupted data (not a flake): {t:?}"
        );
        last = t.to_string();
    }
    panic!("bulk pull failed twice in a row (not a flake): {last:?}");
}

/// Rapid-fire confirmed sends: the gateway must accept counters strictly monotonically:
/// an out-of-order or replayed counter is a latched `counters monotonic FAIL`.
#[test]
#[ignore = "requires the HIL bench (two TOWER boards in RF range)"]
fn ext_edge_rapid_monotonic() {
    let bench = bench_or_fail();
    build_and_flash(&bench, Role::Dongle, "edge_rapid", "").expect("flash gateway");
    build_and_flash(&bench, Role::Core, "edge_rapid", "role-node").expect("flash node");

    let mut gw = Console::open(&bench.dongle.serial).expect("open gateway console");
    gw.reset_into_app().expect("reset gateway");
    // Reset the node WITHOUT keeping its console open; the gateway capture is the assertion.
    Console::open(&bench.core.serial)
        .and_then(|mut node| node.reset_into_app())
        .expect("reset node");

    let frames = gw
        .collect_for(Duration::from_secs(30))
        .expect("gateway console read");
    let texts: Vec<&str> = frames.iter().filter_map(frame_text).collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains(" accepted, ") && t.contains("monotonic PASS")),
        "gateway never reported monotonic progress (saw: {texts:?})"
    );
    assert!(
        !texts.iter().any(|t| t.contains("monotonic FAIL")),
        "gateway accepted an out-of-order/replayed counter: {texts:?}"
    );
}

/// TX-counter persistence: across a reset, the counter must resume AT the persisted reserve
/// watermark (jump ahead, never reuse): the EEPROM anti-replay contract (docs/firmware/radio.md).
#[test]
#[ignore = "requires the HIL bench (TOWER Radio Dongle on the fixture port)"]
fn ext_net_persist_counter_resumes() {
    let bench = bench_or_fail();
    build_and_flash(&bench, Role::Dongle, "net_persist", "").expect("flash net_persist");

    // reset_into_app drops everything buffered while the chip is held in reset, so boot 1's banner
    // below can't be the post-flash boot's (which `tower flash` started before this console
    // attached); wm1 is boot 1's own watermark.
    let mut console = Console::open(&bench.dongle.serial).expect("open console");
    console.reset_into_app().expect("reset (boot 1)");

    let boot1 = console
        .wait_for(Duration::from_secs(10), |f| {
            frame_text(f).is_some_and(|t| t.starts_with(RESUMED))
        })
        .expect("console read")
        .expect("no counter resume line (boot 1)");
    let t1 = frame_text(&boot1).unwrap_or("").to_string();
    let cnt1 = field_u64(&t1, RESUMED).expect("boot 1: no TX counter");
    let wm1 = field_u64(&t1, WATERMARK).expect("boot 1: no watermark");
    assert!(
        wm1 > cnt1,
        "watermark must be reserved ahead of the live counter: {t1:?}"
    );

    // Let it burn a few counter values, then reboot and require the resume-at-watermark jump.
    assert!(
        console
            .wait_for_text(Duration::from_secs(10), "sent, TX counter now")
            .expect("read"),
        "net_persist never sent (boot 1)"
    );
    console.reset_into_app().expect("reset (boot 2)");

    let boot2 = console
        .wait_for(Duration::from_secs(10), |f| {
            frame_text(f).is_some_and(|t| t.starts_with(RESUMED))
        })
        .expect("console read")
        .expect("no counter resume line (boot 2)");
    let t2 = frame_text(&boot2).unwrap_or("").to_string();
    let cnt2 = field_u64(&t2, RESUMED).expect("boot 2: no TX counter");
    let wm2 = field_u64(&t2, WATERMARK).expect("boot 2: no watermark");
    assert!(
        cnt2 >= wm1,
        "boot 2 resumed at {cnt2}, BELOW boot 1's watermark {wm1}: counter reuse (replay hazard): {t2:?}"
    );
    assert!(wm2 > cnt2, "boot 2 watermark not re-reserved: {t2:?}");

    // Boot 1 took a peer's key on trial twice: once ended, once cut off by this reset. Neither may
    // cost the peer its replay lane (500), or frames recorded under its key would be fresh again.
    let lane = console
        .wait_for(Duration::from_secs(5), |f| {
            frame_text(f).is_some_and(|t| t.starts_with("peer lane: "))
        })
        .expect("console read")
        .expect("no peer lane line (boot 2)");
    assert_eq!(
        frame_text(&lane),
        Some("peer lane: 500 at boot, 0 on a trial key, 500 after it")
    );
}
