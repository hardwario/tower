//! radio_sensor (TOWER IoT Kit product firmware): what comes on a cable, on the radio; a sleeping taf
//! node (`docs/firmware/taf.md`) with the Sensor Module.
//!
//! What is connected to the module's terminals A and B says a setting each, `input-a` and `input-b`:
//!
//! - `pulse`: a meter's or a flow sensor's pulses, counted from the day the node was set up (`count-a`,
//!   `count-b`). A `set` of the count makes it go on from there, from what the meter shows. The count goes
//!   up with the sampling round, and to the EEPROM every 5 minutes, so an empty battery costs the pulses of
//!   5 minutes at the most.
//! - `contact`: a door's contact or a button, `contact-a` and `contact-b` (closed or open), reported as
//!   it changes, every 2 s at the most.
//! - `flood`: a flood detector (a Jablotron LD-81), `flood-a` and `flood-b`, looked at every 5 s; its
//!   cable cut is water, too.
//! - `one-wire` (terminal B, where it is the default): a Soil Sensor (`moisture`, `moisture-raw`,
//!   `temperature/soil`) and up to three DS18B20 thermometers (`temperature/probe-1` to `-3`), found by
//!   themselves and measured in the sampling round. They keep their numbers while the node runs, whatever
//!   is unplugged; a restart numbers them anew, in the order of their serial numbers.
//! - `off` (terminal A, where it is the default).
//!
//! `moisture` is the way of the Soil Sensor's reading from `moisture-dry` to `moisture-wet`; the reading is
//! `moisture-raw`, so each sensor is calibrated once in dry soil and once in wet.
//!
//! Pulses and contacts need nothing of the module but its terminals. On a Sensor Module R1.0 1-Wire needs
//! both of them: B, and A for the supply, which has to be `off` then.

#![no_std]
#![no_main]

use core::cell::Cell;
use core::fmt::{Display, Write as _};

use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, with_timeout};
use log::{info, warn};
use tower::i2c::I2cBus;
use tower::modules::sensor::{self, Cable, Line, Measured, PROBES, Revision, SensorModule, Terminal};
use tower::shell::ShellResult;
use tower::storage::{NS_APP, Nv};
use tower::{app, board::Board, shell, taf};
use tower_modules::onewire::{Error, Rom};
use tower_modules::soil;
use tower_protocol::props::{self, common, sensor as prop};

static APP: taf::App = tower::taf_app!(prop::KIND);
static COMMANDS: &[shell::Entry] = &[
    taf::NODE_MENU,
    taf::BUTTON_MENU,
    shell::Entry::menu(
        "sensor",
        &[shell::Entry::cmd("status", shell::Args::None, cmd_status)],
    ),
];

/// The properties of the two terminals.
const INPUT: [u8; 2] = [prop::INPUT_A, prop::INPUT_B];
const COUNT: [u8; 2] = [prop::COUNT_A, prop::COUNT_B];
const CONTACT: [u8; 2] = [prop::CONTACT_A, prop::CONTACT_B];
const FLOOD: [u8; 2] = [prop::FLOOD_A, prop::FLOOD_B];
const TEMPERATURE_PROBE: [u8; PROBES] = [
    prop::TEMPERATURE_PROBE_1,
    prop::TEMPERATURE_PROBE_2,
    prop::TEMPERATURE_PROBE_3,
];
/// The values of `input-a` and `input-b`: the two have the same names but for the first.
const OFF_OR_ONE_WIRE: i32 = 0;
const PULSE: i32 = props::index(prop::INPUTS_A, "pulse");
const AS_CONTACT: i32 = props::index(prop::INPUTS_A, "contact");
const AS_FLOOD: i32 = props::index(prop::INPUTS_A, "flood");
/// `NS_APP` locals of the two counts.
const KEY_COUNT: [u8; 2] = [0x30, 0x31];

