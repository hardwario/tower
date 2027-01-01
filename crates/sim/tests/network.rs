//! A gateway and its nodes, simulated: one thing at a time.

mod common;

use common::Network;
use tower_protocol::mgmt::{Band, MgmtOp, MgmtResult, Provision, QueueId};
use tower_protocol::msg::{GatewayEvent, ShellResult};
use tower_protocol::props::{BUTTON_EVENTS, Class, index};
use tower_protocol::radio::{NodeCmd, NodeMsg, decode_node_msg};
use tower_protocol::table::Table;
use tower_sim::link::App;
use tower_sim::world::{Heard, MS, SECOND, World};

fn world(number: u64) -> World {
    World::new(env!("CARGO_BIN_EXE_sim-device"), number)
}

#[test]
fn a_node_pairs_and_its_button_reaches_the_host() {
    let mut w = world(1);
    let gateway = w.add(App::Gateway);
    let node = w.add(App::Button);
    w.run(5 * SECOND);
    let pairing = w.ask(gateway, MgmtOp::PairingOpen { window_s: 30 });
    w.run(SECOND);
    w.press(node, 5 * SECOND + SECOND / 2);
    let (result, _) = w
        .answer(gateway, 30 * SECOND, pairing)
        .expect("the pairing has an answer");
    assert_eq!(result, MgmtResult::Ok);
    w.run(10 * SECOND);
    w.press(node, SECOND / 10);
    let addr = w.addr(node);
    let up = w.hear(gateway, 2 * SECOND, |h| {
        matches!(h, Heard::Uplink { node_addr, .. } if *node_addr == addr).then_some(())
    });
    assert!(up.is_some(), "no uplink");
    w.check();
}

/// A renewal ends with the node's "saved", by which the gateway drops the old key. Lost, it leaves the
/// gateway with two keys for a node that listens and has nothing to say: the command that comes next finds
/// out which of them the node has.
#[test]
fn a_renewals_lost_end_does_not_keep_a_command_from_a_listening_node() {
    for us915 in [false, true] {
        let mut net = Network::new(2, us915, &[App::Actuator]);
        let node = net.nodes[0].id;
        net.renew(0);
        let renewed =
            |h: &Heard| matches!(h, Heard::Log { text, .. } if text == "link key renewed").then_some(());
        assert!(
            net.w.hear(node, 60 * SECOND, renewed).is_some(),
            "the node has no new key"
        );
        net.w.faults.loss = 100;
        net.w.run(5 * SECOND);
        net.w.faults.loss = 0;
        let from = net.w.now;
        assert!(
            net.set(0, 7, 60 * SECOND),
            "us915 {us915}: the command does not arrive"
        );
        println!("us915 {us915}: {} ms", (net.w.now - from) / MS);
        net.w.check();
    }
}

/// On US 915 a node keeps its gateway's hop schedule through a sleep. After a restart of the gateway it is
/// another one: the first press of the button has to find it.
#[test]
fn the_first_click_after_a_restart_of_a_hopping_gateway_arrives() {
    let mut net = Network::new(3, true, &[App::Button]);
    assert!(net.click(0, 60 * SECOND), "a click before the restart");
    net.w.run(20 * SECOND);
    net.w.reset(net.gateway);
    net.w.run(20 * SECOND);
    let from = net.w.now;
    assert!(net.click(0, 60 * SECOND), "the first click after the restart");
    println!("{} ms", (net.w.now - from) / MS);
    net.w.check();
}

