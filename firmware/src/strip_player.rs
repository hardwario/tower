//! A player of the LED strip effects: the render loop, its state and the `strip` shell commands, for
//! the apps `led_strip` and `radio_actuator`.
//!
//! [`play`] renders the selected effect at 50 fps on a [`Strip`] (or idles at 10 Hz while the strip
//! is off, to save power). What it renders is in atomics, which the `strip` commands ([`MENU`]) and an
//! app change through the same setters while it runs. [`load`] and [`save`] keep that state in the
//! EEPROM; [`changed`] says when there is something to save.

use core::fmt::Write as _;
use core::ops::RangeInclusive;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, Ordering::Relaxed};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Ticker, Timer};
use log::{error, info};
use postcard_schema::Schema;
use serde::{Deserialize, Serialize};
use tower_protocol::props::actuator;

use crate::shell::{Args, Ctx, Entry, ShellResult};
use crate::storage::{NS_STRIP, Nv};
use crate::strip::{
    Balls, CYAN, Fire, Gamma, MAGENTA, RED, Rgb, Rng, Strip, WARM_WHITE, YELLOW, palette, parse_color,
};

/// One animation step at 100 % speed.
const STEP_MS: u64 = 20;
/// Frame period (50 fps; a 144-pixel RGBW frame renders well within it).
const FRAME_MS: u64 = 20;

/// The effects, by the names the shell takes and a host sets.
pub const EFFECTS: &[&str] = actuator::EFFECTS;
/// The palettes' names, in the order of [`palette::ALL`].
const PALETTES: [&str; palette::ALL.len()] = {
    let mut names = [""; palette::ALL.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = palette::ALL[i].0;
        i += 1;
    }
    names
};
/// In the order of [`Gamma::ALL`].
const GAMMAS: [&str; Gamma::ALL.len()] = ["linear", "2.0", "2.2", "2.8"];
const ON_OFF: [&str; 2] = ["on", "off"];

// --- the state, shared by the setters and the render loop -------------------------------------

static EFFECT: AtomicU8 = AtomicU8::new(0);
static ON: AtomicBool = AtomicBool::new(true);
static BRIGHTNESS: AtomicU8 = AtomicU8::new(30);
static COLOR: AtomicU32 = AtomicU32::new(WARM_WHITE.to_hex());
static PALETTE: AtomicU8 = AtomicU8::new(0);
static SPEED: AtomicU16 = AtomicU16::new(100);
static GAMMA: AtomicU8 = AtomicU8::new(1); // 2.0
static DITHER: AtomicBool = AtomicBool::new(true);
static REVERSED: AtomicBool = AtomicBool::new(false);
static LIMIT_MA: AtomicU32 = AtomicU32::new(1500);
static SUNRISE_MIN: AtomicU16 = AtomicU16::new(30);
/// Time of day minus uptime, in seconds (mod one day): the clock.
static CLOCK_OFFSET: AtomicU32 = AtomicU32::new(0);
/// Start the effect from its beginning (a new sunrise).
static RESTART: AtomicBool = AtomicBool::new(false);
/// A setter was called ([`changed`]).
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
// What the render loop reports back.
static CURRENT_MA: AtomicU32 = AtomicU32::new(0);
static FRAME_US: AtomicU32 = AtomicU32::new(0);
static EFFECT_US: AtomicU32 = AtomicU32::new(0);

/// The state as [`save`] stores it, at [`KEY_STATE`].
#[derive(Serialize, Deserialize, Schema, PartialEq)]
struct Saved {
    effect: u8,
    on: bool,
    brightness: u8,
    color: u32,
    palette: u8,
    speed: u16,
    gamma: u8,
    dither: bool,
    reversed: bool,
    limit_ma: u32,
    sunrise_min: u16,
}

/// The record's local in [`NS_STRIP`].
const KEY_STATE: u8 = 0;

