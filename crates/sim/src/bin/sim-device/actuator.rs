//! A node that listens: `radio_actuator` without the relays and the strip. It keeps what it is set to and
//! reports it.

use tower::{app, board::Board, shell, taf};
use tower_protocol::props::actuator;

static APP: taf::App = tower::taf_app!(actuator::KIND);
static COMMANDS: &[shell::Entry] = &[taf::NODE_MENU];

#[embassy_executor::task]
async fn controls() {
    for id in [actuator::POWER_RELAY, actuator::BRIGHTNESS, actuator::SPEED] {
        taf::report(id, 0);
    }
    loop {
        if let taf::Change::Control { id, value } = taf::next_change().await {
            log::info!(target: "actuator", "set {id} {value}");
            taf::report(id, value);
        }
    }
}

async fn run(b: Board) {
    b.spawner.spawn(controls().unwrap());
    taf::run(tower::taf_base!(b), &APP).await
}

app!(run, commands: COMMANDS, settings: APP.settings);