/// The pairing hold on a node whose gateway is gone, after the presses it already lost: a node that looks
/// for the hop schedule does not make its button wait for that.
#[test]
fn a_hopping_node_without_its_gateway_pairs_when_its_button_is_held() {
    let mut net = Network::new(4, true, &[App::Button]);
    assert!(net.click(0, 60 * SECOND), "a click with the gateway there");
    net.w.run(20 * SECOND);
    net.w.faults.loss = 100;
    for held in 0..12 {
        if held >= 8 {
            // Clicks that wait: the first one's send has looked for the schedule (28 s), the next one's
            // does when the hold begins. It ends for that, and so must those of the others.
            for _ in 0..4 {
                net.w.press(net.nodes[0].id, 100 * MS);
                net.w.run(400 * MS);
            }
            net.w.run(32 * SECOND + held * 90 * MS);
        } else if held >= 4 {
            // It is in the middle of looking for the schedule, for a click: the five seconds count from
            // the press all the same, not from when the node gets to it.
            net.w.press(net.nodes[0].id, 100 * MS);
            net.w.run(9 * SECOND + held * 90 * MS);
        }
        net.w.press(net.nodes[0].id, 5_500 * MS);
        let pairing =
            |h: &Heard| matches!(h, Heard::Log { text, .. } if text.starts_with("pairing")).then_some(());
        let from = net.w.now;
        let begun = net.w.hear(net.nodes[0].id, 10 * SECOND, pairing);
        assert!(begun.is_some(), "hold {held} did not start a pairing");
        println!("hold {held}: {} ms", (net.w.now - from) / MS);
        net.w.run(120 * SECOND);
        for _ in 0..held.min(3) {
            net.click(0, 40 * SECOND);
        }
    }
}

/// The same right after a start: the node looks for the schedule for its `Info`, and four clicks wait. Each
/// ends its look for the hold, and none may take the moment at which the five seconds are over, nor may the
/// next try of the `Info`. (Found on a board: a click's look that began at 4.9 s went on for a second, and
/// the button was up by then.)
#[test]
fn a_pairing_hold_is_not_missed_behind_waiting_clicks() {
    let mut net = Network::new(5, true, &[App::Button]);
    net.w.faults.loss = 100;
    for hold in 0..24 {
        net.w.reset(net.nodes[0].id);
        net.w.run(6 * SECOND);
        for _ in 0..4 {
            net.w.press(net.nodes[0].id, 100 * MS);
            net.w.run(1_300 * MS);
        }
        net.w.run(SECOND + hold * 45 * MS);
        net.w.press(net.nodes[0].id, 5_500 * MS);
        let begun = net.w.hear(net.nodes[0].id, 7 * SECOND, |h| match h {
            Heard::Log { text, .. } if text.starts_with("pairing: looking") => Some(()),
            _ => None,
        });
        assert!(begun.is_some(), "hold {hold} did not start a pairing");
    }
}

/// A beacon proves nothing: whoever knows the gateway's address can make one. A single one, with the
/// highest session number there is, must not keep a node from its gateway for longer than the search for
/// the schedule takes, whether the node follows the gateway just then or looks for it.
#[test]
fn a_forged_beacon_does_not_keep_a_node_from_its_gateway() {
    for looking in [false, true] {
        let mut net = Network::new(5, true, &[App::Actuator]);
        let node = net.nodes[0].id;
        assert!(net.set(0, 1, 60 * SECOND), "a command before the attack");
        if looking {
            // The node starts again and waits on the common channel for the gateway to come by.
            net.w.reset(node);
            net.w.run(SECOND);
            while !net.w.forge_beacon(node, u32::MAX, 1) {
                net.w.run(10 * MS);
            }
        } else {
            // It follows the gateway: the beacon of the next slot, just before the real one.
            let last = net.w.last_beacon();
            assert!(net.w.run_until(SECOND, |w| w.last_beacon() != last));
            net.w.run(292 * MS);
            assert!(net.w.forge_beacon(node, u32::MAX, 1), "the node does not listen");
        }
        let from = net.w.now;
        net.w.run(SECOND);
        assert!(net.set(0, 0, 90 * SECOND), "looking {looking}: the node is lost");
        println!("looking {looking}: {} ms", (net.w.now - from) / MS);
        net.w.check();
    }
}