impl Saved {
    fn capture() -> Self {
        Self {
            effect: EFFECT.load(Relaxed),
            on: ON.load(Relaxed),
            brightness: BRIGHTNESS.load(Relaxed),
            color: COLOR.load(Relaxed),
            palette: PALETTE.load(Relaxed),
            speed: SPEED.load(Relaxed),
            gamma: GAMMA.load(Relaxed),
            dither: DITHER.load(Relaxed),
            reversed: REVERSED.load(Relaxed),
            limit_ma: LIMIT_MA.load(Relaxed),
            sunrise_min: SUNRISE_MIN.load(Relaxed),
        }
    }

    /// Apply a loaded record, clamping anything out of range to a valid value.
    fn apply(&self) {
        EFFECT.store(self.effect.min(EFFECTS.len() as u8 - 1), Relaxed);
        ON.store(self.on, Relaxed);
        BRIGHTNESS.store(self.brightness.min(100), Relaxed);
        COLOR.store(self.color & 0xFF_FFFF, Relaxed);
        PALETTE.store(self.palette.min(PALETTES.len() as u8 - 1), Relaxed);
        SPEED.store(self.speed.clamp(10, 1000), Relaxed);
        GAMMA.store(self.gamma.min(GAMMAS.len() as u8 - 1), Relaxed);
        DITHER.store(self.dither, Relaxed);
        REVERSED.store(self.reversed, Relaxed);
        LIMIT_MA.store(self.limit_ma, Relaxed);
        SUNRISE_MIN.store(self.sunrise_min.clamp(1, 240), Relaxed);
    }
}

/// Take the stored state, if there is one. Before [`play`].
pub fn load(kv: Nv) {
    match kv.scope(NS_STRIP).get::<Saved>(KEY_STATE) {
        Ok(Some(s)) => {
            s.apply();
            info!(target: "strip", "settings loaded");
        }
        Ok(None) => {}
        Err(e) => error!(target: "strip", "settings not loaded, using the defaults: {e}"),
    }
}

/// Store the state, if it is not what is stored already (`strip save`).
pub fn save(kv: Nv) -> Result<(), crate::storage::Error> {
    let (kv, now) = (kv.scope(NS_STRIP), Saved::capture());
    if matches!(kv.get::<Saved>(KEY_STATE), Ok(Some(stored)) if stored == now) {
        return Ok(());
    }
    kv.set(KEY_STATE, &now)
}

/// Wait until something that [`save`] stores was set, by whomever, since the last call. One waiter.
pub async fn changed() {
    CHANGED.wait().await;
}

// --- the setters, for an app and the `strip` commands ------------------------------------------

/// Whether the strip is on.
pub fn is_on() -> bool {
    ON.load(Relaxed)
}

/// Turn the strip on or off.
pub fn set_on(on: bool) {
    ON.store(on, Relaxed);
    CHANGED.signal(());
}

/// The effect's index in [`EFFECTS`].
pub fn effect() -> usize {
    EFFECT.load(Relaxed) as usize % EFFECTS.len()
}

/// Start effect `index` of [`EFFECTS`] from its beginning, and turn the strip on.
pub fn set_effect(index: usize) {
    if index < EFFECTS.len() {
        EFFECT.store(index as u8, Relaxed);
        RESTART.store(true, Relaxed);
        set_on(true);
    }
}

/// Go on to the next effect; its index.
pub fn next_effect() -> usize {
    let next = (effect() + 1) % EFFECTS.len();
    set_effect(next);
    next
}

/// The brightness, 0 to 100 (perceptual %).
pub fn brightness() -> u8 {
    BRIGHTNESS.load(Relaxed)
}

pub fn set_brightness(percent: u8) {
    BRIGHTNESS.store(percent.min(100), Relaxed);
    CHANGED.signal(());
}

/// The colour of the one-colour effects, `0xRRGGBB`.
pub fn color() -> u32 {
    COLOR.load(Relaxed)
}

pub fn set_color(rgb: u32) {
    COLOR.store(rgb & 0xFF_FFFF, Relaxed);
    CHANGED.signal(());
}

/// The animation speed, % of normal.
pub fn speed() -> u16 {
    SPEED.load(Relaxed)
}

