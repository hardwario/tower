//! HIL attack group: Dongle = `radio_gateway`, Core = `radio_control` (a listening node, so it hears
//! every frame of the attack), and a third board, `[rogue]` in the fixture, with the hostile
//! `examples/net_rogue.rs`: the same radio, and no key. docs/security-model.md claims what such a
//! board cannot do; here it tries, against the whole receive path of the product firmware (the
//! SPIRIT1 driver, the network layer, the app), which the fuzzers and the unit tests never see:
//!
//! 1. **Replay**: a relay switched on and off again is recorded, then sent again. The relay stays off
//!    and no old report comes out of the gateway a second time.
//! 2. **Forgery**: variants of the recording (flipped bits, higher counters, swapped addresses,
//!    other types, cut and padded). Nothing is accepted, and none of the higher counters makes
//!    either end refuse the real frames that follow.
//! 3. **Noise**: frames of random length and content.
//! 4. **Pairing in the node's name**, with the gateway's window closed and open: the registered node
//!    keeps its key.
//! 5. **Forged acknowledgements**, while the gateway does not know the node: the node must not take
//!    its reports for delivered.
//!
//! After each attack a real `set` has to be delivered and confirmed within the usual time, and
//! neither board may have restarted. Replays and refused pairing requests are logged, within their
//! rate limit; a frame that does not authenticate is dropped without a word.
//!
//! Skipped (with a note) on a bench without a `[rogue]` board. EU 868, channel 0: the rogue does not
//! follow a hop schedule. A test of its own is for a gateway on US 915 (`system settings set band=us915`),
//! and each of the two skips the other's band: **one forged hop beacon**, while the node looks for the
//! schedule, must not keep it from finding the real one.
//!
//! `#[ignore]`d: needs the bench + three boards in RF range; run with `just bench`.

use std::time::{Duration, Instant};

use tower_hil::{Bench, Console, Frame, Role, bench_or_fail, build_image, frame_text};
use tower_protocol::mgmt::{self, DeviceInfo, DeviceRole, MgmtOp, Provision, QueueId};
use tower_protocol::props::control;
use tower_protocol::radio::{self, NodeCmd, NodeMsg};
use tower_protocol::table::Table;

/// A `set` from the queue to the node's report, as in `listening.rs`: room for one retry.
const LISTEN_BUDGET: Duration = Duration::from_millis(2500);
/// The longest attack: a dozen frames in fifteen variants each.
const ATTACK_BUDGET: Duration = Duration::from_secs(60);
/// How long a node on US 915 looks for the hop schedule at most: a cycle and the start of its board.
const SCAN_BUDGET: Duration = Duration::from_secs(40);
/// The network layer warns at most once in 10 s per kind of refusal (`NET_LOG_INTERVAL_S`).
const LOG_INTERVAL: Duration = Duration::from_secs(10);

fn describe(console: &mut Console) -> DeviceInfoOwned {
    // 10 s: the first mgmt op after a reset (see gateway.rs).
    let (result, data) = console
        .mgmt_roundtrip(1, &MgmtOp::Describe, Duration::from_secs(10))
        .expect("Describe reply");
    assert_eq!(result, mgmt::MGMT_OK);
    let info = postcard::from_bytes::<DeviceInfo>(&data).expect("DeviceInfo record");
    DeviceInfoOwned {
        role: info.role,
        addr: info.addr,
        band: info.band,
        channel: info.channel,
    }
}

struct DeviceInfoOwned {
    role: DeviceRole,
    addr: u32,
    band: u8,
    channel: u8,
}

/// The two boards under attack and what they have shown so far.
struct Victims {
    gw: Console,
    node: Console,
    gw_addr: u32,
    node_addr: u32,
    /// The counter of the node's last uplink the gateway passed on.
    last_uplink: u32,
    /// The gateway's request and the shell's command numbers.
    next_id: u16,
}

impl Victims {
    fn id(&mut self) -> u16 {
        self.next_id += 1;
        self.next_id
    }

