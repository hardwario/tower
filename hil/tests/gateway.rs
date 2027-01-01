//! HIL gateway group: the full gateway product path on two boards: Dongle =
//! `radio_gateway`, Core = `radio_button`. Exercises cable provisioning
//! (typed mgmt frames on both consoles), the transparent uplink bridge (typed
//! `Frame::Uplink` with a decodable `radio::NodeMsg`), the downlink queue with the
//! ACK-pending delivery window (remote shell round-trip), and the stream of `GatewayEvent`s.
//!
//! The node's "finger" is its `button simulate <ms>` shell command; the bench has no
//! actuator, and a simulated press runs the exact recognition + count/radio path a real
//! press does (a 100 ms press = a click: > debounce, < click-timeout).
//!
//! Sequential flash, sequential per-step captures. `#[ignore]`d: needs the bench +
//! two boards in RF range; run with `just bench` (`--test-threads=1`, exclusive ports).

use std::time::Duration;

use tower_hil::{Bench, Console, Frame, Role, bench_or_fail, build_image, frame_text, replies};
use tower_host::mgmt::DeviceInfoOwned;
use tower_protocol::mgmt::{
    Band, DeviceRole, MgmtOp, MgmtResult, NodeEntry, Provision, Provisioned, QueueId, TxOutcome,
};
use tower_protocol::msg::GatewayEvent;
use tower_protocol::props::{self, Class};
use tower_protocol::radio::{self, NodeCmd, NodeMsg};

/// Build a product app (`just build app <name>`, TOWER_FEATURES explicitly empty) and flash it to
/// the board in `role`, identity re-checked right before the erase.
fn build_and_flash_app(bench: &Bench, role: Role, app: &str) -> Result<(), String> {
    let bin = build_image("app", app, "")?;
    bench.flash(role, &bin)
}

/// What the device says of itself. The reply decoded, so its frame carried this harness's schema tag
/// (`Console` fails fast on another). It also carries the firmware version (so a host that missed the
/// Hello learns it).
fn describe(console: &mut Console) -> DeviceInfoOwned {
    let info = console.describe(1).expect("Describe");
    assert!(
        !info.firmware_version.is_empty(),
        "no firmware version in DeviceInfo"
    );
    info
}

