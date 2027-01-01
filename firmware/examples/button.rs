//! button: debounced button events ([`button`](tower::button) block).
//!
//! Logs every event from the on-board button (PA8): `Press`, `Release`,
//! `Click` (short press), `Hold` (long press). A click flashes the LED briefly,
//! a hold flashes it longer, so it's visible with or without `tower logs`.
//!
//! Tune the debounce / click / hold timings via `button::Config`.
//!
//!   just flash example button   (then press/click/hold the button)

#![no_std]
#![no_main]

use log::info;
use tower::{app, board::Board, button, led};

static SHORT: led::Pattern = &[led::Step::on(60)];
static LONG: led::Pattern = &[led::Step::on(400)];

async fn run(b: Board) {
    let led = led::init(b.spawner, b.led);
    let btn = button::init(b.spawner, b.button, button::Config::default());

    info!("press, click or hold the button");
    loop {
        let event = btn.next_event().await;
        info!(target: "button", "{event}");
        match event {
            button::Event::Click => led.play(SHORT),
            button::Event::Hold => led.play(LONG),
            _ => {}
        }
    }
}

app!(run);
