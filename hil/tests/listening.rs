//! HIL listening-node group: Dongle = `radio_gateway`, Core = `radio_actuator`, a taf
//! **listening** node (mains powered, receiver always on). The gateway sends such a node its queued
//! downlink at once instead of holding it for the node's next uplink (docs/firmware/taf.md, "Classes"):
//! here a property `Set` and a remote shell line each complete, end to end (queued on the gateway,
//! delivered, run, answered over the radio), within [`LISTEN_BUDGET`], with nothing waking the node.
//! Then the node's key is replaced (docs/firmware/radio.md, "Key renewal"), within [`RENEW_BUDGET`],
//! and the next command, under the new key, is as quick as those before.
//! Last the node restarts with a command waiting for it: that one arrives among the uplinks of its
//! start, and has to be as quick once the node is up.
//! The sleeping path is `gateway.rs` (a click wakes the node) and `sleeping.rs` (its own uplink).
//!
//! The band is the gateway's: its `band` setting, read with `Describe` and handed to the node with
//! its credentials, as in the other groups. On `us915` both ends hop (FCC §15.247): the node first
//! finds the gateway's hop schedule ([`LOCK_BUDGET`]) and then follows it, the gateway sends each
//! command in the current hop slot, and the group ends with a series of sets whose airtime must
//! have spread over the hop channels (`gateway status`).
//!
//! The Core board needs no Power Module and no strip: the relay (P0) and strip (P1) pins drive
//! nothing on a bare board, and the test reads the relay back from the node's own report.
//!
//! `#[ignore]`d: needs the bench + two boards in RF range; run with `just bench`.

use std::time::{Duration, Instant};

use tower_hil::{Console, Frame, Role, bench_or_fail, build_image, frame_text, replies};
use tower_protocol::mgmt::{Band, DeviceRole, MgmtOp, Provision, QueueId, TxOutcome};
use tower_protocol::msg::GatewayEvent;
use tower_protocol::props::{Class, actuator};
use tower_protocol::radio::{self, NodeCmd, NodeMsg};
use tower_protocol::table::Table;

/// Queued on the gateway to answered by the node. The bench measures about 0.7 s for an MQTT `set`
/// (one downlink, its ACK, the node's report); the budget leaves room for one retry.
const LISTEN_BUDGET: Duration = Duration::from_millis(2500);
/// A key renewal, asked to proved. The bench measures about 1.9 s on EU 868, most of it the two
/// boards' key agreements; the budget has room for a second exchange after a lost message.
const RENEW_BUDGET: Duration = Duration::from_secs(20);
/// US 915: a provisioned node's boot to its first uplink. It needs a pass of the gateway over the
/// rendezvous channel, up to a hop cycle (24 s) away; the budget has room for passes it does not
/// hear.
const LOCK_BUDGET: Duration = Duration::from_secs(100);
/// EU 868: the node's boot to its first uplink.
const BOOT_BUDGET: Duration = Duration::from_secs(20);
/// Restarts of the node with a command waiting for it, and how much later into the start (3 s of LED
/// signature) each command is queued than the one before. One restart on US 915, where each costs a
/// search for the hop schedule.
const RESTARTS: u16 = 5;
const RESTART_STEP: Duration = Duration::from_millis(500);
/// US 915: the sets of the closing series, and how long one may take when the air cost it an
/// attempt and the pause after it (at most one of the series may).
const SERIES: u16 = 24;
const SERIES_PATIENCE: Duration = Duration::from_secs(10);
/// US 915: how far the busiest hop channel's transmit airtime may stand above the mean after the
/// run. The beacons are even to one beacon (18 ms), a command's frame is about 16 ms and the run
/// sends under thirty: spread over the slots, a channel gets a few. On one fixed channel they
/// would add up to over 400 ms.
const EVEN_MARGIN_MS: f64 = 150.0;

/// Queue `cmd` for `node` on the gateway; the queue item's id.
fn queue(gw: &mut Console, req_id: u16, node: u32, cmd: &NodeCmd<'_>) -> u16 {
    queue_for(gw, req_id, node, cmd, 60)
}

/// The same, with the seconds the item may wait.
fn queue_for(gw: &mut Console, req_id: u16, node: u32, cmd: &NodeCmd<'_>, ttl_s: u16) -> u16 {
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_cmd(cmd, &mut env).expect("encode NodeCmd");
    let push = MgmtOp::QueuePush {
        node_addr: node,
        ttl_s,
        data: &env[..n],
    };
    gw.mgmt(req_id, &push).record::<QueueId>().expect("QueueId").item
}