/// The whole product story, one flow: provision over the cable, bridge a simulated
/// click, run a remote shell command through the downlink queue, see stats flow.
#[test]
#[ignore = "requires the HIL bench (Dongle=gateway + Core=radio_button in RF range)"]
fn gateway_bridges_push_button_end_to_end() {
    let bench = bench_or_fail();

    build_and_flash_app(&bench, Role::Dongle, "radio_gateway").expect("flash gateway");
    build_and_flash_app(&bench, Role::Core, "radio_button").expect("flash radio_button");

    let mut gw = Console::open(&bench.dongle.serial).expect("open gateway console");
    let mut node = Console::open(&bench.core.serial).expect("open node console");
    // Each reset drops pre-reset input while the chip is held in reset and re-baselines seq.
    gw.reset_into_app().expect("reset gateway");
    node.reset_into_app().expect("reset node");
    // Both boots settle (Hello + possible compaction stall).
    let _ = gw.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    let _ = node.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    std::thread::sleep(Duration::from_millis(300)); // post-Hello boot-burst guard

    // --- role probes (the same check `tower gateway` / `nodes add --cable` gate on) ---
    let gateway = describe(&mut gw);
    assert!(matches!(gateway.role, DeviceRole::Gateway { .. }));
    let this = describe(&mut node);
    assert!(matches!(this.role, DeviceRole::Node { .. }));
    let node_addr = this.addr;

    // --- cable pairing: host-minted key, gateway-first registration, then Provision ---
    // Fresh for every run, exactly like `tower nodes add --cable`: the bench re-provisions the
    // same node, often after an EEPROM wipe, and a fixed key would restart the node's TX counter
    // under it each time (the same `(key, src, counter)` nonces sealed over different payloads).
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).expect("no entropy source for the bench node key");
    gw.mgmt(
        2,
        &MgmtOp::NodeAdd {
            addr: node_addr,
            key,
            name: "bench",
            class: Class::Sleeping,
            tx_floor: 0,
            rx_floor: 0,
        },
    );
    let provisioned = node.mgmt(
        2,
        &MgmtOp::Provision(Provision {
            addr: None,
            gw_addr: gateway.addr,
            key,
            band: gateway.band,
            channel: gateway.channel,
        }),
    );
    assert_eq!(
        provisioned.record::<Provisioned>().expect("Provisioned record"),
        Provisioned { addr: node_addr }
    );

    // The node reboots into its new identity; wait for the fresh Hello.
    node.resync();
    let hello = node
        .wait_for(Duration::from_secs(12), |f| matches!(f, Frame::Hello { .. }))
        .expect("node console read");
    assert!(hello.is_some(), "node rebooted after provisioning");
    // Wait for the app itself, not a fixed delay: the shell answers during the 3 s boot signature,
    // but the app's start-up after it holds the executor for ~100 ms, and a 100 ms simulated press
    // sent before then ends before the button task could debounce it (no event at all). The app
    // announces itself with its state line once its main loop is about to run.
    let ready = node
        .wait_for(Duration::from_secs(8), |f| {
            frame_text(f).is_some_and(|t| t.contains("paired with gateway"))
        })
        .expect("node console read");
    assert!(ready.is_some(), "node app up and paired after provisioning");
    // The node's first uplink (its `Info`). On US 915 it comes once the node has found the gateway's
    // hop schedule (up to 48 s, twice that when the first pass misses): a click before that waits
    // as long, and nothing is wrong.
    let first_by = Duration::from_secs(if gateway.band == Band::Us915 { 100 } else { 10 });
    let first = gw
        .wait_for(
            first_by,
            |f| matches!(f, Frame::Uplink { node_addr: src, .. } if *src == node_addr),
        )
        .expect("gateway console read");
    assert!(first.is_some(), "the node's first uplink within {first_by:?}");
    // A paired node takes a press within 3 s of its start as the power-up gesture's (pairing, reset;
    // docs/firmware/taf.md), not a click: let that window close first.
    std::thread::sleep(Duration::from_millis(3500));

    // --- uplink bridge: a simulated click must surface as a typed Uplink on the gateway ---
    node.send_shell(10, "button simulate 100").expect("sim click");
    let uplink = gw
        .wait_for(Duration::from_secs(10), |f| {
            matches!(f, Frame::Uplink { node_addr: src, data, .. }
                if *src == node_addr
                && matches!(radio::decode_node_msg(data), Ok(NodeMsg::Event { id: props::common::BUTTON, value: 2, count: 1, .. })))
        })
        .expect("gateway console read");
    assert!(uplink.is_some(), "gateway forwarded the click (count=1) verbatim");

    // --- downlink queue + remote shell: enqueue, deliver on the next wake, reply ---
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_cmd(
        &NodeCmd::Shell {
            epoch: 0x4849_4C00,
            cmd_id: 77,
            line: "system settings get sample-period",
        },
        &mut env,
    )
    .expect("encode NodeCmd");
    let pushed = gw.mgmt(
        3,
        &MgmtOp::QueuePush {
            node_addr,
            ttl_s: 120,
            data: &env[..n],
        },
    );
    let item = pushed.record::<QueueId>().expect("QueueId").item;
    assert_ne!(item, 0);

    // Wake the node: another simulated click. Its uplink's ACK carries the pending
    // flag; the gateway delivers; the node executes and streams the reply back.
    node.send_shell(11, "button simulate 100").expect("sim click #2");
    let delivered = gw
        .wait_for(Duration::from_secs(10), |f| {
            matches!(f, Frame::Gateway(GatewayEvent::Downlink { item: i, outcome, .. })
                if *i == item && *outcome == TxOutcome::Delivered)
        })
        .expect("gateway console read");
    assert!(
        delivered.is_some(),
        "queued downlink delivered into the wake window"
    );

    let reply = gw
        .wait_for(Duration::from_secs(10), |f| {
            matches!(f, Frame::Uplink { node_addr: src, data, .. }
                if *src == node_addr
                && matches!(radio::decode_node_msg(data), Ok(NodeMsg::Shell(c)) if c.cmd_id == 77 && c.end.is_some()))
        })
        .expect("gateway console read");
    assert!(reply.is_some(), "remote shell reply chunks bridged back");

    // --- ambient stats stream (default 1 Hz) ---
    let stat = gw
        .wait_for(Duration::from_secs(5), |f| {
            matches!(f, Frame::Gateway(GatewayEvent::ChannelRssi { .. }))
        })
        .expect("gateway console read");
    assert!(stat.is_some(), "channel RSSI stats flowing");

    assert_eq!(gw.seq_gaps(), 0, "no frames lost on the gateway console");
}

