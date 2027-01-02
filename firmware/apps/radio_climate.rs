//! radio_climate (TOWER IoT Kit product firmware): a climate sensor on the radio, a sleeping taf
//! node (`docs/firmware/taf.md`).
//!
//! It reports the Climate Module's temperature, humidity, illuminance and pressure, the CO2
//! Module's CO2 concentration and the VOC-LP Tag's volatile organic compounds
//! (`nodes/{addr}/state/temperature/climate`, `humidity`, `illuminance`, `pressure`, `co2`, `tvoc`),
//! next to what every taf node reports (the Core Module's `temperature/system`, the accelerometer's
//! `tilt` events).
//! Nothing of it has to be fitted: the app looks for each sensor with every round, reports the
//! ones it finds and stops reporting one that went away (a CO2 Module or a VOC-LP Tag that failed
//! three measurements in a row is looked for again ten minutes later). The other sensor tags carry the
//! Climate Module's parts, so a Humidity, Lux Meter or Barometer Tag works the same.
//!
//! **One uplink per round.** The sensors are read in the runtime's sampling round (every
//! `sample-period`, with the temperature) and the round's news travels in one uplink. A value is
//! news once it moved by its delta since it was last sent (`humidity-delta`, `pressure-delta`,
//! `co2-delta`, `tvoc-delta`; `illuminance-delta` is a share of the reading, 1 lx at least), and
//! everything goes again with the heartbeat.
//!
//! **CO2 on its own period.** A CO2 measurement costs the LP8's lamp pulse (3.6 mC, as much as
//! a few hundred rounds of the other sensors), so it runs every `co2-period` (300 s by default)
//! in the first round after that: the module's capacitor is charged for the 5 s before that round
//! (a minute before the first measurement), everything on the module is off otherwise, and the
//! reading is compensated with the barometer's pressure when there is one.
//!
//! **VOC every 30 s.** The gas sensor has to be asked in even steps, whatever `sample-period` is
//! (`tower::modules::voc`): the app measures between the rounds and reports the last value in the
//! next one. The reading is compensated with the air's humidity when there is a humidity sensor.
//!
//! **Temperatures.** Every thermometer of the node has its own name under `temperature/`, and
//! none is the plain `temperature`. `temperature/climate` is the Climate Module's (its TMP112,
//! or the SHT30 of the second revision): the room's, away from the Core Module's own heat,
//! which `temperature/system` (the Core Module's, as in every app) shows. The other sensors'
//! own are reported as well (`temperature/hygrometer`, `temperature/barometer`,
//! `temperature/co2`): there to compare and to diagnose. Each is held to `temperature-delta`. Only
//! an SHT20's costs a measurement of its own (a second conversion, about 25 µC per round); the
//! barometer's and the LP8's come with their readings.
//!
//! `climate status` (on the USB console and over the remote shell) shows the sensors found and
//! their last readings, every thermometer included.
//!
//! **The screen.** With an LCD Module the node shows the values it has, three on a page (the left and
//! the right button turn the pages); a hold opens a menu with the pairing, the node's addresses and the
//! factory reset, since the module's buttons share the Core button's line. The LCD is looked for at
//! the start. The Core Module r1 has no room for the screen (RAM; `docs/firmware/taf.md`, "RAM").
//!
//!   just run app radio_climate

#![no_std]
#![no_main]

use core::cell::Cell;
use core::fmt::Write as _;

use critical_section::Mutex;
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use log::{info, warn};
use tower::i2c::I2cBus;
use tower::modules::climate::{ClimateModule, HumiditySensor, Parts, Readings};
use tower::modules::co2::Co2Module;
use tower::modules::voc::VocTag;
use tower::shell::ShellResult;
use tower::{app, board::Board, shell, taf};
use tower_protocol::props::{self, climate, common};

static APP: taf::App = tower::taf_app!(climate::KIND);
static COMMANDS: &[shell::Entry] = &[
    taf::NODE_MENU,
    taf::BUTTON_MENU,
    shell::Entry::menu(
        "climate",
        &[shell::Entry::cmd("status", shell::Args::None, cmd_status)],
    ),
    #[cfg(not(feature = "core-module-r1"))]
    tower::modules::lcd::PAGED_MENU,
];

