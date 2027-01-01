//! radio_actuator (TOWER IoT Kit product firmware): the Power Module's relay and LED strip and the
//! Relay Module's relay on the radio, a **listening** taf node (`docs/firmware/taf.md`): it keeps
//! its receiver on, so a command from MQTT takes effect within about one radio round trip.
//!
//! Properties (`nodes/{addr}/state/...`, set with `nodes/{addr}/set/...`): `power-relay` (on/off,
//! the Power Module's), `signal-relay` (on/off, the Relay Module's latching relay), `strip` (on/off),
//! `strip-effect` (one of the [`strip_player`] effects), `strip-brightness` (%), `strip-color`
//! (`#rrggbb`), `strip-speed` (%); the setting `relay-boot` says what both relays do after a power-up (off,
//! on, or their last state). The `strip ...` shell commands work as in `led_strip`, locally and
//! over the radio's remote shell, and what they change is reported too. Changes are kept in
//! EEPROM 10 s after the last one, so a power cut restores the strip (and the relays, with
//! `relay-boot last`). The button: a click switches the relays (the Relay Module's follows the
//! Power Module's), a hold the strip (on top of the `button` events every taf app reports). The
//! strip's clock effect shows the wall-clock time the gateway host syncs. The temperature and
//! the accelerometer's `tilt` events are the taf runtime's, as in every taf app.
//!
//! **The Relay Module does not have to be fitted.** The app looks for it at start and every 10 s
//! while it is missing; `signal-relay` is reported only while the module answers. Its relay is
//! latching: it is pulsed to its `relay-boot` state when the module is found (a latching relay
//! cannot be read back, and it keeps whatever position it had through a power cut), and its LED
//! shows the position while the `led` setting is on.
//!
//! Hardware: Core Module + Power Module (relay on P0) + the 144-pixel RGBW strip on PA1, and/or
//! the Relay Module (I2C). The Power Module is mains powered, which is what a listening node
//! needs.
//!
//!   just run app radio_actuator

#![no_std]
#![no_main]

// The Core Module r1 build (its USB console's stack) leaves this app 6.8 KB short of flash: it is
// built for the r2 board, which the Power Module setup uses. The r1 build is a stub that says so.
#[cfg(not(feature = "core-module-r1"))]
mod r2 {
    use embassy_futures::select::{Either4, select4};
    use embassy_stm32::bind_interrupts;
    use embassy_time::{Duration, Instant, Timer};
    use log::{info, warn};
    use tower::drivers::ws2812::{self, StripPins};
    use tower::i2c::I2cBus;
    use tower::modules::power::Relay;
    use tower::modules::relay::{self, RelayModule};
    use tower::storage::{NS_APP, Nv};
    use tower::strip::{LedKind, Strip};
    use tower::{board::Board, button, shell, strip_player, taf};
    use tower_protocol::props::{actuator, common};

    // The strip driver's refill interrupt (see `tower::drivers::ws2812::Refill`).
    bind_interrupts!(struct Irqs {
        DMA1_CHANNEL2_3 => ws2812::Refill;
    });

    pub(super) static APP: taf::App = tower::taf_app!(actuator::KIND);
    pub(super) static COMMANDS: &[shell::Entry] = &[taf::NODE_MENU, taf::BUTTON_MENU, strip_player::MENU];

    /// Pixels on the strip.
    const NUM: usize = 144;
    /// Wire format: SK6812 RGBW (`LedKind::Rgb` for a WS2812B).
    const STRIP_KIND: LedKind = LedKind::Rgbw;
    type TowerStrip = Strip<NUM, { ws2812::rgbw_buf_len(NUM) }>;

    /// `NS_APP` locals of the two relays' last states (for `relay-boot last`).
    const KEY_POWER_RELAY: u8 = 0x20;
    const KEY_SIGNAL_RELAY: u8 = 0x21;
    /// How often a missing Relay Module is looked for: four addresses that do not answer.
    const PROBE_EVERY: Duration = Duration::from_secs(10);
    /// Changes are stored this long after the last one (EEPROM wear: a dimmer dragged over MQTT is one
    /// write, not fifty).
    const SAVE_AFTER: Duration = Duration::from_secs(10);