/// Measured gateway stack **high-water** on its console-reachable deep paths, replacing the
/// ~7.5 KB estimate in the budget (docs/firmware/gateway.md) with a bench number. Fills the node registry
/// across all EEPROM buckets (each `NodeAdd` loads/rewrites one ~270 B bucket stack-local, the
/// deepest registry-codec path, and can trigger a KV compaction flip), pushes downlink-queue
/// items, and lists the whole registry (the mgmt-response chunking path over many entries), then
/// reads `system stack status` (painted at boot by `stack::paint`) and asserts the peak stays
/// under the 8 KB budget floor. Single board (the Dongle in the gateway role) so it is
/// deterministic; the radio-bridge path is separately exercised by
/// `gateway_bridges_push_button_end_to_end` (which reaches `net.send` on the same firmware).
/// Removes the nodes it registered at the end (best-effort), so runs don't accumulate them.
#[test]
#[ignore = "requires the HIL bench (Dongle in the gateway role)"]
fn gateway_stack_high_water_within_budget() {
    let bench = bench_or_fail();
    build_and_flash_app(&bench, Role::Dongle, "radio_gateway").expect("flash gateway");

    let mut gw = Console::open(&bench.dongle.serial).expect("open gateway console");
    gw.reset_into_app().expect("reset gateway");
    let _ = gw.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    std::thread::sleep(Duration::from_millis(300)); // post-Hello boot-burst guard

    // Confirm the role (only a gateway answers Describe with role = Gateway).
    assert!(matches!(describe(&mut gw).role, DeviceRole::Gateway { .. }));

    // Fill the registry across all three buckets (6 records each): 14 > 2 buckets, so the bucket
    // pack/unpack codec runs repeatedly and the KV store fills enough to flip.
    // A fixed key is fine here: these addresses never transmit, so nothing is ever sealed under
    // it (the gateway answers only uplinks, and the queued items wait for an uplink that never
    // comes).
    let key = [0x5Au8; 16];
    let n = 14u32;
    let mut req = 10u16;
    for i in 0..n {
        gw.mgmt(
            req,
            &MgmtOp::NodeAdd {
                addr: 0x1000_0000 + i,
                key,
                name: "n",
                class: Class::Sleeping,
                tx_floor: 0,
                rx_floor: 0,
            },
        );
        req += 1;
    }

    // Push a few downlink-queue items (the RAM queue-policy path).
    let env = [0u8; 8];
    for i in 0..4u32 {
        gw.mgmt(
            req,
            &MgmtOp::QueuePush {
                node_addr: 0x1000_0000 + i,
                ttl_s: 60,
                data: &env,
            },
        );
        req += 1;
    }

    // List the whole registry: a record a node over all N of them.
    let list = gw.mgmt(req, &MgmtOp::NodeList);
    let nodes = list.records::<NodeEntry>().expect("NodeList records").len();
    assert!(nodes >= n as usize, "NodeList returned {nodes} nodes");

    // Read the measured stack high-water and hold it to the 8 KB budget floor.
    let text = gw.shell(200, "system stack status");
    let bytes = |name| replies::number(&text, name).unwrap_or_else(|| panic!("no {name:?} line in:\n{text}"));
    let (used, total) = (bytes("used"), bytes("total"));

    eprintln!(
        "gateway stack high-water: {used} B used / {total} B total (after {n} NodeAdd + queue + NodeList)"
    );
    let gaps = gw.seq_gaps();

    // Best-effort cleanup BEFORE asserting: remove the nodes this test registered, so the
    // registry doesn't carry 14 phantoms into the next run (a near-full store slows the gateway's
    // boot (see `Console::describe`) and leaves only 2 of 16 slots). Deliberately NOT an EEPROM wipe:
    // its reboot's boot burst trips the seq-gap check (tried, reverted). Queued items for these
    // addrs expire on their 60 s TTL.
    for i in 0..n {
        req += 1;
        match gw.mgmt_roundtrip(
            req,
            &MgmtOp::NodeRemove {
                addr: 0x1000_0000 + i,
            },
            Duration::from_secs(6),
        ) {
            Ok(reply) if reply.result == MgmtResult::Ok => {}
            other => eprintln!("HIL: cleanup NodeRemove {i} → {other:?} (best-effort, continuing)"),
        }
    }

    assert!(
        used < 8192.0,
        "gateway stack high-water {used} B ≥ 8 KB budget floor: deep-path regression (total {total} B)"
    );
    assert_eq!(gaps, 0, "no frames lost on the gateway console");
}