pub fn set_speed(percent: u16) {
    SPEED.store(percent.clamp(10, 1000), Relaxed);
    CHANGED.signal(());
}

// --- shell commands ------------------------------------------------------------------------

/// The position of a command's argument among `names`.
fn pick(names: &[&str], args: &[&str]) -> Option<usize> {
    let arg = args.first()?;
    names.iter().position(|name| name == arg)
}

/// A command's argument as a number, if it is in `range`.
fn number(args: &[&str], range: RangeInclusive<u32>) -> Option<u32> {
    args.first()?.parse().ok().filter(|n| range.contains(n))
}

fn cmd_status(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let on_off = |b: bool| if b { "on" } else { "off" };
    let ms = |us: u32| (us / 1000, us % 1000 / 100);
    let tod = time_of_day();
    let _ = writeln!(ctx, "strip: {}", on_off(ON.load(Relaxed)));
    let _ = writeln!(ctx, "effect: {}", EFFECTS[effect()]);
    let _ = writeln!(ctx, "brightness: {} %", BRIGHTNESS.load(Relaxed));
    let _ = writeln!(ctx, "color: #{:06x}", COLOR.load(Relaxed));
    let _ = writeln!(ctx, "palette: {}", PALETTES[PALETTE.load(Relaxed) as usize]);
    let _ = writeln!(ctx, "speed: {} %", SPEED.load(Relaxed));
    let _ = writeln!(ctx, "gamma: {}", GAMMAS[GAMMA.load(Relaxed) as usize]);
    let _ = writeln!(ctx, "dither: {}", on_off(DITHER.load(Relaxed)));
    let _ = writeln!(ctx, "reverse: {}", on_off(REVERSED.load(Relaxed)));
    let _ = match LIMIT_MA.load(Relaxed) {
        0 => writeln!(ctx, "limit: off"),
        ma => writeln!(ctx, "limit: {ma} mA"),
    };
    let _ = writeln!(ctx, "current: {} mA", CURRENT_MA.load(Relaxed));
    let (frame, effect) = (ms(FRAME_US.load(Relaxed)), ms(EFFECT_US.load(Relaxed)));
    let _ = writeln!(ctx, "frame: {}.{} ms", frame.0, frame.1);
    let _ = writeln!(ctx, "frame-effect: {}.{} ms", effect.0, effect.1);
    let _ = writeln!(ctx, "underruns: {}", crate::drivers::ws2812::underruns());
    let _ = writeln!(ctx, "cuts: {}", crate::drivers::ws2812::cuts());
    let _ = writeln!(ctx, "sunrise: {} min", SUNRISE_MIN.load(Relaxed));
    let _ = writeln!(
        ctx,
        "time: {:02}:{:02}:{:02}",
        tod / 3600,
        tod / 60 % 60,
        tod % 60
    );
    ShellResult::Ok
}

fn cmd_effect(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    match pick(EFFECTS, args) {
        Some(i) => {
            set_effect(i);
            let _ = writeln!(ctx, "effect {}", EFFECTS[i]);
            ShellResult::Ok
        }
        None => {
            let _ = write!(ctx, "usage: strip effect <");
            for (i, e) in EFFECTS.iter().enumerate() {
                let _ = write!(ctx, "{}{}", if i > 0 { "|" } else { "" }, e);
            }
            let _ = writeln!(ctx, ">");
            ShellResult::BadArgument
        }
    }
}

fn cmd_next(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let _ = writeln!(ctx, "effect {}", EFFECTS[next_effect()]);
    ShellResult::Ok
}

fn cmd_on(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    set_on(true);
    let _ = writeln!(ctx, "on");
    ShellResult::Ok
}

fn cmd_off(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    set_on(false);
    let _ = writeln!(ctx, "off");
    ShellResult::Ok
}

fn cmd_brightness(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(percent) = number(args, 0..=100) else {
        return ctx.usage("strip brightness <0-100>");
    };
    set_brightness(percent as u8);
    let _ = writeln!(ctx, "brightness {percent} %");
    ShellResult::Ok
}