/// The `set` of the relay, as the bridge sends it.
fn set_relay(value: i32) -> NodeCmd<'static> {
    NodeCmd::Set {
        table_mark: Table::standard_named("actuator")
            .expect("the app of this test")
            .mark(),
        id: actuator::POWER_RELAY,
        value,
    }
}

/// Read the gateway console from `t0` until queue item `item` was delivered and `answered` saw the
/// node's answer, or `budget` ran out. Returns (delivered, answered) times since `t0`. An attempt
/// that was not delivered is printed, not failed: the budget is the verdict (it has room for one
/// repeat, which on US 915 is an attempt of its own in the next hop slot).
fn await_round_trip(
    gw: &mut Console,
    t0: Instant,
    item: u16,
    node: u32,
    budget: Duration,
    answered: impl Fn(&NodeMsg<'_>) -> bool,
) -> (Option<Duration>, Option<Duration>) {
    let (mut delivered, mut answer) = (None, None);
    while (delivered.is_none() || answer.is_none()) && t0.elapsed() < budget {
        let left = budget.saturating_sub(t0.elapsed());
        let Some(frame) = gw.next(left).expect("gateway console read") else {
            break;
        };
        match &frame {
            Frame::Gateway(GatewayEvent::Downlink { item: i, outcome, .. }) if *i == item => {
                if *outcome == TxOutcome::Delivered {
                    delivered = Some(t0.elapsed());
                } else {
                    println!("queue item {item}: {outcome:?} at {:?}", t0.elapsed());
                }
            }
            Frame::Uplink {
                node_addr: src, data, ..
            } if *src == node && radio::decode_node_msg(data).is_ok_and(|m| answered(&m)) => {
                answer = Some(t0.elapsed());
            }
            _ => {}
        }
    }
    (delivered, answer)
}

/// Restart the node with a command waiting for it. The gateway announces the command in its ACK of the
/// node's first uplink (its `Info`) and sends it at once; the node, which has its full report to send,
/// must listen first. Sent at the same moment, both frames were lost, and the command took 2 to 5 s
/// more (T70). Leaves the relay on: every restart turns it off (`relay-boot`).
fn command_during_a_start(gw: &mut Console, node: &mut Console, node_addr: u32, round: u16, up_by: Duration) {
    // What the node still said before the restart.
    let _ = gw
        .collect_for(Duration::from_millis(500))
        .expect("gateway console read");
    node.reset_into_app().expect("reset node");
    std::thread::sleep(RESTART_STEP * u32::from(round));
    let set = set_relay(1);
    let item = queue_for(gw, 30 + round, node_addr, &set, 120);
    // The node listens for a moment before its first uplink, so the command can arrive even before that.
    let t0 = Instant::now();
    let (mut up, mut delivered, mut reported) = (None, None, None);
    while delivered.is_none() || reported.is_none() {
        let by = up.map_or(up_by, |up| up + LISTEN_BUDGET);
        let Some(frame) = gw
            .next(by.saturating_sub(t0.elapsed()))
            .expect("gateway console read")
        else {
            break;
        };
        match &frame {
            Frame::Gateway(GatewayEvent::Downlink { item: i, outcome, .. }) if *i == item => {
                if *outcome == TxOutcome::Delivered {
                    delivered = Some(t0.elapsed());
                } else {
                    println!("restart {round}: {outcome:?} at {:?}", t0.elapsed());
                }
            }
            Frame::Uplink {
                node_addr: src, data, ..
            } if *src == node_addr => {
                up.get_or_insert(t0.elapsed());
                if let Ok(NodeMsg::Report { values, .. }) = radio::decode_node_msg(data)
                    && values.contains(&(actuator::POWER_RELAY, 1))
                {
                    reported = Some(t0.elapsed());
                }
            }
            _ => {}
        }
    }
    println!("restart {round}: first uplink {up:?}, delivered {delivered:?}, reported {reported:?}");
    assert!(
        up.is_some(),
        "restart {round}: the node's first uplink within {up_by:?}"
    );
    assert!(
        delivered.is_some() && reported.is_some(),
        "restart {round}: the waiting command answered within {LISTEN_BUDGET:?} of the node's first uplink"
    );
}

/// US 915: a series of sets at uneven intervals, each in whatever hop slot is current, then the
/// gateway's own account of its transmit airtime per hop channel (`gateway status`). Every set
/// must be confirmed (all but one within the listening budget), every channel must have been
/// used, and the busiest must stand close to the mean: the commands went out on the hop schedule,
/// not on a channel of their own. Leaves the relay off.
fn even_channel_use(gw: &mut Console, node_addr: u32) {
    let (mut late, mut slowest) = (0, Duration::ZERO);
    for i in 0..SERIES {
        let value = i32::from(i % 2 == 0);
        let t0 = Instant::now();
        let item = queue(gw, 100 + i, node_addr, &set_relay(value));
        let (_, reported) = await_round_trip(
            gw,
            t0,
            item,
            node_addr,
            SERIES_PATIENCE,
            |m| matches!(m, NodeMsg::Report { values, .. } if values.contains(&(actuator::POWER_RELAY, value))),
        );
        let took = reported.unwrap_or_else(|| panic!("set {i} of the series was not confirmed"));
        late += u32::from(took > LISTEN_BUDGET);
        slowest = slowest.max(took);
        // Uneven pauses (0.1 to 0.7 s): the sets fall on slots all over the hop cycle.
        std::thread::sleep(Duration::from_millis(137 * u64::from(1 + i % 5)));
    }
    println!("series of {SERIES} sets: slowest {slowest:?}, {late} over {LISTEN_BUDGET:?}");
    assert!(
        late <= 1,
        "{late} sets of the series took longer than {LISTEN_BUDGET:?}"
    );

    // The gateway refreshes the figures every 10 s.
    let _ = gw
        .collect_for(Duration::from_secs(11))
        .expect("gateway console read");
    let text = gw.shell(200, "gateway status");
    let line = |name| replies::value(&text, name).unwrap_or_else(|| panic!("no `{name}` in {text:?}"));
    let channels = line("hop-channels");
    println!("hop channels: {channels}");
    let (used, of) = channels.split_once(" of ").expect("`N of M`");
    assert_eq!(used, of, "every hop channel was transmitted on");
    let airtime = |name| replies::number(&text, name).unwrap_or_else(|| panic!("no `{name}` in {text:?}"));
    let (max, mean) = (airtime("hop-airtime-max"), airtime("hop-airtime-mean"));
    assert!(
        max <= mean + EVEN_MARGIN_MS,
        "airtime per channel: max {max} ms is more than {EVEN_MARGIN_MS} ms above the mean {mean} ms"
    );
}

/// Switch the relay off, within the listening budget.
fn relay_off(gw: &mut Console, node_addr: u32, req_id: u16) {
    let t0 = Instant::now();
    let item = queue(gw, req_id, node_addr, &set_relay(0));
    let (_, off) = await_round_trip(
        gw,
        t0,
        item,
        node_addr,
        LISTEN_BUDGET,
        |m| matches!(m, NodeMsg::Report { values, .. } if values.contains(&(actuator::POWER_RELAY, 0))),
    );
    assert!(off.is_some(), "the relay went off within {LISTEN_BUDGET:?}");
}

#[test]
#[ignore = "requires the HIL bench (Dongle=gateway + Core=radio_actuator in RF range)"]
fn listening_node_takes_downlinks_at_once() {
    let bench = bench_or_fail();
    let gw_bin = build_image("app", "radio_gateway", "").expect("build gateway");
    bench.flash(Role::Dongle, &gw_bin).expect("flash gateway");
    let node_bin = build_image("app", "radio_actuator", "").expect("build radio_actuator");
    bench.flash(Role::Core, &node_bin).expect("flash radio_actuator");

    let mut gw = Console::open(&bench.dongle.serial).expect("open gateway console");
    let mut node = Console::open(&bench.core.serial).expect("open node console");
    gw.reset_into_app().expect("reset gateway");
    node.reset_into_app().expect("reset node");
    let _ = gw.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    let _ = node.wait_for(Duration::from_secs(10), |f| matches!(f, Frame::Hello { .. }));
    std::thread::sleep(Duration::from_millis(300)); // post-Hello boot-burst guard

    let gateway = gw.describe(1).expect("the gateway's Describe");
    assert!(matches!(gateway.role, DeviceRole::Gateway { .. }));
    let this = node.describe(1).expect("the node's Describe");
    assert!(matches!(this.role, DeviceRole::Node { .. }));
    let node_addr = this.addr;

    // Cable pairing as `tower nodes add --cable` does it, registered as a listening node (what the
    // bridge sets from the node's `NodeInfo`).
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).expect("no entropy source for the bench node key");
    gw.mgmt(
        2,
        &MgmtOp::NodeAdd {
            addr: node_addr,
            key,
            name: "bench",
            class: Class::Listening,
            tx_floor: 0,
            rx_floor: 0,
        },
    );
    node.mgmt(
        2,
        &MgmtOp::Provision(Provision {
            addr: None,
            gw_addr: gateway.addr,
            key,
            band: gateway.band,
            channel: gateway.channel,
        }),
    );
    node.resync();
    let ready = node
        .wait_for(Duration::from_secs(20), |f| {
            frame_text(f).is_some_and(|t| t.contains("paired with gateway"))
        })
        .expect("node console read");
    assert!(ready.is_some(), "node app up and paired after provisioning");

    // The node's first uplink (its `Info`). On US 915 it comes once the node has found the
    // gateway's hop schedule, which it then follows; before that nothing reaches it.
    let hopping = gateway.band == Band::Us915;
    let first_by = if hopping { LOCK_BUDGET } else { BOOT_BUDGET };
    let t0 = Instant::now();
    let first = gw
        .wait_for(
            first_by,
            |f| matches!(f, Frame::Uplink { node_addr: src, .. } if *src == node_addr),
        )
        .expect("gateway console read");
    println!(
        "band {}: the node's first uplink {:?} after its boot",
        gateway.band,
        t0.elapsed()
    );
    assert!(first.is_some(), "the node's first uplink within {first_by:?}");

    // Let the boot burst pass (the `Info` and the full report): wait for 3 s without an uplink
    // from the node, so what is measured below is the downlink alone.
    let quiet_by = Instant::now() + Duration::from_secs(30);
    loop {
        let frames = gw
            .collect_for(Duration::from_secs(3))
            .expect("gateway console read");
        if !frames
            .iter()
            .any(|f| matches!(f, Frame::Uplink { node_addr: src, .. } if *src == node_addr))
        {
            break;
        }
        assert!(Instant::now() < quiet_by, "the node never went quiet after boot");
    }

    // 1. A property set (MQTT `nodes/{addr}/set/power-relay`): delivered at once, confirmed by the
    //    node's report of the new value.
    let t0 = Instant::now();
    let item = queue(&mut gw, 10, node_addr, &set_relay(1));
    let (delivered, reported) = await_round_trip(
        &mut gw,
        t0,
        item,
        node_addr,
        LISTEN_BUDGET,
        |m| matches!(m, NodeMsg::Report { values, .. } if values.contains(&(actuator::POWER_RELAY, 1))),
    );
    println!("set power-relay: delivered {delivered:?}, reported {reported:?}");
    assert!(
        delivered.is_some(),
        "the set was delivered within {LISTEN_BUDGET:?}"
    );
    assert!(
        reported.is_some(),
        "the node reported the relay on within {LISTEN_BUDGET:?}"
    );

    // 2. A remote shell line (`tower nodes shell`): run and answered without a wake.
    let t0 = Instant::now();
    let item = queue(
        &mut gw,
        11,
        node_addr,
        &NodeCmd::Shell {
            epoch: 0x4849_4C01,
            cmd_id: 5,
            line: "node status",
        },
    );
    let (delivered, replied) = await_round_trip(
        &mut gw,
        t0,
        item,
        node_addr,
        LISTEN_BUDGET,
        |m| matches!(m, NodeMsg::Shell(c) if c.cmd_id == 5 && c.end.is_some()),
    );
    println!("remote shell: delivered {delivered:?}, replied {replied:?}");
    assert!(
        delivered.is_some(),
        "the shell line was delivered within {LISTEN_BUDGET:?}"
    );
    assert!(replied.is_some(), "the node answered within {LISTEN_BUDGET:?}");

    // 3. A new key for the node: asked at once, as it listens.
    let took = gw
        .renew_key(20, node_addr, RENEW_BUDGET)
        .expect("the node's key renewed");
    println!("key renewed in {took:?}");

    // The first command under the new key.
    relay_off(&mut gw, node_addr, 12);

    // 4. A command that waits for a node which restarts.
    let restarts = if hopping { 1 } else { RESTARTS };
    for round in 0..restarts {
        command_during_a_start(&mut gw, &mut node, node_addr, round, first_by);
    }
    relay_off(&mut gw, node_addr, 13);

    if hopping {
        even_channel_use(&mut gw, node_addr);
    }

    assert_eq!(gw.seq_gaps(), 0, "no frames lost on the gateway console");
}