/// Nodes added in a row: the next window opens as soon as the host hears of the first pairing, while that
/// node still waits for the answer that makes it keep its key. Until it came, that window must answer it.
#[test]
fn nodes_paired_in_a_row_all_keep_their_keys() {
    for us915 in [false, true] {
        let mut net = Network::new(4, us915, &[App::Button, App::Actuator]);
        let gateway = net.gateway;
        for i in 0..2 {
            let addr = net.nodes[i].addr;
            let removal = net.w.ask(gateway, MgmtOp::NodeRemove { addr });
            assert!(net.w.answer(gateway, SECOND, removal).is_some());
        }
        for i in 0..2 {
            let window = net.w.ask(gateway, MgmtOp::PairingOpen { window_s: 60 });
            // The window is open for a while: somebody walks to the next node.
            net.w.run(i as u64 * 30 * SECOND);
            net.w.shell(net.nodes[i].id, "node pair");
            let answer = net.w.answer(gateway, 70 * SECOND, window);
            assert_eq!(
                answer.map(|(result, _)| result),
                Some(MgmtResult::Ok),
                "us915 {us915}: node {i} does not pair"
            );
        }
        net.w.run(40 * SECOND);
        for i in 0..2 {
            assert!(
                net.click_again(i, 60 * SECOND),
                "us915 {us915}: node {i} does not work"
            );
        }
        net.w.check();
    }
}

/// Two nodes asked at the same moment answer at the same moment, five frames each, and talk over each
/// other and over the gateway: both answers arrive whole all the same. (With 5 tries a frame, one
/// answer in 80 was cut short on EU 868.)
#[test]
fn two_nodes_answer_at_once() {
    // EU 868 has the collisions: on US 915 a node's retry waits for another channel. A round a minute
    // stays within its duty cycle.
    for (us915, rounds, gap) in [(false, 40, 60 * SECOND), (true, 10, 30 * SECOND)] {
        let mut net = Network::new(6, us915, &[App::Actuator, App::Actuator]);
        net.w.run(40 * SECOND);
        let (gateway, nodes) = (net.gateway, [net.nodes[0].addr, net.nodes[1].addr]);
        for cmd_id in 1..=rounds {
            let line = "system settings print";
            let from = net.w.heard.len();
            let end = net.w.now + gap;
            let mut queued = Vec::new();
            for (i, &node) in nodes.iter().enumerate() {
                let command = NodeCmd::Shell {
                    epoch: 1,
                    cmd_id,
                    line,
                };
                let push = net.command(i, &command, 60);
                // A host has one request at a board at a time.
                let (result, id) = net.w.answer(gateway, SECOND, push).expect("no answer");
                assert_eq!(result, MgmtResult::Ok, "us915 {us915}: not queued");
                let id: QueueId = postcard::from_bytes(&id).unwrap();
                queued.push((node, id.item));
            }
            // The bridge withdraws a command from the queue once its answer begins.
            while let Some(k) = net.w.hear(gateway, 10 * SECOND, |h| match h {
                Heard::Uplink { node_addr, data, .. }
                    if matches!(decode_node_msg(data), Ok(NodeMsg::Shell(_))) =>
                {
                    queued.iter().position(|(addr, _)| addr == node_addr)
                }
                _ => None,
            }) {
                let (node_addr, item) = queued.remove(k);
                let item = Some(item);
                let drop = net.w.ask(gateway, MgmtOp::QueueDrop { node_addr, item });
                net.w.answer(gateway, 2 * SECOND, drop);
                if queued.is_empty() {
                    break;
                }
            }
            net.w.run(end.saturating_sub(net.w.now));
            for addr in nodes {
                let (mut next, mut whole) = (0, false);
                for (_, id, heard) in &net.w.heard[from..] {
                    let Heard::Uplink { node_addr, data, .. } = heard else {
                        continue;
                    };
                    // A frame after the last one is the node's word that it ran this command already.
                    if *id == gateway
                        && *node_addr == addr
                        && let Ok(NodeMsg::Shell(c)) = decode_node_msg(data)
                        && c.cmd_id == cmd_id
                        && c.chunk == next
                        && !whole
                    {
                        next += 1;
                        whole = c.end.is_some();
                    }
                }
                assert!(
                    whole,
                    "us915 {us915}: the answer {cmd_id} of {addr:#010x} ends after {next} frames"
                );
            }
        }
        net.w.check();
    }
}