/// A count that moves is stored this often (EEPROM wear).
const SAVE_EVERY: Duration = Duration::from_secs(300);
/// A contact's reports are this far apart at the least (airtime: one that flutters).
const CONTACT_GAP: Duration = Duration::from_secs(2);
/// How often a flood detector is looked at, and how soon again when it says something new.
const FLOOD_EVERY: Duration = Duration::from_secs(5);
const FLOOD_AGAIN: Duration = Duration::from_millis(500);
/// How often a cable with something on it is searched for more.
const SEARCH_EVERY: Duration = Duration::from_secs(600);
/// A value that could not be measured this many times in a row is not reported any more: the heartbeat
/// would repeat the last one as if it were measured.
const MISSES: u8 = 3;
/// What the nodes' thermometers report, in hundredths of a degree (a DS18B20 goes down to -55 °C).
const COLDEST: i16 = -4000;

/// What a terminal's task does with it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Nothing: it is off, or belongs to 1-Wire.
    Rest,
    /// Count pulses, from here on.
    Pulse(u32),
    Contact,
    Flood,
}

static ROLES: [Signal<CriticalSectionRawMutex, Role>; 2] = [Signal::new(), Signal::new()];
/// A terminal's task has let go of the line and taken up its new role.
static TAKEN: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The module, once found.
static MODULE: Mutex<Cell<Option<SensorModule>>> = Mutex::new(Cell::new(None));

fn module() -> Option<SensorModule> {
    critical_section::with(|cs| MODULE.borrow(cs).get())
}

fn set_module(module: Option<SensorModule>) {
    critical_section::with(|cs| MODULE.borrow(cs).set(module));
}

/// What `sensor status` shows of 1-Wire: each device with its last reading.
#[derive(Clone, Copy)]
struct OneWire {
    soil: Option<(Rom, Option<soil::Reading>)>,
    probes: [Option<(Rom, Option<i16>)>; PROBES],
}

const NO_DEVICES: OneWire = OneWire {
    soil: None,
    probes: [None; PROBES],
};
static ONE_WIRE: Mutex<Cell<OneWire>> = Mutex::new(Cell::new(NO_DEVICES));
/// What the two terminals' contact or flood detector said last.
static SEEN: Mutex<Cell<[Option<bool>; 2]>> = Mutex::new(Cell::new([None; 2]));

fn set_seen(t: Terminal, seen: Option<bool>) {
    critical_section::with(|cs| {
        let mut all = SEEN.borrow(cs).get();
        all[t as usize] = seen;
        SEEN.borrow(cs).set(all);
    });
}

fn role_name(t: Terminal) -> &'static str {
    let names = match t {
        Terminal::A => prop::INPUTS_A,
        Terminal::B => prop::INPUTS_B,
    };
    names[taf::setting(INPUT[t as usize]) as usize]
}

fn water_or_dry(water: bool) -> &'static str {
    if water { "water" } else { "dry" }
}

/// `sensor status`: the module, and what is on each terminal.
fn cmd_status(ctx: &mut shell::Ctx<'_>, _args: &[&str]) -> ShellResult {
    let _ = match module() {
        Some(m) => writeln!(ctx, "module: Sensor Module R{}", m.revision()),
        None => writeln!(ctx, "module: not found"),
    };
    let (seen, one_wire) = critical_section::with(|cs| (SEEN.borrow(cs).get(), ONE_WIRE.borrow(cs).get()));
    for t in Terminal::ALL {
        let _ = write!(ctx, "terminal {t}: {}", role_name(t));
        let _ = match (sensor::pulses(t), seen[t as usize]) {
            (Some(count), _) => writeln!(ctx, ", {count}"),
            (None, Some(seen)) => match taf::setting(INPUT[t as usize]) {
                AS_FLOOD => writeln!(ctx, ", {}", water_or_dry(seen)),
                _ => writeln!(ctx, ", {}", prop::CONTACT[seen as usize]),
            },
            (None, None) => writeln!(ctx),
        };
    }
    if let Some((rom, reading)) = one_wire.soil {
        let _ = write!(ctx, "soil ({rom}): ");
        let _ = match reading {
            Some(r) => writeln!(
                ctx,
                "{}, {} °C",
                r.moisture,
                props::Fixed(r.temperature.into(), 2)
            ),
            None => writeln!(ctx, "not measured"),
        };
    }
    for (i, probe) in one_wire.probes.iter().enumerate() {
        if let Some((rom, reading)) = probe {
            let _ = write!(ctx, "probe-{} ({rom}): ", i + 1);
            let _ = match reading {
                Some(centi) => writeln!(ctx, "{} °C", props::Fixed((*centi).into(), 2)),
                None => writeln!(ctx, "not measured"),
            };
        }
    }
    ShellResult::Ok
}