/// The least illuminance change that is news, in tenths of a lux: below it `illuminance-delta`'s
/// share of a dark room's reading would be the sensor's noise.
const LUX_DELTA_MIN: i32 = 10;
/// The charging starts this much before it has to be done: the round it is for may come early.
const CHARGE_MARGIN: Duration = Duration::from_secs(1);
/// A failed CO2 measurement is tried again after this long (and a full charge).
const CO2_RETRY: Duration = Duration::from_secs(60);
/// The CO2 value is not reported any more after this many measurements in a row whose value the
/// sensor withheld: the heartbeat would repeat the last one as if it were measured.
const CO2_WITHHELD: u8 = 3;
/// A CO2 Module or a VOC-LP Tag that stopped answering is looked for again after this long, not with
/// the next round: one whose sensor is broken answers the probe, and would be charged for a minute (the
/// gas sensor: heated for three) and fail three measurements over and over.
const LOOK_AGAIN: Duration = Duration::from_secs(600);

/// What `climate status` and the screen show: the sensors found and the last value of each.
#[derive(Clone, Copy)]
struct Last {
    parts: Option<Parts>,
    readings: Readings,
    co2_fitted: bool,
    co2: Option<u16>,
    /// The LP8's own temperature at its last measurement.
    co2_temperature: Option<i16>,
    voc_fitted: bool,
    tvoc: Option<u16>,
}

static LAST: Mutex<Cell<Last>> = Mutex::new(Cell::new(Last {
    parts: None,
    readings: Readings {
        temperature: None,
        humidity: None,
        illuminance: None,
        pressure: None,
        hygrometer_temperature: None,
        barometer_temperature: None,
    },
    co2_fitted: false,
    co2: None,
    co2_temperature: None,
    voc_fitted: false,
    tvoc: None,
}));
/// [`LAST`] changed, for the screen.
static NEWS: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The module has a thermometer of its own (`temperature/climate`): a TMP112, else an SHT30.
fn has_thermometer(parts: Parts) -> bool {
    parts.thermometer || parts.humidity == Some(HumiditySensor::Sht30)
}

/// The humidity sensor's own temperature, unless `temperature/climate` is that very reading
/// (an SHT30 on a module without a TMP112).
fn hygrometer(r: &Readings, parts: Parts) -> Option<i32> {
    r.hygrometer_temperature
        .filter(|_| parts.thermometer || parts.humidity != Some(HumiditySensor::Sht30))
        .map(i32::from)
}

fn update(f: impl FnOnce(&mut Last)) {
    critical_section::with(|cs| {
        let cell = LAST.borrow(cs);
        let mut last = cell.get();
        f(&mut last);
        cell.set(last);
    });
    NEWS.signal(());
}

fn last() -> Last {
    critical_section::with(|cs| LAST.borrow(cs).get())
}

/// `climate status`: the sensors found and their last readings.
fn cmd_status(ctx: &mut shell::Ctx<'_>, _args: &[&str]) -> ShellResult {
    let last = last();
    let Some(parts) = last.parts else {
        let _ = writeln!(ctx, "sensors: not looked for yet");
        return ShellResult::Ok;
    };
    let co2 = if last.co2_fitted { ", CO2 Module" } else { "" };
    let voc = if last.voc_fitted { ", VOC-LP Tag" } else { "" };
    let _ = writeln!(ctx, "sensors: {parts}{co2}{voc}");
    let show = |ctx: &mut shell::Ctx<'_>, id: u8, value: Option<i32>| {
        if let (Some(prop), Some(value)) = (APP.kind.prop(id), value) {
            let unit = match prop.ty {
                props::Type::Number { unit, .. } => unit,
                _ => "",
            };
            let _ = writeln!(ctx, "{}: {} {}", prop.name, prop.ty.display(value), unit);
        }
    };
    let r = &last.readings;
    show(ctx, common::TEMPERATURE_SYSTEM, taf::temperature());
    show(ctx, climate::TEMPERATURE_CLIMATE, r.temperature.map(i32::from));
    show(ctx, climate::HUMIDITY, last.readings.humidity.map(i32::from));
    show(
        ctx,
        climate::ILLUMINANCE,
        last.readings.illuminance.map(|v| v as i32),
    );
    show(ctx, climate::PRESSURE, last.readings.pressure.map(i32::from));
    show(ctx, climate::CO2, last.co2.map(i32::from));
    show(ctx, climate::TVOC, last.tvoc.map(i32::from));
    // The other sensors' own thermometers.
    show(ctx, climate::TEMPERATURE_HYGROMETER, hygrometer(r, parts));
    show(
        ctx,
        climate::TEMPERATURE_BAROMETER,
        r.barometer_temperature.map(i32::from),
    );
    show(ctx, climate::TEMPERATURE_CO2, last.co2_temperature.map(i32::from));
    ShellResult::Ok
}

