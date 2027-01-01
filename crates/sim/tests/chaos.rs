//! A network in which everything goes wrong at random: frames get lost, boards are reset at any moment,
//! cables come out, somebody sends old frames again, while keys are renewed, values set and buttons
//! pressed. Once it is quiet again, each node works as it did, without being paired again; and no rule of
//! [`tower_sim::world`] was broken.
//!
//! A failing run is named by its number, which makes it again:
//! `TOWER_SIM_FIRST=<number> TOWER_SIM_RUNS=1 TOWER_SIM_TRACE=1 cargo test -p tower-sim --test chaos`.

mod common;

use common::Network;
use tower_sim::link::{App, Random};
use tower_sim::world::{MS, SECOND};

/// How long one run is disturbed.
const DISTURBED: u64 = 120 * SECOND;

/// How long it is quiet afterwards, in seconds: what is on its way gets there, the hop schedule is found
/// again, the duty budget fills up. The commands left in the gateway's queue (it holds four) expire: a
/// host with more to say keeps them itself (`tower_mqtt`), this one does not.
const QUIET: u64 = 300;

fn run(number: u64) -> Result<(), String> {
    let mut random = Random(number ^ 0x5EED);
    let us915 = random.percent(30);
    let apps: Vec<App> = (0..1 + random.below(3))
        .map(|_| {
            if random.percent(50) {
                App::Button
            } else {
                App::Actuator
            }
        })
        .collect();
    let mut net = Network::new(number, us915, &apps);

    net.w.faults.loss = [0, 5, 20, 50][random.below(4) as usize];
    let resets = random.percent(80);
    let attacked = random.percent(50);
    let from = net.w.now;
    while net.w.now < from + DISTURBED {
        net.w.run(random.below(3_000) * MS);
        let i = random.below(net.nodes.len() as u64) as usize;
        let node = net.nodes[i].id;
        match random.below(100) {
            0..25 => net.w.press(node, (20 + random.below(300)) * MS),
            25..45 => {
                let (_, min, max) = net.nodes[i].property();
                let value = min + random.below((max - min) as u64 + 1) as i32;
                net.push(i, value, QUIET as u16 - 60);
            }
            45..65 => {
                net.renew(i);
            }
            65..80 if resets => net.w.reset(node),
            80..95 if resets => net.w.reset(net.gateway),
            95..98 => net.w.plug(node, false),
            _ => net.w.plug(node, true),
        }
        while attacked && random.percent(80) {
            net.w.run(random.below(200) * MS);
            if us915 && random.percent(30) {
                // Any session, and a slot near the gateway's or anywhere.
                let epoch = [0, 1, 2, u32::MAX][random.below(4) as usize];
                let slots = [random.below(4), random.below(1 << 32)][random.below(2) as usize];
                net.w.forge_beacon(node, epoch, slots as u32);
            } else {
                net.w.replay();
            }
        }
        // Another reset soon after, before the board has got over the first one.
        if resets && random.percent(10) {
            net.w.run(random.below(5_000) * MS);
            net.w.reset(if random.percent(50) { node } else { net.gateway });
        }
    }

    let said = format!(
        "run {number}: {}, {apps:?}, loss {} %, resets: {resets}, attacked: {attacked}",
        if us915 { "us915" } else { "eu868" },
        net.w.faults.loss
    );
    net.w.faults.loss = 0;
    for node in &net.nodes {
        net.w.plug(node.id, true);
    }
    net.w.run(QUIET * SECOND);
    let limit = if us915 { 60 * SECOND } else { 20 * SECOND };
    for i in 0..net.nodes.len() {
        let (_, min, max) = net.nodes[i].property();
        for (what, done) in [
            ("a click does not arrive", net.click_again(i, limit)),
            ("a value is not set", net.set(i, min + 1, limit)),
            ("the key is not renewed", net.renewed(i, limit)),
            ("a value is not set after the renewal", net.set(i, max - 1, limit)),
        ] {
            if !done {
                return Err(format!("{said}: node {i}: {what}"));
            }
            net.w.run(5 * SECOND);
        }
    }
    if net.w.broken().is_empty() {
        Ok(())
    } else {
        Err(format!("{said}: {:#?}", net.w.broken()))
    }
}

#[test]
fn a_network_gets_over_everything() {
    common::many(run);
}