fn flash() {
    if taf::led_on()
        && let Some(led) = taf::led()
    {
        led.flash(100);
    }
}

// ---- the terminals ---------------------------------------------------------------------------------

/// The role of terminal `t` by its setting; one that counts goes on from the stored count.
fn role(t: Terminal, kv: Nv) -> Role {
    match taf::setting(INPUT[t as usize]) {
        PULSE => Role::Pulse(stored(t, kv)),
        AS_CONTACT => Role::Contact,
        AS_FLOOD => Role::Flood,
        _ => Role::Rest,
    }
}

fn debounce() -> Duration {
    Duration::from_millis(taf::setting(prop::DEBOUNCE) as u64)
}

/// One terminal, in the role that the other task gives it.
#[embassy_executor::task(pool_size = 2)]
async fn terminal(mut line: Line) {
    let t = line.terminal();
    let changed = &ROLES[t as usize];
    let mut role = Role::Rest;
    loop {
        let next = match role {
            Role::Rest => changed.wait().await,
            Role::Pulse(from) => {
                line.count(from, debounce()).await;
                changed.wait().await
            }
            Role::Contact => contact(&mut line).await,
            Role::Flood => flood(&mut line).await,
        };
        // (Not from one rest to the next: 1-Wire may have the line.)
        if role != Role::Rest {
            line.rest();
            set_seen(t, None);
            for id in [COUNT, CONTACT, FLOOD] {
                taf::forget(id[t as usize]);
            }
        }
        role = next;
        TAKEN.signal(());
    }
}

/// Report a contact until the terminal's role changes; returns the new one.
async fn contact(line: &mut Line) -> Role {
    let t = line.terminal();
    let changed = &ROLES[t as usize];
    let mut was = None;
    loop {
        match select(changed.wait(), line.contact(was, debounce())).await {
            Either::First(role) => return role,
            Either::Second(open) => {
                if was.is_some() {
                    flash();
                }
                was = Some(open);
                info!(target: "sensor", "contact {t} {}", prop::CONTACT[open as usize]);
                set_seen(t, was);
                taf::report(CONTACT[t as usize], open.into());
            }
        }
        if let Ok(role) = with_timeout(CONTACT_GAP, changed.wait()).await {
            return role;
        }
    }
}

/// Report a flood detector until the terminal's role changes; returns the new one.
async fn flood(line: &mut Line) -> Role {
    let t = line.terminal();
    let changed = &ROLES[t as usize];
    // What was reported, and what was seen after that: it has to be seen twice.
    let (mut was, mut last) = (None, None);
    let mut misses = 0;
    loop {
        let seen = match module() {
            Some(module) => module.is_open(line).await.ok(),
            None => None,
        };
        let again = seen.is_some() && seen != was && seen != last;
        if let Some(water) = seen {
            misses = 0;
            if seen != was && seen == last {
                if was.is_some() || water {
                    flash();
                }
                was = seen;
                info!(target: "sensor", "flood detector {t}: {}", water_or_dry(water));
                set_seen(t, seen);
                taf::report(FLOOD[t as usize], water.into());
            }
        } else if misses < MISSES {
            misses += 1;
            if misses == MISSES {
                warn!(target: "sensor", "flood detector {t} not read (no Sensor Module)");
                was = None;
                set_seen(t, None);
                taf::forget(FLOOD[t as usize]);
                // The other task looks for it again.
                set_module(None);
            }
        }
        last = seen;
        let wait = if again { FLOOD_AGAIN } else { FLOOD_EVERY };
        if let Ok(role) = with_timeout(wait, changed.wait()).await {
            return role;
        }
    }
}

// ---- the counts --------------------------------------------------------------------------------------

