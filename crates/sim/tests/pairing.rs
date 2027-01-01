//! A node that works is paired again, over the air, while everything goes wrong: frames get lost, boards are
//! reset, somebody sends old frames again. The gateway takes a node over the air only if it does not have it,
//! so mostly it is told to remove the node first; otherwise it refuses, and nothing may change.
//!
//! What has to hold once it is quiet: a node that was not removed works as before; one that said "paired"
//! works, for it says so only when the gateway has answered under the new key; and any other, which the two
//! ends may see differently (the last acknowledgement was lost), pairs at the first try and works.
//!
//! A failing run is named by its number: `TOWER_SIM_FIRST=<number> TOWER_SIM_RUNS=1 TOWER_SIM_TRACE=1
//! cargo test -p tower-sim --test pairing`.

mod common;

use common::Network;
use tower_protocol::mgmt::MgmtOp;
use tower_sim::link::{App, Random};
use tower_sim::world::{Heard, Id, MS, SECOND};

/// Whether a board said so since the event `from`.
fn said(net: &Network, id: Id, from: usize, what: &str) -> bool {
    net.w.heard[from..]
        .iter()
        .any(|(_, board, h)| *board == id && matches!(h, Heard::Log { text, .. } if text.starts_with(what)))
}

fn run(number: u64) -> Result<(), String> {
    let mut random = Random(number ^ 0x9A12);
    let us915 = random.percent(30);
    let app = if random.percent(50) {
        App::Button
    } else {
        App::Actuator
    };
    let mut net = Network::new(number, us915, &[app]);
    let node = net.nodes[0].id;
    let limit = 60 * SECOND;
    if !net.click_again(0, limit) {
        return Err(format!("run {number}: the first click does not arrive"));
    }

    let loss = [0, 5, 20, 50][random.below(4) as usize];
    let resets = random.percent(70);
    let attacked = random.percent(50);
    let told = format!(
        "run {number}: {}, {app:?}, loss {loss} %, resets: {resets}, attacked: {attacked}",
        if us915 { "us915" } else { "eu868" }
    );
    let mut removed = None;
    for _ in 0..1 + random.below(4) {
        net.w.faults.loss = loss;
        if random.percent(80) {
            let addr = net.nodes[0].addr;
            net.w.ask(net.gateway, MgmtOp::NodeRemove { addr });
            // An acknowledgement just before it may still be on its way to the node's console.
            net.w.run(SECOND);
            removed = Some(net.w.heard.len());
        }
        net.w.ask(net.gateway, MgmtOp::PairingOpen { window_s: 30 });
        net.w.run(random.below(3_000) * MS);
        net.w.shell(node, "node pair");
        // The two find each other within seconds, and the uplink that decides it follows.
        if resets && random.percent(60) {
            net.w.run(random.below(6_000) * MS);
            net.w.reset(if random.percent(50) { node } else { net.gateway });
        }
        let until = net.w.now + random.below(40_000) * MS;
        while net.w.now < until {
            net.w.run(random.below(1_500) * MS);
            if attacked && random.percent(50) {
                net.w.replay();
            }
            if resets && random.percent(8) {
                net.w.reset(if random.percent(50) { node } else { net.gateway });
            }
        }
        if resets && random.percent(50) {
            net.w.reset(if random.percent(50) { node } else { net.gateway });
        }
    }

    net.w.faults.loss = 0;
    net.w.run(300 * SECOND);
    let paired = removed.is_none_or(|from| said(&net, node, from, "paired with gateway"));
    if !paired && !net.pair_again(0) {
        return Err(format!("{told}: does not pair once it is quiet"));
    }
    let told = format!("{told}, removed: {}, paired: {paired}", removed.is_some());
    if net.nodes[0].listens() && !net.tell_class(0) {
        return Err(format!("{told}: the gateway does not have the node"));
    }
    let (_, min, _) = net.nodes[0].property();
    for (what, done) in [
        ("a click does not arrive", net.click_again(0, limit)),
        ("a value is not set", net.set(0, min + 1, limit)),
        ("the key is not renewed", net.renewed(0, limit)),
        ("a click after the renewal does not arrive", net.click(0, limit)),
    ] {
        if !done {
            return Err(format!("{told}: {what}"));
        }
        net.w.run(5 * SECOND);
    }
    if net.w.broken().is_empty() {
        Ok(())
    } else {
        Err(format!("{told}: {:#?}", net.w.broken()))
    }
}