    /// Built here, not passed in: a task's argument is stored twice in its future (the argument, and
    /// the local it moves into), 1 KB more for a strip.
    #[embassy_executor::task]
    async fn strip_task(pins: StripPins) {
        let mut strip: TowerStrip = Strip::new(pins, Irqs, STRIP_KIND, strip_player::brightness());
        strip_player::play(&mut strip).await
    }

    /// A relay's last state as stored under `key`; never stored counts as off.
    fn last_state(kv: Nv, key: u8) -> bool {
        kv.scope(NS_APP).get::<bool>(key).ok().flatten().unwrap_or(false)
    }

    /// Keep a relay's state, if it is another one than the last.
    fn keep_state(kv: Nv, key: u8, on: bool) -> bool {
        last_state(kv, key) == on || kv.scope(NS_APP).set(key, &on).is_ok()
    }

    /// A relay's state after a power-up, from `relay-boot`; `key` is where its last state is kept.
    fn relay_at_boot(kv: Nv, key: u8) -> bool {
        match taf::setting(actuator::RELAY_BOOT) {
            1 => true,
            2 => last_state(kv, key),
            _ => false,
        }
    }

    fn on_off(on: bool) -> &'static str {
        if on { "on" } else { "off" }
    }

    /// What the loop does with the Relay Module this turn.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Module {
        Nothing,
        /// Pulse the relay to its wanted position.
        Switch,
        /// Only the LEDs (the `led` setting changed).
        Show,
    }

    /// The values reported, in property order.
    fn snapshot(relay: &Relay) -> [(u8, i32); 6] {
        [
            (actuator::POWER_RELAY, i32::from(relay.is_on())),
            (actuator::STRIP, i32::from(strip_player::is_on())),
            (actuator::EFFECT, strip_player::effect() as i32),
            (actuator::BRIGHTNESS, i32::from(strip_player::brightness())),
            (actuator::COLOR, strip_player::color() as i32),
            (actuator::SPEED, i32::from(strip_player::speed())),
        ]
    }

    #[embassy_executor::task]
    async fn actuator_task(mut relay: Relay, kv: Nv, bus: I2cBus) {
        // Settings read from here on: the task runs once the runtime has started.
        relay.set(relay_at_boot(kv, KEY_POWER_RELAY));
        let mut last = snapshot(&relay);
        for (id, value) in last {
            taf::report(id, value);
        }
        // The Relay Module, once found, and the position its relay should have.
        let mut module: Option<RelayModule> = None;
        let mut module_on = relay_at_boot(kv, KEY_SIGNAL_RELAY);
        let mut probe_at = Instant::now();
        // Stored now if `relay-boot` started a relay in another state than its last one: with the
        // setting changed to `last` later, the next power-up would restore the one from before.
        let stale =
            relay.is_on() != last_state(kv, KEY_POWER_RELAY) || module_on != last_state(kv, KEY_SIGNAL_RELAY);
        let mut save_at = stale.then(|| Instant::now() + SAVE_AFTER);
        loop {
            let was_on = module_on;
            let mut act = Module::Nothing;
            let probe = module.is_none().then_some(probe_at);
            let next = [probe, save_at].into_iter().flatten().min();
            // The strip also changes by the shell's `strip` commands, hence `changed`.
            match select4(
                taf::next_change(),
                taf::next_button(),
                strip_player::changed(),
                Timer::at(next.unwrap_or(Instant::MAX)),
            )
            .await
            {
                Either4::First(taf::Change::Control { id, value }) => match id {
                    actuator::POWER_RELAY => relay.set(value != 0),
                    actuator::SIGNAL_RELAY => {
                        module_on = value != 0;
                        act = Module::Switch;
                        if module.is_none() {
                            warn!(target: "actuator", "signal-relay set, but no Relay Module");
                        }
                    }
                    actuator::STRIP => strip_player::set_on(value != 0),
                    actuator::EFFECT => strip_player::set_effect(value as usize),
                    actuator::BRIGHTNESS => strip_player::set_brightness(value as u8),
                    actuator::COLOR => strip_player::set_color(value as u32),
                    actuator::SPEED => strip_player::set_speed(value as u16),
                    _ => {}
                },
                Either4::First(taf::Change::Setting { id }) => {
                    if id == common::LED {
                        act = Module::Show;
                    } // another one (relay-boot): read when used
                }
                Either4::Second(button::Event::Click) => {
                    relay.set(!relay.is_on());
                    module_on = relay.is_on();
                    act = Module::Switch;
                }
                Either4::Second(button::Event::Hold) => strip_player::set_on(!strip_player::is_on()),
                Either4::Third(()) => save_at = Some(Instant::now() + SAVE_AFTER),
                Either4::Second(_) | Either4::Fourth(()) => {}
            }
            if module.is_none() && Instant::now() >= probe_at {
                probe_at = Instant::now() + PROBE_EVERY;
                module = RelayModule::probe(bus).await;
                if module.is_some() {
                    info!(target: "actuator", "Relay Module found");
                    // Its relay's position is not known until it is pulsed.
                    act = Module::Switch;
                }
            }
            // The one place the module is driven from (each await site is code and RAM in this
            // task's future). A module that does not answer is dropped, and looked for again.
            if act != Module::Nothing
                && let Some(m) = &mut module
            {
                let led = if taf::led_on() {
                    relay::Led::State
                } else {
                    relay::Led::Off
                };
                match m.apply(module_on, led, act == Module::Switch).await {
                    Ok(()) if act == Module::Switch => {
                        info!(target: "actuator", "signal-relay {}", on_off(module_on));
                        taf::report(actuator::SIGNAL_RELAY, i32::from(module_on));
                    }
                    Ok(()) => {}
                    Err(_) => {
                        warn!(target: "actuator", "Relay Module gone");
                        module = None;
                        taf::forget(actuator::SIGNAL_RELAY);
                    }
                }
            }
            let now = snapshot(&relay);
            if now != last {
                if now[0] != last[0] {
                    info!(target: "actuator", "power-relay {}", on_off(relay.is_on()));
                }
                for (id, value) in now {
                    taf::report(id, value);
                }
                last = now;
                save_at = Some(Instant::now() + SAVE_AFTER);
            }
            if module_on != was_on {
                save_at = Some(Instant::now() + SAVE_AFTER);
            }
            if save_at.is_some_and(|t| Instant::now() >= t) {
                save_at = None;
                let relays_kept = keep_state(kv, KEY_POWER_RELAY, relay.is_on())
                    && keep_state(kv, KEY_SIGNAL_RELAY, module_on);
                if strip_player::save(kv).is_err() || !relays_kept {
                    warn!(target: "actuator", "state not saved");
                }
            }
        }
    }

    pub(super) async fn run(b: Board) {
        strip_player::load(b.kv);
        b.spawner.spawn(strip_task(b.strip).unwrap());
        // Off until the task applies `relay-boot`.
        let relay = Relay::new(b.header_p0, false);
        let base = tower::taf_base!(b);
        base.spawner
            .spawn(actuator_task(relay, base.kv, base.i2c).unwrap());
        taf::run(base, &APP).await
    }
}

#[cfg(not(feature = "core-module-r1"))]
use r2::{APP, COMMANDS, run};
#[cfg(not(feature = "core-module-r1"))]
use tower::app;
#[cfg(not(feature = "core-module-r1"))]
app!(run, commands: COMMANDS, settings: APP.settings);

#[cfg(feature = "core-module-r1")]
async fn run(_b: tower::board::Board) {
    log::error!(target: "actuator", "radio_actuator does not fit a Core Module r1 (flash); use an r2");
}
#[cfg(feature = "core-module-r1")]
tower::app!(run);