    /// What the gateway passes on: each of the node's uplinks once, in order. A replayed or forged
    /// one would repeat a counter or jump ahead of the node's own.
    fn check_uplinks(&mut self, frames: &[Frame]) {
        for f in frames {
            if let Frame::Uplink { src, counter, .. } = f
                && *src == self.node_addr
            {
                assert!(
                    *counter > self.last_uplink && *counter < self.last_uplink + 200,
                    "the gateway passed on counter {counter} after {}",
                    self.last_uplink
                );
                self.last_uplink = *counter;
            }
        }
    }

    /// Switch the relay from the gateway and wait for the node's report of it.
    fn set_relay(&mut self, on: bool) {
        let id = self.id();
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_cmd(
            &NodeCmd::Set {
                table: Table::standard_named("control").unwrap().mark(),
                id: control::POWER_RELAY,
                value: i32::from(on),
            },
            &mut env,
        )
        .expect("encode NodeCmd");
        let t0 = Instant::now();
        let push = MgmtOp::QueuePush {
            node_addr: self.node_addr,
            ttl: 60,
            data: &env[..n],
        };
        let (result, data) = self
            .gw
            .mgmt_roundtrip(id, &push, Duration::from_secs(4))
            .expect("QueuePush reply");
        assert_eq!(result, mgmt::MGMT_OK);
        let _ = postcard::from_bytes::<QueueId>(&data).expect("QueueId");
        let mut reported = false;
        while !reported {
            let left = LISTEN_BUDGET.saturating_sub(t0.elapsed());
            let frame = self.gw.next(left).expect("gateway console read");
            let frame = frame.unwrap_or_else(|| {
                panic!("the relay's report within {LISTEN_BUDGET:?} of the set");
            });
            reported = matches!(&frame, Frame::Uplink { src, data, .. }
                if *src == self.node_addr && matches!(radio::decode_node_msg(data),
                    Ok(NodeMsg::Report { values, .. }) if values.contains(&(control::POWER_RELAY, i32::from(on)))));
            self.check_uplinks(&[frame]);
        }
        let what = if on { "power-relay on" } else { "power-relay off" };
        let said = self.node.wait_for_text(Duration::from_secs(2), what);
        assert!(said.expect("node console read"), "the node's log says {what:?}");
    }

    /// One attack: `line` on the rogue's shell, until it says `done`; then both victims' consoles for
    /// that time. The node must not have switched its relay. Returns the lines of both.
    fn attacked(&mut self, rogue: &mut Rogue, line: &str) -> Seen {
        let t0 = Instant::now();
        rogue.run(line);
        let took = t0.elapsed();
        let gw = self
            .gw
            .collect_for(Duration::from_secs(2))
            .expect("gateway console");
        let node = self
            .node
            .collect_for(Duration::from_millis(500))
            .expect("node console");
        self.check_uplinks(&gw);
        let seen = Seen {
            took,
            gw: texts(&gw),
            node: texts(&node),
        };
        for l in &seen.node {
            assert!(!l.contains("power-relay"), "{line}: the node acted on it: {l}");
        }
        seen
    }
}

/// What the victims logged during an attack.
struct Seen {
    took: Duration,
    gw: Vec<String>,
    node: Vec<String>,
}

impl Seen {
    /// The refusals that say `what` were logged, and no more often than the rate limit has it.
    fn refused(&self, lines: &[String], what: &str) {
        let n = lines.iter().filter(|l| l.contains(what)).count();
        let most = 2 + (self.took.as_secs() / LOG_INTERVAL.as_secs()) as usize;
        assert!(
            (1..=most).contains(&n),
            "{n} lines say {what:?} in {:?}, 1 to {most} expected: {lines:?}",
            self.took
        );
    }
}

fn texts(frames: &[Frame]) -> Vec<String> {
    frames.iter().filter_map(frame_text).map(str::to_owned).collect()
}

struct Rogue {
    console: Console,
    next_id: u16,
}

impl Rogue {
    fn shell(&mut self, line: &str) {
        self.next_id += 1;
        let (result, text) = self
            .console
            .shell_roundtrip(self.next_id, line, Duration::from_secs(4))
            .expect("rogue shell reply");
        assert_eq!(result, 0, "{line}: {text}");
    }