fn stored(t: Terminal, kv: Nv) -> u32 {
    let count = kv.scope(NS_APP).get::<u32>(KEY_COUNT[t as usize]);
    count.ok().flatten().unwrap_or(0)
}

/// Store the counts that moved.
fn save_counts(kv: Nv) {
    for t in Terminal::ALL {
        if let Some(count) = sensor::pulses(t)
            && stored(t, kv) != count
            && kv.scope(NS_APP).set(KEY_COUNT[t as usize], &count).is_err()
        {
            warn!(target: "sensor", "count {t} not stored");
        }
    }
}

// ---- 1-Wire, and the whole -----------------------------------------------------------------------------

/// Whether the settings leave terminal B to 1-Wire, and terminal A where the supply comes from it.
fn one_wire(module: Option<SensorModule>) -> bool {
    taf::setting(prop::INPUT_B) == OFF_OR_ONE_WIRE
        && (taf::setting(prop::INPUT_A) == OFF_OR_ONE_WIRE
            || module.is_none_or(|m| m.revision() == Revision::R1_1))
}

/// Say it when 1-Wire is set, but has no supply.
fn check_supply() {
    if taf::setting(prop::INPUT_B) == OFF_OR_ONE_WIRE && !one_wire(module()) {
        warn!(target: "sensor", "1-Wire on a Sensor Module R1.0 needs input-a off (terminal A supplies it)");
    }
}

/// Give the terminals their roles by the settings. 1-Wire lets go of them first.
async fn take_up_roles(cable: &mut Cable, kv: Nv) {
    if !one_wire(module()) {
        lose(cable).await;
    }
    check_supply();
    save_counts(kv);
    for t in Terminal::ALL {
        ROLES[t as usize].signal(role(t, kv));
        TAKEN.wait().await;
    }
}

/// Switch 1-Wire off, and stop reporting what was on it.
async fn lose(cable: &mut Cable) {
    cable.off().await;
    for id in [prop::MOISTURE, prop::MOISTURE_RAW, prop::TEMPERATURE_SOIL]
        .into_iter()
        .chain(TEMPERATURE_PROBE)
    {
        taf::forget(id);
    }
    critical_section::with(|cs| ONE_WIRE.borrow(cs).set(NO_DEVICES));
}

/// Report a reading of a device that failed the last `missed` times. Without one the property is not
/// reported any more once that is [`MISSES`] times; and at once if it is not the device that failed (the value
/// is none that the property can have).
fn report(id: u8, value: Option<i32>, delta: i32, missed: u8) {
    match value {
        Some(value) => taf::report_delta(id, value, delta.clamp(0, u16::MAX.into()) as u16),
        None if missed == 0 || missed >= MISSES => taf::forget(id),
        None => {}
    }
}

/// Rounds in a row without a reading, by device.
#[derive(Default)]
struct Missed {
    soil: u8,
    probes: [u8; PROBES],
}

/// Count a device's round, and say why it has no reading the first times.
fn note<T: Copy>(name: impl Display, reading: &Result<T, Error>, missed: &mut u8) -> Option<T> {
    match reading {
        Ok(reading) => {
            *missed = 0;
            Some(*reading)
        }
        Err(e) => {
            *missed = missed.saturating_add(1);
            if *missed <= MISSES {
                warn!(target: "sensor", "{name}: {e}");
            }
            None
        }
    }
}