fn seconds(id: u8) -> Duration {
    Duration::from_secs(taf::setting(id) as u64)
}

/// A delta setting's value as [`taf::report_delta`] takes it.
fn delta(id: u8) -> u16 {
    taf::setting(id) as u16
}

/// Report a round's readings, each with its delta.
fn report(r: &Readings, parts: Parts) {
    // The thermometers, each held to `temperature-delta` as the runtime holds the Core Module's
    // (`temperature/system`): the module's, and the humidity sensor's and the barometer's own.
    let thermometers = [
        (climate::TEMPERATURE_CLIMATE, r.temperature.map(i32::from)),
        (climate::TEMPERATURE_HYGROMETER, hygrometer(r, parts)),
        (
            climate::TEMPERATURE_BAROMETER,
            r.barometer_temperature.map(i32::from),
        ),
    ];
    for (id, value) in thermometers {
        if let Some(value) = value {
            taf::report_delta(id, value, delta(common::TEMPERATURE_DELTA));
        }
    }
    if let Some(humidity) = r.humidity {
        taf::report_delta(
            climate::HUMIDITY,
            i32::from(humidity),
            delta(climate::HUMIDITY_DELTA),
        );
    }
    if let Some(lux) = r.illuminance {
        // A share of the reading, 1 lx at least; above 32768 lx the delta stays at 6553.5 lx
        // (what a report slot holds), a smaller share of a reading that large.
        let lux = lux as i32;
        let share =
            (lux / 100 * taf::setting(climate::ILLUMINANCE_DELTA)).clamp(LUX_DELTA_MIN, i32::from(u16::MAX));
        taf::report_delta(climate::ILLUMINANCE, lux, share as u16);
    }
    if let Some(pressure) = r.pressure.filter(|p| (2000..=11000).contains(p)) {
        taf::report_delta(
            climate::PRESSURE,
            i32::from(pressure),
            delta(climate::PRESSURE_DELTA),
        );
    }
}

/// The sensors found changed: say so, and stop reporting what went away.
fn parts_changed(before: Parts, now: Parts) {
    info!(target: "climate", "sensors: {}", now);
    if has_thermometer(before) && !has_thermometer(now) {
        taf::forget(climate::TEMPERATURE_CLIMATE);
    }
    if before.humidity.is_some() && now.humidity.is_none() {
        taf::forget(climate::HUMIDITY);
        taf::forget(climate::TEMPERATURE_HYGROMETER);
    }
    if before.light && !now.light {
        taf::forget(climate::ILLUMINANCE);
    }
    if before.barometer && !now.barometer {
        taf::forget(climate::PRESSURE);
        taf::forget(climate::TEMPERATURE_BAROMETER);
    }
}