    /// Run an attack to its end; it must have sent something, and not have run out of airtime.
    fn run(&mut self, line: &str) {
        self.shell(line);
        let done = self
            .console
            .wait_for(ATTACK_BUDGET, |f| {
                frame_text(f).is_some_and(|t| t.contains(": done, "))
            })
            .expect("rogue console read")
            .unwrap_or_else(|| panic!("{line}: not done within {ATTACK_BUDGET:?}"));
        let text = frame_text(&done).unwrap_or_default();
        println!("rogue {text}");
        assert!(
            !text.contains("done, 0 ") && !text.contains("cut short"),
            "{line}: {text}"
        );
    }

    fn expect(&mut self, what: &str, within: Duration) {
        let said = self.console.wait_for_text(within, what);
        assert!(
            said.expect("rogue console read"),
            "the rogue says {what:?} within {within:?}"
        );
    }
}

/// Flash the two victims, pair the node over the cable, and wait out its first reports.
/// Both boards with the product firmware, paired and quiet; `None` if the gateway is on another band.
fn victims(bench: &Bench, key: [u8; 16], band: u8) -> Option<Victims> {
    let gw_bin = build_image("app", "radio_gateway", "").expect("build gateway");
    bench.flash(Role::Dongle, &gw_bin).expect("flash gateway");
    let node_bin = build_image("app", "radio_control", "").expect("build radio_control");
    bench.flash(Role::Core, &node_bin).expect("flash radio_control");

    let mut gw = Console::open(&bench.dongle.serial).expect("open gateway console");
    let mut node = Console::open(&bench.core.serial).expect("open node console");
    gw.reset_into_app().expect("reset gateway");
    node.reset_into_app().expect("reset node");
    let _ = gw.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    let _ = node.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    std::thread::sleep(Duration::from_millis(300)); // post-Hello boot-burst guard

    let gateway = describe(&mut gw);
    assert_eq!(gateway.role, DeviceRole::Gateway);
    if gateway.band != band {
        println!("skipped: the gateway is on the other band");
        return None;
    }
    assert_eq!(gateway.channel, 0, "set the gateway's channel back");
    let this = describe(&mut node);
    assert_eq!(this.role, DeviceRole::Node);
    let mut v = Victims {
        gw,
        node,
        gw_addr: gateway.addr,
        node_addr: this.addr,
        last_uplink: 0,
        next_id: 1,
    };
    register(&mut v, key);
    let provision = MgmtOp::Provision(Provision {
        addr: None,
        gw_addr: v.gw_addr,
        key,
        band: gateway.band,
        channel: gateway.channel,
    });
    let (result, _) = v
        .node
        .mgmt_roundtrip(2, &provision, Duration::from_secs(4))
        .expect("Provision reply");
    assert_eq!(result, mgmt::MGMT_OK, "the node accepts the credentials");
    v.node.resync();
    let paired = v
        .node
        .wait_for_text(Duration::from_secs(20), "paired with gateway");
    assert!(
        paired.expect("node console read"),
        "the node is up and paired after provisioning"
    );

    // Its `Info` and first full report, then 3 s without a word. The counter goes on from an earlier
    // run's, so the first uplink sets where the count starts.
    let addr = v.node_addr;
    let first =
        v.gw.wait_for(
            SCAN_BUDGET,
            |f| matches!(f, Frame::Uplink { src, .. } if *src == addr),
        )
        .expect("gateway console read");
    let Some(Frame::Uplink { counter, .. }) = first else {
        panic!("no uplink from the node after its boot");
    };
    v.last_uplink = counter;
    let quiet_by = Instant::now() + Duration::from_secs(30);
    loop {
        let frames =
            v.gw.collect_for(Duration::from_secs(3))
                .expect("gateway console read");
        v.check_uplinks(&frames);
        if !frames.iter().any(|f| matches!(f, Frame::Uplink { .. })) {
            return Some(v);
        }
        assert!(
            Instant::now() < quiet_by,
            "the node never went quiet after its boot"
        );
    }
}