/// The mains comes back: the gateway and six switches start at the same moment, and what they have to say
/// collides. All the same the host has the whole picture soon: an `Info` and three reports of each. (With
/// the same wait before every node's next try, some were not heard within three minutes on US 915.)
#[test]
fn a_power_cut_leaves_nobody_silent() {
    for (us915, limit) in [(false, 60), (true, 150)] {
        let mut net = Network::new(7, us915, &[App::Actuator; 6]);
        net.w.run(60 * SECOND);
        for cut in 0..4 {
            for id in 0..=net.nodes.len() {
                net.w.reset(id);
            }
            let from = net.w.heard.len();
            net.w.run(limit * SECOND);
            for node in &net.nodes {
                // The reports after an `Info`, up to the three that are everything.
                let mut reports = None;
                for (_, id, heard) in &net.w.heard[from..] {
                    let Heard::Uplink { node_addr, data, .. } = heard else {
                        continue;
                    };
                    if *id != net.gateway || *node_addr != node.addr || reports == Some(3) {
                        continue;
                    }
                    match decode_node_msg(data) {
                        Ok(NodeMsg::Info(_)) => reports = Some(0),
                        Ok(NodeMsg::Report { .. }) => reports = reports.map(|n| n + 1),
                        _ => {}
                    }
                }
                assert_eq!(reports, Some(3), "us915 {us915}: cut {cut}, {:#010x}", node.addr);
            }
        }
        net.w.check();
    }
}

/// A node tells the host what it reports and takes (`NodeCmd::Table`): the table its `Info` names arrives
/// whole, on either band, from a node that sleeps and from one that listens; and with a frame in three
/// lost too, asked for again from where it stopped.
#[test]
fn a_node_describes_itself() {
    for us915 in [false, true] {
        let mut net = Network::new(11, us915, &[App::Button, App::Actuator]);
        net.w.run(60 * SECOND);
        for (i, app) in ["button", "actuator"].into_iter().enumerate() {
            let standard = Table::standard_named(app).unwrap();
            let (table, asked) = net.table(i, 120 * SECOND).expect("no table");
            assert_eq!(table, standard.bytes, "us915 {us915}: {app}");
            assert_eq!(asked, 1, "us915 {us915}: {app}");

            net.w.faults.loss = 33;
            let (table, _) = net.table(i, 1200 * SECOND).expect("no table with losses");
            assert_eq!(table, standard.bytes, "us915 {us915}: {app}, with losses");
            net.w.faults.loss = 0;
            net.w.run(60 * SECOND);

            net.w.reset(net.nodes[i].id);
            let named = net.hear_node(i, 90 * SECOND, |m| match m {
                NodeMsg::Info(info) => Some(info.table),
                _ => None,
            });
            assert_eq!(named, Some(standard.fingerprint), "us915 {us915}: {app}");
        }
        net.w.check();
    }
}

/// A value made for another app's table (the board was flashed since) changes nothing: the node says what it
/// has instead. All it says carries the mark of its own table.
#[test]
fn a_set_for_another_app_is_not_taken() {
    let mut net = Network::new(12, false, &[App::Button, App::Actuator]);
    net.w.run(60 * SECOND);
    for i in 0..2 {
        let mark = net.nodes[i].mark();
        let (id, min, max) = net.nodes[i].property();
        assert!(net.set(i, max, 60 * SECOND), "one for its own");
        net.w.run(60 * SECOND);
        let foreign = NodeCmd::Set {
            table_mark: mark ^ 1,
            id,
            value: min,
        };
        net.command(i, &foreign, 600);
        if !net.nodes[i].listens() {
            net.w.press(net.nodes[i].id, 100 * MS);
        }
        let said = net.hear_node(i, 60 * SECOND, |m| matches!(m, NodeMsg::Info(_)).then_some(()));
        assert!(said.is_some(), "node {i} says which table it has");
        let value = net.hear_node(i, 60 * SECOND, |m| match m {
            NodeMsg::Report { table_mark, values } => {
                assert_eq!(*table_mark, mark);
                values.iter().find(|(of, _)| *of == id).map(|(_, v)| *v)
            }
            _ => None,
        });
        assert_eq!(value, Some(max), "node {i} kept what it had");
    }
    net.w.check();
}