/// The sensors: the Climate Module's in every round of the runtime, the CO2 Module's in the first round
/// after each `co2-period`, the VOC-LP Tag's in its own steps. Built here, not passed in (a task's
/// argument is stored twice in its future).
#[embassy_executor::task]
async fn sensors(bus: I2cBus) {
    let mut climate = ClimateModule::new(bus);
    let mut co2: Option<Co2Module> = None;
    // The CO2 measurement's plan: when the next one is due, and (while the capacitor charges)
    // when it is charged. The next round is expected a `sample-period` after the last one.
    let mut co2_due = Instant::now();
    let mut co2_look_at = Instant::MIN;
    let mut charged_at: Option<Instant> = None;
    let mut withheld: u8 = 0;
    let mut round_at = Instant::now();
    let mut pressure: Option<u16> = None;
    let mut voc: Option<VocTag> = None;
    let mut voc_look_at = Instant::MIN;
    // The temperature and the humidity the gas sensor is compensated with, both the humidity sensor's:
    // the relative humidity holds at its own temperature.
    let mut air: Option<(i16, u16)> = None;
    loop {
        let charge = async {
            match (&co2, charged_at) {
                (Some(module), None) => {
                    // The round the measurement runs in: the first one at or after `co2_due`.
                    let period = seconds(common::SAMPLE_PERIOD);
                    let mut round = round_at + period;
                    if round < co2_due {
                        let rounds = (co2_due - round).as_ticks().div_ceil(period.as_ticks());
                        round += Duration::from_ticks(rounds * period.as_ticks());
                    }
                    let lead = module.charge_time() + CHARGE_MARGIN;
                    Timer::at(round.checked_sub(lead).unwrap_or(Instant::MIN)).await
                }
                _ => core::future::pending().await,
            }
        };
        let voc_due = async {
            match &voc {
                Some(tag) => Timer::at(tag.due()).await,
                None => core::future::pending().await,
            }
        };
        match select4(taf::round(), charge, taf::next_change(), voc_due).await {
            Either4::First(round) => {
                round_at = Instant::now();
                let before = climate.parts();
                climate.probe().await;
                if co2.is_none() && round_at >= co2_look_at {
                    co2 = Co2Module::probe(bus).await;
                    if co2.is_some() {
                        info!(target: "climate", "CO2 Module found");
                        co2_due = round_at;
                        update(|last| last.co2_fitted = true);
                    }
                }
                if voc.is_none() && round_at >= voc_look_at {
                    voc = VocTag::probe(bus).await;
                    if voc.is_some() {
                        info!(target: "climate", "VOC-LP Tag found");
                        update(|last| last.voc_fitted = true);
                    }
                }
                // The parts this round is measured with (after the probe, before a part that
                // failed three times is dropped).
                let measured = climate.parts();
                // Every thermometer: an SHT20's own too (its second conversion).
                let readings = climate.measure().await;
                if readings.pressure.is_some() {
                    pressure = readings.pressure;
                }
                air = readings
                    .hygrometer_temperature
                    .or(readings.temperature)
                    .zip(readings.humidity);
                let parts = climate.parts();
                report(&readings, measured);
                if let Some(ppb) = last().tvoc {
                    taf::report_delta(climate::TVOC, i32::from(ppb), delta(climate::TVOC_DELTA));
                }
                if parts != before {
                    parts_changed(before, parts);
                }
                update(|last| {
                    last.parts = Some(parts);
                    last.readings = readings;
                });
                if let Some(module) = &mut co2
                    && charged_at.is_some_and(|t| round_at >= t)
                {
                    charged_at = None;
                    match module.measure(pressure).await {
                        Ok(m) => {
                            co2_due = round_at + seconds(climate::CO2_PERIOD);
                            taf::report_delta(
                                climate::TEMPERATURE_CO2,
                                i32::from(m.temperature),
                                delta(common::TEMPERATURE_DELTA),
                            );
                            update(|last| last.co2_temperature = Some(m.temperature));
                            match m.ppm() {
                                Some(ppm) => {
                                    withheld = 0;
                                    taf::report_delta(
                                        climate::CO2,
                                        i32::from(ppm),
                                        delta(climate::CO2_DELTA),
                                    );
                                    update(|last| last.co2 = Some(ppm));
                                }
                                // The sensor withheld the value (its status says why): a short
                                // capacitor is charged in full for the next one.
                                None => {
                                    warn!(
                                        target: "climate",
                                        "CO2 reading not valid (status {:02x} {:02x}, capacitor {} mV)",
                                        m.status0, m.status1, m.vcap2
                                    );
                                    withheld = withheld.saturating_add(1);
                                    if withheld == CO2_WITHHELD {
                                        taf::forget(climate::CO2);
                                        update(|last| last.co2 = None);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            warn!(target: "climate", "CO2 not measured: {}", e);
                            co2_due = round_at + CO2_RETRY;
                        }
                    }
                }
                if co2.as_ref().is_some_and(Co2Module::gone) {
                    co2_gone(&mut co2, &mut charged_at);
                    co2_look_at = Instant::now() + LOOK_AGAIN;
                }
                // The round's reports may go now, in one uplink.
                drop(round);
            }
            Either4::Second(()) => {
                if let Some(module) = &mut co2 {
                    match module.charge().await {
                        Ok(wait) => charged_at = Some(Instant::now() + wait),
                        Err(e) => {
                            warn!(target: "climate", "CO2 Module not charging: {}", e);
                            co2_due = Instant::now() + CO2_RETRY;
                        }
                    }
                }
                if co2.as_ref().is_some_and(Co2Module::gone) {
                    co2_gone(&mut co2, &mut charged_at);
                    co2_look_at = Instant::now() + LOOK_AGAIN;
                }
            }
            // A setting changed (a delta, a period): they are read where they are used, and the
            // loop plans the charging again. A shorter `co2-period` holds from now on, not once
            // the old one is over.
            Either4::Third(change) => {
                if change
                    == (taf::Change::Setting {
                        id: climate::CO2_PERIOD,
                    })
                {
                    co2_due = co2_due.min(Instant::now() + seconds(climate::CO2_PERIOD));
                }
            }
            // Reported with the next round.
            Either4::Fourth(()) => {
                if let Some(tag) = &mut voc {
                    match tag.measure(air).await {
                        Ok(Some(ppb)) => update(|last| last.tvoc = Some(ppb)),
                        Ok(None) => {}
                        Err(e) => warn!(target: "climate", "VOC not measured: {}", e),
                    }
                }
                if voc.as_ref().is_some_and(VocTag::gone) {
                    warn!(target: "climate", "VOC-LP Tag gone");
                    voc = None;
                    voc_look_at = Instant::now() + LOOK_AGAIN;
                    taf::forget(climate::TVOC);
                    update(|last| {
                        last.voc_fitted = false;
                        last.tvoc = None;
                    });
                }
            }
        }
    }
}

/// The CO2 Module stopped answering: stop reporting it; the caller says when to look for it again.
fn co2_gone(co2: &mut Option<Co2Module>, charged_at: &mut Option<Instant>) {
    warn!(target: "climate", "CO2 Module gone");
    *co2 = None;
    *charged_at = None;
    taf::forget(climate::CO2);
    taf::forget(climate::TEMPERATURE_CO2);
    update(|last| {
        last.co2_fitted = false;
        last.co2 = None;
        last.co2_temperature = None;
    });
}

#[cfg(not(feature = "core-module-r1"))]
async fn run(b: Board) {
    // The LCD Module's buttons share the Core button's line: with the module, its driver takes the
    // button and the runtime goes without (pairing and the reset are in the menu then).
    let mut base = tower::taf_base!(b, no_button);
    if tower::modules::lcd::probe(base.i2c).await {
        let res = tower::modules::lcd::Resources::new(b.header_spi, b.button, b.header_int);
        screen::start(b.spawner, res, base.i2c).await;
    } else {
        base.button = Some(b.button);
    }
    base.spawner.spawn(sensors(base.i2c).unwrap());
    taf::run(base, &APP).await
}

#[cfg(feature = "core-module-r1")]
async fn run(b: Board) {
    let base = tower::taf_base!(b);
    base.spawner.spawn(sensors(base.i2c).unwrap());
    taf::run(base, &APP).await
}

/// The screen, on the LCD Module (Core Module r2).
#[cfg(not(feature = "core-module-r1"))]
#[path = "radio_climate/screen.rs"]
mod screen;

app!(run, commands: COMMANDS, settings: APP.settings);
