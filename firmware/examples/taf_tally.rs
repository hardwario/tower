//! taf_tally: an app of one's own on the TOWER Application Framework (`docs/firmware/taf.md`,
//! *Writing an app*), with properties no host has ever heard of.
//!
//! A counter on a bare Core Module: every click of its button adds `step` to `count`; at `goal` the
//! node raises the event `reached` and the counting starts over. The host may set `count` at any time
//! (`tower nodes set <node> count 0`), and the two settings over the radio or the cable.
//!
//! What is declared here is all there is to it: the node describes itself to the gateway's host with
//! its property table, so the values come out with their names, types and ranges in `tower nodes values`, on
//! MQTT and in the Playground, without a line changed in `crates/protocol` or a tool rebuilt. To make
//! an app of it, copy this file, change the [`KIND`] and do your own job in place of [`tally`].
//!
//!   just run example taf_tally

#![no_std]
#![no_main]

use embassy_futures::select::{Either, select};
use log::info;
use tower::{app, board::Board, button, shell, taf};
use tower_protocol::props::{APP_BASE, Class, Kind, Prop, Type};

// The app's own properties. Their ids are the node's own affair: 16 and up, settings 16 to 31.
const COUNT: u8 = APP_BASE;
const REACHED: u8 = APP_BASE + 1;
const STEP: u8 = APP_BASE + 2;
const GOAL: u8 = APP_BASE + 3;

/// The most `count` and `goal` can be.
const MAX_COUNT: i32 = 9999;

const KIND: Kind = Kind {
    // Where the app's settings are stored; the standard apps have 1 to 5, so 6 to 13 are free.
    id: 6,
    name: "tally",
    class: Class::Sleeping,
    time: false,
    props: &[
        // A control is a state the host can set. It is not stored: the app says what it is after a start.
        Prop::control(COUNT, "count", number(0, MAX_COUNT)),
        // An event's value is its detail: here the count that reached the goal.
        Prop::event(REACHED, "reached", number(0, MAX_COUNT)),
        // Settings are kept in the EEPROM by the runtime, which also adds them to `system settings`.
        Prop::setting(STEP, "step", number(1, 100), 1),
        Prop::setting(GOAL, "goal", number(1, MAX_COUNT), 10),
    ],
};

/// A whole number without a unit. (With both: `Type::number(-4000, 12500, 2, "°C")` is -40.00 to
/// 125.00 °C, reported in hundredths.)
const fn number(min: i32, max: i32) -> Type {
    Type::number(min, max, 0, "")
}

// Made from the kind when the app is compiled; a table a host would refuse does not compile.
static APP: taf::App = tower::taf_app!(KIND);
static COMMANDS: &[shell::Entry] = &[taf::NODE_MENU, taf::BUTTON_MENU];

/// The app itself.
#[embassy_executor::task]
async fn tally() {
    let mut count = 0;
    loop {
        // Cheap, and any change is news: the runtime sends it when it is worth an uplink.
        taf::report(COUNT, count);
        match select(taf::next_button(), taf::next_change()).await {
            Either::First(button::Event::Click) => {
                count = (count + taf::setting(STEP)).min(MAX_COUNT);
                info!("count {}", count);
                if count >= taf::setting(GOAL) {
                    taf::event(REACHED, count);
                    count = 0;
                }
            }
            Either::First(_) => {}
            Either::Second(taf::Change::Control { id: COUNT, value }) => count = value,
            // A setting changed: it is stored already, and read where it is used.
            Either::Second(_) => {}
        }
    }
}

async fn run(b: Board) {
    b.spawner.spawn(tally().unwrap());
    taf::run(tower::taf_base!(b), &APP).await
}

app!(run, commands: COMMANDS, settings: APP.settings);