fn cmd_color(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(color) = args.first().and_then(|a| parse_color(a)) else {
        return ctx.usage("strip color <name|#rrggbb> (red, green, blue, warm, white, ...)");
    };
    set_color(color.to_hex());
    let _ = writeln!(ctx, "color #{:06x}", color.to_hex());
    ShellResult::Ok
}

fn cmd_palette(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(i) = pick(&PALETTES, args) else {
        return ctx.usage("strip palette <lava|ocean|forest|party|heat|sunrise>");
    };
    PALETTE.store(i as u8, Relaxed);
    CHANGED.signal(());
    let _ = writeln!(ctx, "palette {}", PALETTES[i]);
    ShellResult::Ok
}

fn cmd_speed(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(percent) = number(args, 10..=1000) else {
        return ctx.usage("strip speed <10-1000> (% of normal)");
    };
    set_speed(percent as u16);
    let _ = writeln!(ctx, "speed {percent} %");
    ShellResult::Ok
}

fn cmd_gamma(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(i) = pick(&GAMMAS, args) else {
        return ctx.usage("strip gamma <linear|2.0|2.2|2.8>");
    };
    GAMMA.store(i as u8, Relaxed);
    CHANGED.signal(());
    let _ = writeln!(ctx, "gamma {}", GAMMAS[i]);
    ShellResult::Ok
}

fn cmd_dither(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    set_switch(ctx, args, &DITHER, "dither")
}

fn cmd_reverse(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    set_switch(ctx, args, &REVERSED, "reverse")
}

fn set_switch(ctx: &mut Ctx<'_>, args: &[&str], switch: &AtomicBool, name: &str) -> ShellResult {
    let Some(i) = pick(&ON_OFF, args) else {
        let _ = writeln!(ctx, "usage: strip {name} <on|off>");
        return ShellResult::BadArgument;
    };
    switch.store(ON_OFF[i] == "on", Relaxed);
    CHANGED.signal(());
    let _ = writeln!(ctx, "{name} {}", ON_OFF[i]);
    ShellResult::Ok
}

fn cmd_limit(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let ma = match args {
        ["off"] => 0,
        _ => match number(args, 100..=20_000) {
            Some(ma) => ma,
            None => return ctx.usage("strip limit <100-20000 mA|off>"),
        },
    };
    LIMIT_MA.store(ma, Relaxed);
    CHANGED.signal(());
    let _ = match ma {
        0 => writeln!(ctx, "limit off"),
        ma => writeln!(ctx, "limit {ma} mA"),
    };
    ShellResult::Ok
}

/// Only for a board that no host tells the time.
fn cmd_time(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    if crate::taf::local_time().is_some() {
        let _ = writeln!(ctx, "not set: the gateway's host sets this clock");
        return ShellResult::Failed;
    }
    let parsed = args.first().and_then(|a| {
        let mut parts = a.split(':').map(|p| p.parse::<u32>().ok());
        let (h, m) = (parts.next()??, parts.next()??);
        let s = match parts.next() {
            Some(s) => s?,
            None => 0,
        };
        (parts.next().is_none() && h < 24 && m < 60 && s < 60).then(|| h * 3600 + m * 60 + s)
    });
    match parsed {
        Some(tod) => {
            let up = (Instant::now().as_secs() % 86_400) as u32;
            CLOCK_OFFSET.store((tod + 86_400 - up) % 86_400, Relaxed);
            let _ = writeln!(
                ctx,
                "clock {:02}:{:02}:{:02}",
                tod / 3600,
                tod / 60 % 60,
                tod % 60
            );
            ShellResult::Ok
        }
        None => ctx.usage("strip time <hh:mm[:ss]>"),
    }
}

fn cmd_sunrise(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(minutes) = number(args, 1..=240) else {
        return ctx.usage("strip sunrise <1-240 minutes>");
    };
    SUNRISE_MIN.store(minutes as u16, Relaxed);
    set_effect(SUNRISE);
    let _ = writeln!(ctx, "sunrise over {minutes} min");
    ShellResult::Ok
}

