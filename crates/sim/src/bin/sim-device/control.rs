//! A node that listens: `radio_control` without the relays and the strip. It keeps what it is set to and
//! reports it.

use tower::{app, board::Board, shell, taf};
use tower_protocol::props::{self, control};

const KIND: props::Kind = control::KIND;
static SETTINGS: [shell::Setting; taf::settings_len(&KIND)] = taf::settings(&KIND);
static TABLE: [u8; taf::table_len(&KIND)] = taf::table(&KIND);
static COMMANDS: &[shell::Entry] = &[taf::NODE_COMMANDS];

#[embassy_executor::task]
async fn controls() {
    for id in [control::POWER_RELAY, control::BRIGHTNESS, control::SPEED] {
        taf::report(id, 0);
    }
    loop {
        let (id, value) = taf::next_set().await;
        log::info!(target: "control", "set {id} {value}");
        taf::report(id, value);
    }
}

async fn run(b: Board) {
    b.spawner.spawn(controls().unwrap());
    taf::run(tower::taf_base!(b), &KIND, &SETTINGS, &TABLE).await
}

app!(run, commands: COMMANDS, settings: &SETTINGS);