#[test]
fn a_pairing_gets_over_everything() {
    common::many(run);
}

/// A node that works with its gateway is told to pair with another one. It ends with one of the two, whichever
/// it says, and works with that one: a pairing that did not come to its end takes nothing from the one before.
fn run_other(number: u64) -> Result<(), String> {
    let mut random = Random(number ^ 0x07E2);
    let us915 = random.percent(30);
    let app = if random.percent(50) {
        App::Button
    } else {
        App::Actuator
    };
    let mut net = Network::new(number, us915, &[app]);
    let node = net.nodes[0].id;
    let limit = 60 * SECOND;
    let first = net.gateway;
    let second = net.w.add(App::Gateway);
    net.w.run(4 * SECOND);
    if us915 {
        net.shell(second, "system settings set band=us915");
        net.w.reset(second);
        net.w.run(4 * SECOND);
    }
    if !net.click_beside(second, 0, limit) {
        return Err(format!("run {number}: the first click does not arrive"));
    }

    let loss = [0, 20, 50, 80][random.below(4) as usize];
    let resets = random.percent(50);
    net.w.ask(second, MgmtOp::PairingOpen { window_s: 30 });
    net.w.run(200 * MS);
    net.w.shell(node, "node pair");
    // The faults begin anywhere in the exchange, which is over within a second or so (the time the boards
    // compute for is not simulated). Often the other gateway is out of reach from then on: as long as some
    // frames get through, the node's tries mostly end well.
    net.w.run(random.below(1_200) * MS);
    net.w.faults.loss = loss;
    if random.percent(60) {
        net.w.set_reach(node, second, false);
    }
    for _ in 0..random.below(4) {
        net.w.run(random.below(8_000) * MS);
        if resets {
            net.w.reset([node, first, second][random.below(3) as usize]);
        }
    }
    net.w.run(random.below(40_000) * MS);

    net.w.faults.loss = 0;
    net.w.set_reach(node, second, true);
    net.w.run(120 * SECOND);
    let status = net.shell(node, "node status");
    let new = status.contains(&format!("{:08x}", net.w.addr(second)));
    let other = if new { first } else { second };
    net.gateway = if new { second } else { first };
    let told = format!(
        "run {number}: {}, {app:?}, loss {loss} %, resets: {resets}, with the {} gateway",
        if us915 { "us915" } else { "eu868" },
        if new { "other" } else { "first" }
    );
    if net.nodes[0].listens() && !net.tell_class(0) {
        return Err(format!("{told}: the gateway does not have the node"));
    }
    let (_, min, _) = net.nodes[0].property();
    for (what, done) in [
        ("a click does not arrive", net.click_beside(other, 0, limit)),
        // On US 915 the other gateway's beacon can fall on the one frame that brings the value to a node
        // that sleeps again after it (the same of 80 channels in the same few ms: run 300991). It waits for
        // the node's next uplink then.
        (
            "a value is not set",
            net.set(0, min + 1, limit) || us915 && net.set(0, min + 1, limit),
        ),
    ] {
        if !done {
            return Err(format!("{told}: {what} ({status})"));
        }
        net.w.run(5 * SECOND);
    }
    if net.w.broken().is_empty() {
        Ok(())
    } else {
        Err(format!("{told}: {:#?}", net.w.broken()))
    }
}

#[test]
fn a_try_with_another_gateway_costs_nothing() {
    common::many(run_other);
}