/// A click while the gateway restarts is lost, and what it did goes up soon all the same. (A relay switched
/// that way stood in its old state at the host for three minutes: the lost click put the reports off, and
/// nothing sent them but the next measurement after that.)
#[test]
fn a_lost_click_does_not_hold_back_the_reports() {
    for (us915, limit) in [(false, 40), (true, 90)] {
        let mut net = Network::new(8, us915, &[App::Actuator]);
        net.w.run(60 * SECOND);
        for round in 0..6 {
            net.w.reset(net.gateway);
            net.w.run(250 * MS);
            net.w.press(net.nodes[0].id, 100 * MS);
            let report = net.hear_node(0, limit * SECOND, |m| {
                matches!(m, NodeMsg::Report { .. }).then_some(())
            });
            assert!(report.is_some(), "us915 {us915}: round {round}");
            net.w.run(30 * SECOND);
        }
        net.w.check();
    }
}

/// The nodes that are there already go on while a pairing window is open: their events arrive, a command
/// reaches a node that listens, and the new node pairs in the middle of it. (The gateway once heard nobody
/// but the new node for that minute.)
#[test]
fn the_others_go_on_while_a_pairing_window_is_open() {
    for us915 in [false, true] {
        let mut net = Network::new(11, us915, &[App::Button, App::Actuator]);
        let new = net.w.add(App::Button);
        net.w.run(4 * SECOND);
        if us915 {
            net.shell(new, "system settings set band=us915");
            net.w.reset(new);
        }
        net.w.run(40 * SECOND);
        let (_, min, _) = net.nodes[1].property();
        let (mut clicks, mut sets) = (0, 0);
        for round in 0..5 {
            let joins = round == 4;
            let window = net.w.ask(net.gateway, MgmtOp::PairingOpen { window_s: 30 });
            net.w.run(SECOND);
            let opened = net.w.heard.len();
            if joins {
                net.w.shell(new, "node pair");
            }
            for i in 0..3 {
                let click = net.click(0, 4 * SECOND);
                // On US 915 the gateway stays with the node that pairs, for a few seconds: no turns then.
                clicks += u32::from(click || us915 && joins);
                sets += u32::from(net.set(1, min + 1 + (round * 3 + i) % 2, 4 * SECOND));
                net.w.run(SECOND);
            }
            net.w.run(30 * SECOND);
            let result = net.w.heard[opened..].iter().find_map(|(_, _, h)| match h {
                Heard::Mgmt { request, result, .. } if *request == window => Some(*result),
                _ => None,
            });
            assert_eq!(
                result,
                Some(if joins {
                    MgmtResult::Ok
                } else {
                    MgmtResult::Timeout
                }),
                "us915 {us915}, window {round}"
            );
        }
        assert_eq!((clicks, sets), (15, 15), "us915 {us915}: clicks and sets");
        net.w.check();
    }
}

/// A node that the gateway has already asks to pair (by its command; its button, while the gateway answers
/// it, is only a hold): the host hears of it, once, and the node goes on as before.
#[test]
fn the_host_hears_of_a_node_that_is_refused() {
    for us915 in [false, true] {
        let mut net = Network::new(12, us915, &[App::Button]);
        let addr = net.nodes[0].addr;
        let from = net.w.heard.len();
        net.w.ask(net.gateway, MgmtOp::PairingOpen { window_s: 30 });
        net.w.run(SECOND);
        net.w.shell(net.nodes[0].id, "node pair");
        net.w.run(90 * SECOND);
        let refused = net.w.heard[from..]
            .iter()
            .filter(|(_, _, h)| matches!(h, Heard::Gateway(GatewayEvent::JoinRefused { node_addr }) if *node_addr == addr))
            .count();
        assert_eq!(refused, 1, "us915 {us915}");
        assert!(
            net.click_again(0, 60 * SECOND),
            "us915 {us915}: no click after it"
        );
        net.w.check();
    }
}