/// The sunrise's place in [`EFFECTS`].
const SUNRISE: usize = tower_protocol::props::index(EFFECTS, "sunrise") as usize;

fn cmd_save(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    match save(ctx.kv) {
        Ok(()) => {
            let _ = writeln!(ctx, "saved");
            ShellResult::Ok
        }
        Err(e) => {
            let _ = writeln!(ctx, "not saved: {e}");
            ShellResult::Storage
        }
    }
}

/// Over the radio (`radio_actuator`'s remote shell) anyone who can publish to the gateway's MQTT can
/// queue a line, so two commands are console-only: `limit` (raising or lifting the current limit
/// can overload the supply) and `save` (EEPROM wear; `radio_actuator` stores changes by itself).
static STRIP_COMMANDS: &[Entry] = &[
    Entry::cmd("status", Args::None, cmd_status),
    Entry::cmd("effect", Args::Values(EFFECTS), cmd_effect),
    Entry::cmd("next", Args::None, cmd_next),
    Entry::cmd("on", Args::None, cmd_on),
    Entry::cmd("off", Args::None, cmd_off),
    Entry::cmd("brightness", Args::None, cmd_brightness),
    Entry::cmd("color", Args::None, cmd_color),
    Entry::cmd("palette", Args::Values(&PALETTES), cmd_palette),
    Entry::cmd("speed", Args::None, cmd_speed),
    Entry::cmd("gamma", Args::Values(&GAMMAS), cmd_gamma),
    Entry::cmd("dither", Args::Values(&ON_OFF), cmd_dither),
    Entry::cmd("reverse", Args::Values(&ON_OFF), cmd_reverse),
    Entry::cmd_console_only("limit", Args::None, cmd_limit),
    Entry::cmd("time", Args::None, cmd_time),
    Entry::cmd("sunrise", Args::None, cmd_sunrise),
    Entry::cmd_console_only("save", Args::None, cmd_save),
];

/// The `strip` shell commands: mount them in the app's command tree.
pub const MENU: Entry = Entry::menu("strip", STRIP_COMMANDS);

/// The clock's time of day, in seconds since midnight: the wall clock when a taf node has synced
/// it, else the uptime plus the `strip time` offset.
fn time_of_day() -> u32 {
    if let Some(t) = crate::taf::local_time() {
        return u32::from(t.minute) * 60 + u32::from(t.second);
    }
    ((Instant::now().as_secs() % 86_400) as u32 + CLOCK_OFFSET.load(Relaxed)) % 86_400
}

// --- the render loop -----------------------------------------------------------------------

/// The state of the effect that keeps one between frames.
enum EffectState<const N: usize> {
    None,
    Fire(Fire<N>),
    Balls(Balls<4>),
}