/// Put the node into the gateway's registry, as `tower nodes add --port` does.
fn register(v: &mut Victims, key: [u8; 16]) {
    let id = v.id();
    let add = MgmtOp::NodeAdd {
        addr: v.node_addr,
        key,
        name: "bench",
        flags: 0,
        tx_floor: 0,
        rx_floor: 0,
    };
    let (result, _) =
        v.gw.mgmt_roundtrip(id, &add, Duration::from_secs(6))
            .expect("NodeAdd reply");
    assert_eq!(result, mgmt::MGMT_OK, "the gateway registers the node");
}

#[test]
#[ignore = "requires the HIL bench + a third board ([rogue]) in RF range"]
fn rogue_board_gets_nothing_accepted_and_breaks_nothing() {
    let bench = bench_or_fail();
    if bench.rogue.is_none() {
        println!("skipped: no [rogue] board in the bench's fixture (hil.toml)");
        return;
    }
    let port = bench.flash_rogue().expect("flash the rogue board");
    let mut rogue = Rogue {
        console: Console::open(&port).expect("open the rogue's console"),
        next_id: 0,
    };
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).expect("no entropy source for the bench node key");
    let Some(mut v) = victims(&bench, key, mgmt::BAND_EU868) else {
        return;
    };
    let sessions = (v.gw.session_id(), v.node.session_id());
    let node_name = format!("0x{:08x}", v.node_addr);

    // The recording: on, off, each with its report and the acknowledgements.
    rogue.shell("rogue listen");
    rogue.expect("listening", Duration::from_secs(5));
    v.set_relay(true);
    v.set_relay(false);
    let to_node = format!("from 0x{:08x} to {node_name}", v.gw_addr);
    rogue.expect(&to_node, Duration::from_secs(5));
    rogue.expect("recorded 8: ", Duration::from_secs(5));

    println!("--- replay");
    let seen = v.attacked(&mut rogue, "rogue replay");
    seen.refused(&seen.gw, &format!("replay from {node_name} dropped"));
    seen.refused(&seen.node, &format!("replay from 0x{:08x} dropped", v.gw_addr));
    v.set_relay(true);
    v.set_relay(false);

    println!("--- forgery");
    // The replay check comes after the authentication, so a frame that gets as far as "replay" was
    // taken for genuine: with a bit changed that the tag does not cover, say.
    let seen = v.attacked(&mut rogue, "rogue forge");
    for l in seen.gw.iter().chain(&seen.node) {
        assert!(
            !l.contains("replay from"),
            "a forged frame was authenticated: {l}"
        );
    }
    v.set_relay(true);
    v.set_relay(false);

    println!("--- noise");
    v.attacked(&mut rogue, "rogue noise");
    v.set_relay(true);
    v.set_relay(false);

    println!("--- pairing in the node's name");
    let join = format!("rogue join {node_name}");
    let seen = v.attacked(&mut rogue, &join);
    assert!(
        !seen.gw.iter().any(|l| l.contains("pairing")),
        "a request without a window is not even looked at: {:?}",
        seen.gw
    );
    let window = v.id();
    v.gw.mgmt_send(window, &MgmtOp::PairingOpen { window: 15 })
        .expect("send PairingOpen");
    let open = v.gw.wait_for_text(Duration::from_secs(10), "pairing window open");
    assert!(
        open.expect("gateway console read"),
        "the gateway opened its pairing window"
    );
    let seen = v.attacked(&mut rogue, &join);
    seen.refused(
        &seen.gw,
        &format!("join request from {node_name} refused: already registered"),
    );
    let (result, _) =
        v.gw.mgmt_reply(window, Duration::from_secs(30))
            .expect("PairingOpen reply");
    assert_eq!(result, mgmt::MGMT_TIMEOUT, "nobody paired in the window");
    v.set_relay(true);
    v.set_relay(false);

    println!("--- forged acknowledgements");
    // The gateway forgets the node, so nobody but the rogue answers it.
    let id = v.id();
    let remove = MgmtOp::NodeRemove { addr: v.node_addr };
    let (result, _) =
        v.gw.mgmt_roundtrip(id, &remove, Duration::from_secs(6))
            .expect("NodeRemove reply");
    assert_eq!(result, mgmt::MGMT_OK);
    rogue.shell("rogue ack on");
    rogue.expect("forged acknowledgements on", Duration::from_secs(5));
    let id = v.id();
    let (result, text) = v
        .node
        .shell_roundtrip(id, "button simulate 50", Duration::from_secs(4))
        .expect("button simulate reply");
    assert_eq!(result, 0, "button simulate: {text}");
    let lost = v
        .node
        .wait_for_text(Duration::from_secs(10), "not delivered (no ACK)");
    assert!(
        lost.expect("node console read"),
        "the node took a forged acknowledgement for the gateway's"
    );
    rogue.expect("ack: done, 3 frames sent", Duration::from_secs(5));
    let id = v.id();
    let (_, text) = v
        .node
        .shell_roundtrip(id, "node status", Duration::from_secs(4))
        .expect("node status reply");
    println!("node status: {}", text.trim());
    assert!(text.contains("(no answer to the last "), "node status: {text}");
    rogue.shell("rogue ack off");
    rogue.expect("forged acknowledgements off", Duration::from_secs(5));

    println!("--- registered again under the same key: the recording is still of no use");
    register(&mut v, key);
    let _ = v.node.collect_for(Duration::from_secs(3)).expect("node console");
    v.attacked(&mut rogue, "rogue replay");
    // The click above switched the relay on, and its report was lost. The node backs off after a
    // lost report, but not from the gateway's own word: the set is confirmed as fast as ever.
    v.set_relay(false);
    v.set_relay(true);
    v.set_relay(false);

    assert_eq!(
        (v.gw.session_id(), v.node.session_id()),
        sessions,
        "neither board restarted"
    );
    assert_eq!(v.gw.seq_gaps(), 0, "no frames lost on the gateway console");
}