/// A node that got its gateway over the cable looks for the next one on the same band: the cable sets the
/// `band` setting too. (A node provisioned for US 915 looked on EU 868, which is also out of its band.)
#[test]
fn a_node_paired_over_the_cable_pairs_over_the_air_later() {
    let mut net = Network::new(7, false, &[App::Button]);
    let (gateway, node, addr) = (net.gateway, net.nodes[0].id, net.nodes[0].addr);
    net.shell(gateway, "system settings set band=us915");
    net.w.reset(gateway);
    net.w.run(4 * SECOND);
    net.us915 = true;
    let gw_addr = net.w.addr(gateway);
    let key = [0x42; 16];
    for (board, request) in [
        (gateway, MgmtOp::NodeRemove { addr }),
        (
            gateway,
            MgmtOp::NodeAdd {
                addr,
                key,
                name: "",
                class: Class::Sleeping,
                tx_floor: 0,
                rx_floor: 0,
            },
        ),
        (
            node,
            MgmtOp::Provision(Provision {
                addr: None,
                gw_addr,
                key,
                band: Band::Us915,
                channel: 0,
            }),
        ),
    ] {
        let asked = net.w.ask(board, request);
        let (result, _) = net.w.answer(board, 20 * SECOND, asked).expect("no answer");
        assert_eq!(result, MgmtResult::Ok);
    }
    net.w.run(6 * SECOND);
    assert!(
        net.click_again(0, 60 * SECOND),
        "the key from the cable does not work"
    );
    assert!(
        net.pair_again(0),
        "the node does not find its gateway over the air"
    );
    assert!(net.click_again(0, 60 * SECOND), "the new pairing does not work");
    net.w.check();
}

/// What would cut the link that the change came on is refused over the radio, in the shell as in a `set`.
#[test]
fn the_band_and_the_address_change_over_the_cable_only() {
    let mut net = Network::new(8, false, &[App::Actuator]);
    let node = net.nodes[0].id;
    let lines = [
        ("system settings set band=us915", ShellResult::Denied),
        ("system settings set addr=0x1234", ShellResult::Denied),
        ("system settings set led=off", ShellResult::Ok),
    ];
    for (cmd_id, (line, expected)) in (1..).zip(lines) {
        net.command(
            0,
            &NodeCmd::Shell {
                epoch: 5,
                cmd_id,
                line,
            },
            60,
        );
        let end = net.hear_node(0, 20 * SECOND, |m| match m {
            NodeMsg::Shell(reply) if reply.cmd_id == cmd_id => reply.end,
            _ => None,
        });
        assert_eq!(end, Some(expected), "`{line}` over the radio");
        net.w.run(SECOND);
    }
    assert!(
        net.shell(node, "system settings get band")
            .contains("band: eu868")
    );
    net.shell(node, "system settings set band=us915");
    assert!(
        net.shell(node, "system settings get band")
            .contains("band: us915")
    );
    net.w.check();
}

/// A changed `hold-time` holds from the next press on, without a restart.
#[test]
fn a_changed_hold_time_holds_at_once() {
    let mut net = Network::new(9, false, &[App::Button]);
    let node = net.nodes[0].id;
    let held = |net: &mut Network, ms: u64| {
        net.w.run(20 * SECOND);
        net.w.press(node, ms * MS);
        let hold = index(BUTTON_EVENTS, "hold");
        net.hear_node(0, 10 * SECOND, |m| {
            matches!(m, NodeMsg::Event { value, .. } if *value == hold).then_some(())
        })
        .is_some()
    };
    assert!(held(&mut net, 1200));
    net.shell(node, "system settings set hold-time=1500");
    assert!(!held(&mut net, 1200));
    assert!(held(&mut net, 1700));
    net.w.check();
}