/// Report a measurement. Returns whether any device is still there.
fn report_measured(cable: &Cable, measured: &Measured, missed: &mut Missed) -> bool {
    let delta = taf::setting(common::TEMPERATURE_DELTA);
    let warm = |centi: i16| (centi >= COLDEST).then_some(i32::from(centi));
    let mut status = NO_DEVICES;
    let mut there = false;
    if let Some(rom) = cable.soil {
        let soil = note("Soil Sensor", &measured.soil, &mut missed.soil);
        let (dry, wet) = (taf::setting(prop::MOISTURE_DRY), taf::setting(prop::MOISTURE_WET));
        let moisture_delta = taf::setting(prop::MOISTURE_DELTA);
        let moisture = soil.and_then(|r| soil::percent(r.moisture, dry, wet));
        report(prop::MOISTURE, moisture, moisture_delta, missed.soil);
        // The same step, in the sensor's own numbers.
        let raw_delta = (wet - dry) * moisture_delta / 1000;
        let raw = soil.map(|r| r.moisture.into());
        report(prop::MOISTURE_RAW, raw, raw_delta, missed.soil);
        let temperature = soil.and_then(|r| warm(r.temperature));
        report(prop::TEMPERATURE_SOIL, temperature, delta, missed.soil);
        status.soil = Some((rom, soil));
        there |= missed.soil < MISSES;
    }
    for (i, (rom, reading)) in cable.probes.iter().zip(&measured.probes).enumerate() {
        if let Some(rom) = rom {
            let missed = &mut missed.probes[i];
            let centi = note(format_args!("probe-{}", i + 1), reading, missed);
            report(TEMPERATURE_PROBE[i], centi.and_then(warm), delta, *missed);
            status.probes[i] = Some((*rom, centi));
            there |= *missed < MISSES;
        }
    }
    critical_section::with(|cs| ONE_WIRE.borrow(cs).set(status));
    there
}

/// Everything but the terminals' contacts and flood detectors: the module, 1-Wire, the counts and the
/// settings.
#[embassy_executor::task]
async fn sensors(bus: I2cBus, kv: Nv) {
    let mut cable = Cable::new();
    let mut missed = Missed::default();
    let mut search_at = Instant::MIN;
    let mut save_at = Instant::now() + SAVE_EVERY;
    take_up_roles(&mut cable, kv).await;
    loop {
        match select(taf::round(), taf::next_change()).await {
            Either::First(round) => {
                let wanted = one_wire(module());
                // (Nothing on 1-Wire may be a module that was unplugged and has forgotten everything.)
                if module().is_none() || wanted && !cable.is_on() {
                    lose(&mut cable).await;
                    let found = SensorModule::probe(bus).await;
                    if let (None, Some(found)) = (module(), found) {
                        info!(target: "sensor", "Sensor Module R{}", found.revision());
                        set_module(Some(found));
                        check_supply();
                    }
                    set_module(found);
                }
                let now = Instant::now();
                if let Some(module) = module()
                    && one_wire(Some(module))
                {
                    if !cable.is_on() {
                        cable.find(module).await;
                        missed = Missed::default();
                        search_at = now + SEARCH_EVERY;
                    } else if now >= search_at {
                        cable.search().await;
                        search_at = now + SEARCH_EVERY;
                    }
                }
                if cable.is_on() {
                    let measured = cable.measure().await;
                    if !report_measured(&cable, &measured, &mut missed) {
                        warn!(target: "sensor", "nothing answers on 1-Wire");
                        lose(&mut cable).await;
                    }
                }
                for t in Terminal::ALL {
                    if let Some(count) = sensor::pulses(t) {
                        taf::report(COUNT[t as usize], count as i32);
                    }
                }
                if now >= save_at {
                    save_at = now + SAVE_EVERY;
                    save_counts(kv);
                }
                // The round's reports may go now, in one uplink.
                drop(round);
            }
            Either::Second(taf::Change::Control { id, value }) => {
                for t in Terminal::ALL {
                    if id == COUNT[t as usize] {
                        if sensor::pulses(t).is_some() {
                            sensor::set_pulses(t, value as u32);
                            taf::report(id, value);
                            save_counts(kv);
                        } else {
                            warn!(target: "sensor", "count {t} set, but the terminal counts no pulses");
                        }
                    }
                }
            }
            Either::Second(taf::Change::Setting { id }) => {
                if matches!(id, prop::INPUT_A | prop::INPUT_B | prop::DEBOUNCE) {
                    take_up_roles(&mut cable, kv).await;
                } // the others are read where they are used
            }
        }
    }
}

async fn run(b: Board) {
    for line in Line::new(b.sensor) {
        b.spawner.spawn(terminal(line).unwrap());
    }
    b.spawner.spawn(sensors(b.i2c, b.kv).unwrap());
    taf::run(tower::taf_base!(b), &APP).await
}

app!(run, commands: COMMANDS, settings: APP.settings);