#[test]
#[ignore = "requires the HIL bench + a third board ([rogue]) in RF range, the gateway on US 915"]
fn one_forged_hop_beacon_does_not_hide_the_gateway() {
    let bench = bench_or_fail();
    if bench.rogue.is_none() {
        println!("skipped: no [rogue] board in the bench's fixture (hil.toml)");
        return;
    }
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).expect("no entropy source for the bench node key");
    let Some(mut v) = victims(&bench, key, mgmt::BAND_US915) else {
        return;
    };
    let port = bench.flash_rogue().expect("flash the rogue board");
    let mut rogue = Rogue {
        console: Console::open(&port).expect("open the rogue's console"),
        next_id: 0,
    };
    let attack = format!("rogue beacon 0x{:08x}", v.gw_addr);
    for round in 1..=3 {
        // The node starts and looks for the schedule. If it is faster than the rogue, once more.
        let hit = (0..5).any(|_| {
            v.node.reset_into_app().expect("reset node");
            std::thread::sleep(Duration::from_secs(3));
            rogue.run(&attack);
            let early = v
                .node
                .wait_for_text(Duration::from_millis(500), "hop schedule locked");
            !early.expect("node console read")
        });
        assert!(hit, "the node found the schedule before each of five beacons");
        let t0 = Instant::now();
        let locked = v.node.wait_for_text(SCAN_BUDGET, "hop schedule locked");
        assert!(
            locked.expect("node console read"),
            "the node does not find its gateway after one forged beacon"
        );
        println!(
            "round {round}: found {:.1} s after it",
            t0.elapsed().as_secs_f32()
        );
        // A start takes the next block of counters: the count goes on from the last uplink of this one.
        let frames = v.gw.collect_for(Duration::from_secs(5)).expect("gateway console");
        for f in &frames {
            if let Frame::Uplink { src, counter, .. } = f
                && *src == v.node_addr
            {
                assert!(*counter > v.last_uplink, "{counter} after {}", v.last_uplink);
                v.last_uplink = *counter;
            }
        }
        v.node.resync();
        v.set_relay(true);
        v.set_relay(false);
    }
}
