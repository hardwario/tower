//! A gateway and its nodes, simulated: one thing at a time.

mod common;

use common::Network;
use tower_protocol::mgmt::{MGMT_OK, MgmtOp};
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
    let pairing = w.ask(gateway, MgmtOp::PairingOpen { window: 30 });
    w.run(SECOND);
    w.press(node, 5 * SECOND + SECOND / 2);
    let (code, _) = w
        .answer(gateway, 30 * SECOND, pairing)
        .expect("the pairing has an answer");
    assert_eq!(code, MGMT_OK);
    w.run(10 * SECOND);
    w.press(node, SECOND / 10);
    let src = w.addr(node);
    let up = w.hear(gateway, 2 * SECOND, |h| {
        matches!(h, Heard::Uplink { src: s, .. } if *s == src).then_some(())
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
        let mut net = Network::new(2, us915, &[App::Control]);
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
    for held in 0..8 {
        if held >= 4 {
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

/// Nodes added in a row: the next window opens as soon as the host hears of the first pairing, while that
/// node still waits for the answer that makes it keep its key. In a window the gateway answers no uplink.
#[test]
fn nodes_paired_in_a_row_all_keep_their_keys() {
    for us915 in [false, true] {
        let mut net = Network::new(4, us915, &[App::Button, App::Control]);
        let gateway = net.gateway;
        for i in 0..2 {
            let addr = net.nodes[i].addr;
            let removal = net.w.ask(gateway, MgmtOp::NodeRemove { addr });
            assert!(net.w.answer(gateway, SECOND, removal).is_some());
        }
        for i in 0..2 {
            let window = net.w.ask(gateway, MgmtOp::PairingOpen { window: 60 });
            // The window is open for a while: somebody walks to the next node.
            net.w.run(i as u64 * 30 * SECOND);
            net.w.shell(net.nodes[i].id, "node pair");
            let answer = net.w.answer(gateway, 70 * SECOND, window);
            assert_eq!(
                answer.map(|(code, _)| code),
                Some(MGMT_OK),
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