/// Render the strip forever (see the module docs).
pub async fn play<const N: usize, const B: usize>(strip: &mut Strip<N, B>) -> ! {
    let mut rng = Rng::new(crate::rng::rand_u32());
    // The two effects with state of their own share one slot (one runs at a time): RAM.
    let mut state = EffectState::None;

    let mut ticker = Ticker::every(Duration::from_millis(FRAME_MS));
    let mut effect = usize::MAX; // none yet: the first frame logs the effect
    let mut was_on = !ON.load(Relaxed);
    let mut started = Instant::now();
    let mut last = started;
    let mut steps: u64 = 0; // elapsed ms x speed %, since the effect started
    let mut t_prev: u32 = 0; // the step of the previous frame
    info!(target: "strip", "{} pixels", N);

    loop {
        let on = ON.load(Relaxed);
        let now = Instant::now();
        let current = EFFECT.load(Relaxed) as usize % EFFECTS.len();
        // (Load then store, not swap: the M0+ has no atomic read-modify-write, and a restart
        // requested between the two is only a restart missed.)
        let restart = RESTART.load(Relaxed);
        if current != effect || restart {
            RESTART.store(false, Relaxed);
            effect = current;
            started = now;
            steps = 0;
            t_prev = 0;
            strip.clear();
            info!(target: "strip", "effect {}", EFFECTS[effect]);
        }
        if on != was_on {
            was_on = on;
            info!(target: "strip", "{}", if on { "on" } else { "off" });
            if on {
                // While off the loop waited on its own timer, and a Ticker catches up on every
                // tick it missed: without a reset it would run flat out for hours after a long off.
                ticker.reset();
            }
        }

        strip.render.brightness = BRIGHTNESS.load(Relaxed);
        strip.render.gamma = Gamma::ALL[GAMMA.load(Relaxed) as usize % Gamma::ALL.len()];
        strip.render.dither = DITHER.load(Relaxed);
        strip.render.reversed = REVERSED.load(Relaxed);
        strip.render.power_limit_ma = LIMIT_MA.load(Relaxed);

        let dt = now.duration_since(last).as_millis();
        last = now;
        steps += dt * SPEED.load(Relaxed) as u64;
        let t = (steps / (STEP_MS * 100)) as u32;
        // Steps since the last frame, for the effects that advance their state step by step
        // (fire, sparkle, the meteor's tail), so they follow `speed` too; capped after a stall.
        let advance = t.wrapping_sub(t_prev).min(8);
        t_prev = t;
        let color = Rgb::from_hex(COLOR.load(Relaxed));
        let pal = palette::ALL[PALETTE.load(Relaxed) as usize % palette::ALL.len()].1;

        let t0 = Instant::now();
        if !on {
            strip.clear();
        } else {
            match EFFECTS[effect] {
                "rainbow" => strip.rainbow(t),
                "palette" => strip.palette_scroll(pal, t),
                "fire" => {
                    if !matches!(state, EffectState::Fire(_)) {
                        state = EffectState::Fire(Fire::new());
                    }
                    if let EffectState::Fire(fire) = &mut state {
                        for _ in 0..advance {
                            fire.step(&mut rng);
                        }
                        fire.draw(strip);
                    }
                }
                "twinkle" => strip.twinkle(color, t, 48),
                "candle" => strip.candle(t),
                "plasma" => strip.plasma(pal, t),
                "scanner" => strip.scanner(color, t, 16),
                "balls" => {
                    if !matches!(state, EffectState::Balls(_)) {
                        state = EffectState::Balls(Balls::new(N, 1400, [RED, YELLOW, CYAN, MAGENTA]));
                    }
                    if let EffectState::Balls(balls) = &mut state {
                        balls.step((dt * SPEED.load(Relaxed) as u64 / 100) as u32);
                        balls.draw(strip);
                    }
                }
                "meteor" => {
                    for k in 0..advance {
                        strip.meteor(color, t - advance + 1 + k, 4, &mut rng);
                    }
                }
                "sparkle" => {
                    for _ in 0..advance {
                        strip.sparkle(color, &mut rng);
                    }
                }
                "running" => strip.running_lights(color, t),
                "chase" => strip.theater_chase(color, t / 4),
                "wipe" => strip.wipe_in_out(color, t),
                "curtain" => strip.curtain(color, t / 2),
                "breathe" => strip.breathe(color, t),
                "solid" => strip.fill(color),
                "sunrise" => {
                    // Real time, whatever the speed: progress over the set length.
                    let total = SUNRISE_MIN.load(Relaxed) as u64 * 60_000;
                    let ms = now.duration_since(started).as_millis();
                    strip.sunrise((ms * 65_535 / total).min(65_535) as u16);
                }
                _ => {
                    let tod = time_of_day();
                    strip.clock((tod / 3600) as u8, (tod / 60 % 60) as u8, (tod % 60) as u8);
                }
            }
        }

        EFFECT_US.store(t0.elapsed().as_micros() as u32, Relaxed);
        strip.show().await;
        FRAME_US.store(t0.elapsed().as_micros() as u32, Relaxed);
        CURRENT_MA.store(strip.current_ma(), Relaxed);

        // Off: nothing moves, so look for changes only ten times a second (the MCU sleeps
        // between them, not in STOP: the driver's timer needs its clock).
        if on {
            ticker.next().await;
        } else {
            Timer::after_millis(100).await;
        }
    }
}
