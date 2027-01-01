//! **taf**, the TOWER Application Framework: the plumbing every standard TOWER radio app shares,
//! so an app is its business logic and nothing else.
//!
//! An app is a `Kind`, its property table (what it measures, what can be set, its settings), plus
//! a task that does its job and talks to the runtime through four calls. The standard apps' kinds are
//! in `tower_protocol::props`; an app of one's own declares its own, and the node describes itself to
//! the host with it. The calls:
//!
//! - [`report`]`(id, value)`: a property's current value. The runtime decides when it is worth an
//!   uplink (a change past `report-delta` for the temperature, any change for the rest, all of them
//!   on a heartbeat) and batches what is due into one `Report`.
//! - [`event`]`(id, value)`: something happened; one `Event` uplink with its running count.
//! - [`next_set`]: a `set` from the host (MQTT `nodes/{addr}/set/{prop}`) for one of the app's
//!   controls; a setting (`Param`) is stored by the runtime before the app hears of it.
//! - [`param`]`(id)`: a setting's current value (from EEPROM, the shell's `system settings`).
//!
//! The runtime ([`run`], which never returns) owns the radio and gives every app the same
//! behaviour: the Core button's gestures as `button` events, OTA pairing by a 5 s hold of it, the
//! power-up gesture of a paired node (pairing, factory reset), cable provisioning over USB, the unpaired LED cue, the heartbeat `Info` + full report, the remote
//! shell, settings over the radio, wall-clock time from the host ([`local_time`]), the watchdog,
//! and the Core Module's sensors: the temperature (read it with [`temperature`]) and the
//! accelerometer's `tilt` events.
//! Two radio classes: a **sleeping** node wakes the radio for an uplink and hears downlinks right
//! after it; a **listening** node (mains powered) keeps its receiver on, so a `set` takes effect at
//! once. The guide is `docs/firmware/taf.md`.
//!
//! ```ignore
//! const KIND: Kind = props::motion::KIND;
//! static SETTINGS: [shell::Setting; taf::settings_len(&KIND)] = taf::settings(&KIND);
//! static TABLE: [u8; taf::table_len(&KIND)] = taf::table(&KIND);
//!
//! async fn run(b: Board) {
//!     b.spawner.spawn(detector(Pir::new(b.pir)).unwrap());
//!     // The TMP112 and the accelerometer go to the runtime with `taf_base!`.
//!     taf::run(tower::taf_base!(b), &KIND, &SETTINGS, &TABLE).await
//! }
//! app!(run, commands: COMMANDS, settings: &SETTINGS);
//! ```

mod node;
mod sensors;

use core::cell::{Cell, RefCell};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use critical_section::Mutex;
use embassy_executor::Spawner;
use embassy_stm32::Peri;
use embassy_stm32::exti::ExtiInput;
use embassy_stm32::mode::Async;
use embassy_stm32::peripherals::{IWDG, PA15, PB3, PB4, PB5, PB7, PH1, SPI1};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use tower_protocol::props::{self, Access, Kind, Type};
use tower_protocol::radio::MAX_REPORT;
pub use tower_protocol::table::table_len;
use tower_taf::clock::{Local, WallClock};

use crate::shell::{self, Setting};
use crate::storage::Nv;
use crate::{button, led};

pub use node::run;

/// The SPIRIT1's lines, as [`Board`](crate::board::Board) hands them out.
pub struct RadioPins {
    pub sdn: Peri<'static, PB7>,
    pub cs: Peri<'static, PA15>,
    pub spi: Peri<'static, SPI1>,
    pub sck: Peri<'static, PB3>,
    pub mosi: Peri<'static, PB5>,
    pub miso: Peri<'static, PB4>,
    pub irq: ExtiInput<'static, Async>,
}

/// What the runtime takes from the board; build it with [`taf_base!`](crate::taf_base).
pub struct Base {
    pub spawner: Spawner,
    pub kv: Nv,
    pub iwdg: Peri<'static, IWDG>,
    pub led: Peri<'static, PH1>,
    /// The Core Module button, for the pairing gestures and the app's button events; `None` when
    /// the app gives it to a module driver (the LCD Module's buttons share its line): pair with
    /// [`request_pairing`] then.
    pub button: Option<ExtiInput<'static, Async>>,
    pub radio: RadioPins,
    /// The accelerometer's interrupt (INT1), for the runtime's tilt events.
    pub accel_int: ExtiInput<'static, Async>,
    /// I²C2, shared: the runtime's thermometer and accelerometer use it, and an app driver on the
    /// same bus copies the handle before [`run`] takes the base.
    pub i2c: crate::i2c::I2cBus,
}

/// Move the runtime's resources out of a [`Board`](crate::board::Board) (the app keeps the rest):
/// `taf_base!(b)`, or `taf_base!(b, no_button)` to leave the Core button to the app. The base
/// takes the TMP112's bus (shared as `i2c`) and the accelerometer's interrupt line.
#[macro_export]
macro_rules! taf_base {
    ($b:ident) => {
        $crate::taf_base!(@ $b, Some($b.button))
    };
    ($b:ident, no_button) => {
        $crate::taf_base!(@ $b, None)
    };
    (@ $b:ident, $button:expr) => {
        $crate::taf::Base {
            spawner: $b.spawner,
            kv: $b.kv,
            iwdg: $b.iwdg,
            led: $b.led,
            button: $button,
            radio: $crate::taf::RadioPins {
                sdn: $b.radio_sdn,
                cs: $b.radio_cs,
                spi: $b.radio_spi,
                sck: $b.radio_sck,
                mosi: $b.radio_mosi,
                miso: $b.radio_miso,
                irq: $b.radio_irq,
            },
            accel_int: $b.accel_int,
            i2c: $crate::i2c::I2cBus::share($b.tmp112.release()),
        }
    };
}

// ---- derived from the property tables ------------------------------------------------------------

/// The app's property table as the node sends it to a host that does not have it: what [`run`] takes as
/// its `table`. A table a host would refuse does not compile, and neither does one with more properties
/// to report than the runtime has room for.
pub const fn table<const N: usize>(kind: &Kind) -> [u8; N] {
    let (mut values, mut events) = (0, 0);
    let mut from_common = true;
    let mut i = 0;
    loop {
        let list = if from_common { props::COMMON } else { kind.props };
        if i == list.len() {
            if !from_common {
                break;
            }
            (from_common, i) = (false, 0);
            continue;
        }
        match list[i].access {
            Access::State | Access::Control => values += 1,
            Access::Event => events += 1,
            Access::Param | Access::LocalParam => {}
        }
        i += 1;
    }
    assert!(
        values <= SLOTS,
        "an app has at most 9 states and controls of its own (taf::SLOTS)"
    );
    assert!(
        events <= EVENT_IDS,
        "an app has at most 6 events of its own (taf::EVENT_IDS)"
    );
    tower_protocol::table::table(kind)
}

// ---- settings derived from the property tables ------------------------------------------------

const fn is_setting(p: &props::Prop) -> bool {
    matches!(p.access, Access::Param | Access::LocalParam)
}

/// How many shell settings `kind` has (its own and the common ones): the length of the array
/// [`settings`] builds.
pub const fn settings_len(kind: &Kind) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < props::COMMON.len() {
        if is_setting(&props::COMMON[i]) {
            n += 1;
        }
        i += 1;
    }
    let mut i = 0;
    while i < kind.props.len() {
        if is_setting(&kind.props[i]) {
            n += 1;
        }
        i += 1;
    }
    n
}

const fn setting_of(kind_of: &Kind, p: &props::Prop) -> Setting {
    let kind = match p.ty {
        Type::Bool => shell::Kind::Bool,
        Type::Number {
            min, max, decimals, ..
        } if decimals > 0 => shell::Kind::Fixed { min, max, decimals },
        Type::Number { min, max, .. } if min >= 0 => shell::Kind::Uint {
            min: min as u32,
            max: max as u32,
        },
        Type::Number { min, max, .. } => shell::Kind::Int { min, max },
        Type::Enum(names) => shell::Kind::Enum(names),
    };
    Setting {
        key: props::setting_key(kind_of, p.id),
        name: p.name,
        kind,
        default: p.default,
    }
}

/// The shell settings of `kind` (every `Param` and `LocalParam`, common ones first), at the keys
/// [`props::setting_key`] derives from the property ids: pass them to `app!` as `settings:`.
pub const fn settings<const N: usize>(kind: &Kind) -> [Setting; N] {
    const EMPTY: Setting = Setting {
        key: 0,
        name: "",
        kind: shell::Kind::Bool,
        default: "",
    };
    let mut out = [EMPTY; N];
    let mut n = 0;
    let mut i = 0;
    while i < props::COMMON.len() {
        if is_setting(&props::COMMON[i]) {
            out[n] = setting_of(kind, &props::COMMON[i]);
            n += 1;
        }
        i += 1;
    }
    let mut i = 0;
    while i < kind.props.len() {
        if is_setting(&kind.props[i]) {
            out[n] = setting_of(kind, &kind.props[i]);
            n += 1;
        }
        i += 1;
    }
    assert!(n == N, "settings: N must be settings_len(kind)");
    // [`CHANGED`] and [`Params`] have a bit for each.
    assert!(
        N <= 32,
        "settings: a kind has 32 at the most, the common ones among them"
    );
    out
}

// ---- the state the app and the runtime share --------------------------------------------------

/// One reported property: its latest value, and what the runtime last sent of it.
#[derive(Clone, Copy)]
struct Slot {
    id: u8,
    /// How far the value must be from the one last sent to be news (0: any change), in the
    /// property's wire units. `temperature/system`'s is the `report-delta` setting instead.
    /// 16 bits: it sits in the padding after `id`, so the table is no bigger for it.
    delta: u16,
    value: i32,
    sent: tower_taf::report::Reporter,
}

/// Reported properties the runtime keeps (an app reports a handful: the most, `radio_climate`
/// with both modules, nine; `radio_control` eight). A slot is 16 B of RAM in every app, and
/// `radio_control` sits at the stack floor, so there is one to spare, not more.
const SLOTS: usize = 10;

/// The event properties a kind may have: each has its running count in the runtime.
const EVENT_IDS: usize = 8;

struct Shared {
    kind: Option<&'static Kind>,
    settings: &'static [Setting],
    kv: Option<Nv>,
    led: Option<led::Led>,
    clock: WallClock,
}

static SHARED: Mutex<RefCell<Shared>> = Mutex::new(RefCell::new(Shared {
    kind: None,
    settings: &[],
    kv: None,
    led: None,
    clock: WallClock::new(),
}));

/// The most settings a kind of [`props::KINDS`] has.
const MAX_SETTINGS: usize = {
    let mut most = 0;
    let mut i = 0;
    while i < props::KINDS.len() {
        let n = settings_len(&props::KINDS[i]);
        if n > most {
            most = n;
        }
        i += 1;
    }
    most
};

/// The settings' values in RAM, an entry per entry of [`Shared::settings`], each read from the store
/// when it is asked for first. A read of the store goes through the whole log and checks every record,
/// some milliseconds of the CPU at work, and a round asks for about ten settings: on batteries that was
/// more than the round's measurements.
struct Params {
    values: [i32; MAX_SETTINGS],
    /// The entries that hold the stored value: a bit each.
    known: u32,
}

static PARAMS: Mutex<RefCell<Params>> = Mutex::new(RefCell::new(Params {
    values: [0; MAX_SETTINGS],
    known: 0,
}));

static SLOT_TABLE: Mutex<RefCell<heapless::Vec<Slot, SLOTS>>> =
    Mutex::new(RefCell::new(heapless::Vec::new()));
/// Events from the app, sent in order.
static EVENTS: Channel<CriticalSectionRawMutex, (u8, i32), 4> = Channel::new();
/// `set`s for the app's controls (two may wait), and [`NUDGE`].
static INBOX: Channel<CriticalSectionRawMutex, (u8, i32), 3> = Channel::new();
/// The settings that changed and the app has not heard of yet: a bit per entry of
/// [`Shared::settings`]. Bits, not messages in [`INBOX`]: none is lost while the app is busy, a
/// setting changed twice is one notice, and they take no place a `set` needs.
static CHANGED: Mutex<Cell<u32>> = Mutex::new(Cell::new(0));
/// The id of a message that only wakes [`next_set`] to look at [`CHANGED`] (no property has it).
const NUDGE: u8 = 0xFF;
/// A `set` is on its way through the app: it waits in [`INBOX`] for a control, or the app took it
/// from [`next_set`] and has not asked for the next one yet. The runtime's task and the app's touch
/// it, both on one executor, so a load and a store are enough on the M0+.
static SET_OPEN: AtomicBool = AtomicBool::new(false);
/// The Core button's events, past the runtime's pairing gestures.
static BUTTON: Channel<CriticalSectionRawMutex, button::Event, 4> = Channel::new();
/// Something for the runtime to look at (a report, an event, a pairing request).
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// A setting changed outside the runtime: the next report carries the settings
/// ([`setting_changed`]).
static PARAMS_DUE: AtomicBool = AtomicBool::new(false);
/// Raised by every clock sync, for [`clock_synced`].
static CLOCK_SYNCED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static PAIR_REQUEST: AtomicBool = AtomicBool::new(false);
/// The runtime started a sampling round, for [`round`].
static ROUND: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The app waits for the rounds ([`round`] was called): each one is held for it.
static ROUND_JOINED: AtomicBool = AtomicBool::new(false);
/// The current round's news reports wait for the app's [`Round`] to drop.
static ROUND_HELD: AtomicBool = AtomicBool::new(false);
/// The newest step of an OTA pairing, for [`pairing`].
static PAIRING: Signal<CriticalSectionRawMutex, Pairing> = Signal::new();
/// The gateway this node is paired with (0 = none), for [`paired`] and `node status`.
static GATEWAY: AtomicU32 = AtomicU32::new(0);
/// This node's radio address, for `node status`.
static ADDR: AtomicU32 = AtomicU32::new(0);

/// Report the current value of property `id` (a state, a control, or the temperature). Cheap
/// and non-blocking: the runtime sends it when its policy says so (any change is news).
pub fn report(id: u8, value: i32) {
    report_delta(id, value, 0);
}

/// Report the current value of a measured property that moves all the time (humidity, pressure):
/// it is news only once it is `delta` (in the property's wire units) away from the value last
/// sent, so its noise costs no airtime. The heartbeat sends it whatever it is, like every value.
pub fn report_delta(id: u8, value: i32, delta: u16) {
    critical_section::with(|cs| {
        let mut table = SLOT_TABLE.borrow_ref_mut(cs);
        match table.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                s.value = value;
                s.delta = delta;
            }
            None => {
                let _ = table.push(Slot {
                    id,
                    value,
                    delta,
                    sent: tower_taf::report::Reporter::new(),
                });
            }
        }
    });
    WAKE.signal(());
}

/// Stop reporting property `id` (its sensor is gone): it leaves the heartbeat's full report too,
/// until it is reported again. The value the host last saw stays there (MQTT retains it).
pub fn forget(id: u8) {
    critical_section::with(|cs| SLOT_TABLE.borrow_ref_mut(cs).retain(|s| s.id != id));
}

/// The app measures with the runtime: wait for the runtime's next sampling round (it samples the
/// temperature every `report-period`), measure, [`report`] and drop the returned [`Round`]. The
/// runtime keeps the round's news back until then, so the app's values and the temperature travel
/// in one uplink instead of two. From the first call on every round is held, so keep waiting for
/// the next one in the app's loop (a held round is released only by its `Round`; a heartbeat's
/// full report is never held). One waiter: the app.
pub async fn round() -> Round {
    ROUND_JOINED.store(true, Ordering::Relaxed);
    ROUND.wait().await;
    Round(())
}

/// A sampling round the app takes part in; see [`round`]. Dropping it lets the round's reports
/// go.
pub struct Round(());

impl Drop for Round {
    fn drop(&mut self) {
        ROUND_HELD.store(false, Ordering::Relaxed);
        WAKE.signal(());
    }
}

/// The runtime's sensor task starts a sampling round: before it reports the temperature, so the
/// hold is in place when the report wakes the runtime's loop.
fn begin_round() {
    if ROUND_JOINED.load(Ordering::Relaxed) {
        ROUND_HELD.store(true, Ordering::Relaxed);
    }
    ROUND.signal(());
}

/// Whether the news reports wait for the app to finish its part of the round.
fn round_held() -> bool {
    ROUND_HELD.load(Ordering::Relaxed)
}

/// Report event `id` with its detail `value`; it goes up as soon as the radio allows. Up to 4 wait
/// for the radio; more are dropped (rate-limit bursts in the app).
pub fn event(id: u8, value: i32) {
    if EVENTS.try_send((id, value)).is_err() {
        log::warn!(target: "node", "event {} dropped (queue full)", id);
    }
    WAKE.signal(());
}

/// The next `set` for one of the app's controls, `(id, value)` (validated against its type),
/// or the notice that a setting changed, whoever changed it (the host, the shell on the console or
/// over the radio): already stored, `value` is the new one, and [`param`] reads it.
/// Apply it and [`report`] the control's new value. The runtime confirms the set to the host
/// when the app comes back here for the next one, so wait on this in the app's loop: the
/// control's report goes up then even when the set changed nothing (the app reports only a
/// change, which would leave an unchanged value unconfirmed until the heartbeat).
pub async fn next_set() -> (u8, i32) {
    // Back for the next set, so the last one is applied: wake the runtime, which sends the
    // control's report (made due when the set arrived; a changed value already went up with the
    // app's own report, and is not sent twice).
    if SET_OPEN.load(Ordering::Relaxed) {
        SET_OPEN.store(false, Ordering::Relaxed);
        WAKE.signal(());
    }
    let set = loop {
        if let Some(set) = next_changed() {
            break set;
        }
        let set = INBOX.receive().await;
        if set.0 != NUDGE {
            break set;
        }
    };
    SET_OPEN.store(true, Ordering::Relaxed);
    set
}

/// The next changed setting the app has not heard of, off the list.
fn next_changed() -> Option<(u8, i32)> {
    let id = critical_section::with(|cs| {
        let changed = CHANGED.borrow(cs);
        let bits = changed.get();
        if bits == 0 {
            return None;
        }
        changed.set(bits & (bits - 1)); // the lowest one
        let key = SHARED.borrow_ref(cs).settings[bits.trailing_zeros() as usize].key;
        Some(props::setting_id(key))
    })?;
    Some((id, param(id)))
}

/// The next Core button gesture, for an app that acts on the button itself (the runtime has
/// reported it already, per its setting; the power-up gesture's own press never comes here).
pub async fn next_button() -> button::Event {
    BUTTON.receive().await
}

/// The current value of setting `id` (a `Param` or `LocalParam` of the app's kind or the common
/// table), as its type's wire value; its default when unset. 0 before [`run`] starts.
pub fn param(id: u8) -> i32 {
    let (kv, settings) = critical_section::with(|cs| {
        let s = SHARED.borrow_ref(cs);
        (s.kv, s.settings)
    });
    let Some(kv) = kv else { return 0 };
    let Some(i) = settings.iter().position(|s| props::setting_id(s.key) == id) else {
        return 0;
    };
    let held = critical_section::with(|cs| {
        let params = PARAMS.borrow_ref(cs);
        let value = params.values.get(i)?;
        (params.known & 1 << i != 0).then_some(*value)
    });
    held.unwrap_or_else(|| {
        use tower_hmi::menu::Values as _;
        let value = shell::SettingsValues::new(kv, settings).get(u16::from(settings[i].key));
        // (An app's own kind may have more settings than fit: those are read every time.)
        critical_section::with(|cs| {
            let mut params = PARAMS.borrow_ref_mut(cs);
            if let Some(place) = params.values.get_mut(i) {
                *place = value;
                params.known |= 1 << i;
            }
        });
        value
    })
}

/// The setting at `key` was written: [`param`] reads it from the store again.
fn forget_param(key: u8) {
    critical_section::with(|cs| {
        if let Some(i) = SHARED.borrow_ref(cs).settings.iter().position(|s| s.key == key) {
            PARAMS.borrow_ref_mut(cs).known &= !(1 << i);
        }
    });
}

/// Store setting `id` (validated by the shell's rules); whether it was stored.
pub(crate) fn set_param(id: u8, value: i32) -> bool {
    let (kv, settings) = critical_section::with(|cs| {
        let s = SHARED.borrow_ref(cs);
        (s.kv, s.settings)
    });
    let Some(kv) = kv else { return false };
    use tower_hmi::menu::Values as _;
    let mut values = shell::SettingsValues::new(kv, settings);
    let Some(key) = settings
        .iter()
        .map(|s| s.key)
        .find(|&key| props::setting_id(key) == id)
    else {
        return false;
    };
    values.set(u16::from(key), value);
    forget_param(key);
    values.get(u16::from(key)) == value
}

/// The board LED (the runtime shows its pairing cues on it; an app may flash it for its events,
/// when the `led` setting is on: see [`led_on`]).
pub fn led() -> Option<led::Led> {
    critical_section::with(|cs| SHARED.borrow_ref(cs).led)
}

/// Whether event feedback on the LED is on (the common `led` setting).
pub fn led_on() -> bool {
    param(props::common::LED) != 0
}

/// Local wall-clock time, once the host has synced it (an app of a kind with `time` asks for it
/// at boot and every 12 hours).
pub fn local_time() -> Option<Local> {
    let now = crate::clock::now_ms();
    critical_section::with(|cs| SHARED.borrow_ref(cs).clock.local(now))
}

/// The setting at `key` was stored (the shell's `system settings set` on the USB console or over the
/// radio, or a `set` from the host): tell the app ([`next_set`]), and report the settings now, so
/// the host sees the change before the next heartbeat. A no-op wake in an app without the taf
/// runtime (it has no settings here), and for a setting that is not a property (`addr`).
pub(crate) fn setting_changed(key: u8) {
    forget_param(key);
    critical_section::with(|cs| {
        if let Some(i) = SHARED.borrow_ref(cs).settings.iter().position(|s| s.key == key) {
            let changed = CHANGED.borrow(cs);
            changed.set(changed.get() | 1 << i);
        }
    });
    // An app that has something to take comes back for it, and sees the bit then.
    if INBOX.is_empty() {
        let _ = INBOX.try_send((NUDGE, 0));
    }
    PARAMS_DUE.store(true, Ordering::Relaxed);
    sensors::SETTINGS_CHANGED.signal(());
    WAKE.signal(());
}

/// Wait until the host syncs the wall clock (what [`local_time`] reads changed: an app that
/// schedules by it looks again). One waiter.
pub async fn clock_synced() {
    CLOCK_SYNCED.wait().await
}

/// Start OTA pairing (the gesture for an app that gave the Core button away).
pub fn request_pairing() {
    PAIR_REQUEST.store(true, Ordering::Relaxed);
    WAKE.signal(());
}

/// A step of an OTA pairing, for an app that shows it (a screen): see [`pairing`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pairing {
    /// Started: the node looks for a gateway's window.
    Started,
    /// Paired, the gateway confirmed.
    Paired,
    /// Not paired: no gateway window in range, or the gateway did not confirm. A pairing in force
    /// before stays.
    Failed,
}

/// The next step of an OTA pairing, whoever started it (the button, [`request_pairing`],
/// `node pair`, the host over the cable). Only the newest step is kept, and every pairing ends
/// with [`Pairing::Paired`] or [`Pairing::Failed`]. One waiter.
pub async fn pairing() -> Pairing {
    PAIRING.wait().await
}

/// Whether the node is paired with a gateway.
pub fn paired() -> bool {
    GATEWAY.load(Ordering::Relaxed) != 0
}

/// The gateway this node is paired with.
pub fn gateway() -> Option<u32> {
    match GATEWAY.load(Ordering::Relaxed) {
        0 => None,
        gw => Some(gw),
    }
}

/// This node's radio address (0 until [`run`] has started).
pub fn addr() -> u32 {
    ADDR.load(Ordering::Relaxed)
}

/// The factory reset: wipe the store (pairing, settings, the app's state) and reboot. The
/// power-up gesture's, for an app that gave the Core button away (a menu item, confirmed first).
pub async fn factory_reset() -> ! {
    let kv = critical_section::with(|cs| SHARED.borrow_ref(cs).kv);
    if let Some(kv) = kv
        && kv.wipe().is_err()
    {
        log::error!(target: "storage", "wipe failed (the store is whole or empty)");
    }
    // The store is frozen now: reboot, as the shell's `system eeprom wipe` does.
    crate::console::flush().await;
    cortex_m::peripheral::SCB::sys_reset()
}

// ---- the common shell commands ------------------------------------------------------------

/// `node status`: the node's address, kind and class, its gateway, its wall-clock time.
///
/// The console answers from the first moment of a boot, before the app has started the node: the
/// address and the pairing then come from the store, and `starting` stands for the kind (`tower
/// exec --reset "node status"` read "not paired" on a paired node otherwise).
fn cmd_status(ctx: &mut shell::Ctx<'_>, _args: &[&str]) -> shell::Outcome {
    let kind = critical_section::with(|cs| SHARED.borrow_ref(cs).kind);
    let kv = ctx.kv.raw();
    let (addr, gateway) = match kind {
        Some(_) => (addr(), gateway()),
        None => (shell::radio_addr(kv), node::stored_gateway(kv)),
    };
    let _ = write!(ctx, "addr 0x{addr:08x}");
    if let Some(k) = kind {
        let class = match k.class {
            props::Class::Sleeping => "sleeping",
            props::Class::Listening => "listening",
        };
        let _ = write!(ctx, ", kind {} ({class})", k.name);
    } else {
        let _ = write!(ctx, ", starting");
    }
    match gateway {
        None => {
            let _ = write!(ctx, ", not paired");
        }
        Some(gw) => {
            let _ = write!(ctx, ", gateway 0x{gw:08x}");
            let unanswered = node::unanswered();
            if unanswered > 0 {
                let _ = write!(ctx, " (no answer to the last {unanswered})");
            }
        }
    }
    match local_time() {
        Some(t) => {
            let day = tower_taf::program::DAY_NAMES[t.weekday as usize];
            let _ = write!(
                ctx,
                ", time {day} {:02}:{:02}:{:02}",
                t.hour(),
                t.minute_of_hour(),
                t.second
            );
        }
        None => {
            let _ = write!(ctx, ", time not synced");
        }
    }
    shell::Outcome::ok()
}

/// `node pair`: start OTA pairing, as the 5 s button hold does (console only: over the radio it
/// would let any MQTT publisher move a node to another gateway's window).
fn cmd_pair(ctx: &mut shell::Ctx<'_>, _args: &[&str]) -> shell::Outcome {
    request_pairing();
    let _ = write!(ctx, "pairing requested");
    shell::Outcome::ok()
}

/// The longest press `button simulate` injects: past the power-up gesture's 25 s, so every
/// outcome (pairing, factory reset, a stuck button) can be tested from the console.
const SIM_MAX_MS: u32 = 30_000;

/// Set when the runtime started without the Core button (`taf_base!(b, no_button)` and the app
/// kept it: the thermostat with the LCD Module, whose driver owns the line). The command list is
/// fixed at build time but the module is found at boot, so `button simulate` stays mounted and
/// checks this instead: nothing would read its press. Cleared until then, so a press sent before
/// the runtime starts still lands on its button once the scan task runs.
static NO_BUTTON: AtomicBool = AtomicBool::new(false);

/// `button simulate <ms>`: a synthetic press of `<ms>` through the real recognition (debounce,
/// click, hold): the console "finger" for tests and the HIL bench. Like a finger's, a 5 s press may
/// pair, and on a paired node within 3 s of the boot flash it is the power-up gesture's. Console only: over the radio it would inject
/// events integrations act on, or pair or factory-reset nodes fleet-wide after a reboot.
fn cmd_simulate(ctx: &mut shell::Ctx<'_>, args: &[&str]) -> shell::Outcome {
    if NO_BUTTON.load(Ordering::Relaxed) {
        let _ = write!(
            ctx,
            "no Core button here: a module owns it (the LCD Module: lcd press core <ms>)"
        );
        return shell::Outcome::code(shell::R_NOT_FOUND);
    }
    match args.first().and_then(|s| s.parse::<u32>().ok()) {
        Some(ms) if (1..=SIM_MAX_MS).contains(&ms) => {
            button::simulate(ms);
            let _ = write!(ctx, "simulating a {ms} ms press");
            shell::Outcome::ok()
        }
        _ => {
            let _ = write!(ctx, "usage: button simulate <ms> (1..={SIM_MAX_MS})");
            shell::Outcome::code(shell::R_BAD_ARG)
        }
    }
}

/// The `node` commands every taf app mounts: `node status`, `node pair`.
pub const NODE_COMMANDS: shell::Entry = shell::Entry::menu(
    "node",
    &[
        shell::Entry::cmd("status", shell::Args::None, cmd_status),
        shell::Entry::cmd_console_only("pair", shell::Args::None, cmd_pair),
    ],
);

/// `button simulate <ms>`, for every taf app (refused where the runtime has no Core button).
pub const BUTTON_COMMANDS: shell::Entry = shell::Entry::menu(
    "button",
    &[shell::Entry::cmd_console_only(
        "simulate",
        shell::Args::None,
        cmd_simulate,
    )],
);

// ---- runtime-side access to the shared state ----------------------------------------------

fn init_shared(kind: &'static Kind, settings: &'static [Setting], kv: Nv, led: led::Led, addr: u32) {
    critical_section::with(|cs| {
        let mut s = SHARED.borrow_ref_mut(cs);
        s.kind = Some(kind);
        s.settings = settings;
        s.kv = Some(kv);
        s.led = Some(led);
    });
    ADDR.store(addr, Ordering::Relaxed);
}

fn sync_clock(unix: u32, utc_offset_min: i16) {
    let now = crate::clock::now_ms();
    critical_section::with(|cs| SHARED.borrow_ref_mut(cs).clock.sync(unix, utc_offset_min, now));
    CLOCK_SYNCED.signal(());
}

/// Whether the node should ask the host for the time (its kind needs it, and the last sync is
/// missing or 12 hours old).
fn wants_time(kind: &Kind) -> bool {
    const MAX_AGE_MS: u64 = 12 * 3600 * 1000;
    let now = crate::clock::now_ms();
    kind.time && critical_section::with(|cs| SHARED.borrow_ref(cs).clock.wants_sync(now, MAX_AGE_MS))
}

/// Collect into `out` (up to its capacity) the reported values due now, from slot `from` on: all of
/// them when `all` (a heartbeat, a `Describe`), else those the policy says are news. Returns the
/// slot after the last one looked at (`None` when the table is done).
fn due_reports(
    all: bool,
    now_s: u64,
    from: usize,
    out: &mut heapless::Vec<(u8, i32), MAX_REPORT>,
) -> Option<usize> {
    let delta = param(props::common::REPORT_DELTA);
    let heartbeat = param(props::common::HEARTBEAT).max(60) as u64;
    let set_open = SET_OPEN.load(Ordering::Relaxed);
    critical_section::with(|cs| {
        let table = SLOT_TABLE.borrow_ref(cs);
        for (i, s) in table.iter().enumerate().skip(from) {
            // The confirmation of a `set` ([`force_report`]) waits until the app has applied it: the
            // loop may come here before the app did, for another reason, and would confirm the set
            // with the value from before it. [`next_set`] wakes the loop for it.
            if !all && set_open && s.sent.last().is_none() {
                continue;
            }
            // The temperature moves continuously: only a change past `report-delta` is news. A
            // value the app measures carries its own delta; a discrete one has none (any change
            // is news).
            let d = if s.id == props::common::TEMPERATURE_SYSTEM {
                delta
            } else {
                i32::from(s.delta)
            };
            if (all || s.sent.due(s.value, now_s, d, heartbeat)) && out.push((s.id, s.value)).is_err() {
                return Some(i);
            }
        }
        None
    })
}

/// Record that `items` went up at `now_s`.
fn mark_sent(items: &[(u8, i32)], now_s: u64) {
    critical_section::with(|cs| {
        let mut table = SLOT_TABLE.borrow_ref_mut(cs);
        for (id, value) in items {
            if let Some(s) = table.iter_mut().find(|s| s.id == *id) {
                s.sent.sent(*value, now_s);
            }
        }
    });
}

/// Make property `id` due at the next send whatever its value (a `set` is confirmed by a report
/// even when it changed nothing).
fn force_report(id: u8) {
    critical_section::with(|cs| {
        if let Some(s) = SLOT_TABLE.borrow_ref_mut(cs).iter_mut().find(|s| s.id == id) {
            s.sent.reset();
        }
    });
}

/// Forget what was sent (a new pairing: the new gateway has seen nothing).
fn forget_sent() {
    critical_section::with(|cs| {
        for s in SLOT_TABLE.borrow_ref_mut(cs).iter_mut() {
            s.sent.reset();
        }
    });
}

// ---- the Core button --------------------------------------------------------------------------

/// The LED's answers to reported gestures (fixed shapes: the LED is an indicator, not a setting).
/// A click is a double blink, so it reads apart from the press before it on the one LED.
const LED_PULSE_MS: u32 = 250;
const LED_CLICK_MS: u32 = 100;
const LED_HOLD_MS: u32 = 1000;

/// A Core button gesture in everyday use (not the power-up gesture): logged, answered on the LED
/// and reported as a `button` event when its setting (`press`, `release`, `click`, `hold`) is on;
/// a gesture whose setting is off is ignored entirely. `counts` are the per-gesture counts since
/// boot, for the log.
fn button_event(ev: button::Event, counts: &mut [u32; 4]) {
    use props::common;
    let (index, setting) = match ev {
        button::Event::Press => (0, common::PRESS),
        button::Event::Release => (1, common::RELEASE),
        button::Event::Click => (2, common::CLICK),
        button::Event::Hold => (3, common::HOLD),
    };
    counts[index] = counts[index].wrapping_add(1);
    if param(setting) == 0 {
        return;
    }
    let note = if paired() { "" } else { " (not paired)" };
    log::info!(target: "button", "{} #{}{}", props::BUTTON_EVENTS[index], counts[index], note);
    if led_on()
        && let Some(led) = led()
    {
        match ev {
            button::Event::Click => led.pulse(LED_CLICK_MS, LED_CLICK_MS, 2),
            button::Event::Hold => led.flash(LED_HOLD_MS),
            _ => led.flash(LED_PULSE_MS),
        }
    }
    event(common::BUTTON, index as i32);
}

// ---- common sensors ---------------------------------------------------------------------------

/// The latest temperature in centi °C ([`i32::MIN`]: none yet, or not any more).
static TEMPERATURE: AtomicI32 = AtomicI32::new(i32::MIN);
/// Raised with every temperature sample, for [`temperature_sampled`].
static TEMPERATURE_SAMPLED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The Core Module's temperature in centi °C, as last read by the runtime (every
/// `report-period`); `None` before the first good read, and once the thermometer has stopped
/// answering (three reads in a row).
pub fn temperature() -> Option<i32> {
    match TEMPERATURE.load(Ordering::Relaxed) {
        i32::MIN => None,
        t => Some(t),
    }
}

/// Wait for the runtime's next temperature sample (centi °C), or for `None`: the thermometer has
/// stopped answering, and what the app does by the temperature must not go on by the last one. One
/// waiter: the app's.
pub async fn temperature_sampled() -> Option<i32> {
    TEMPERATURE_SAMPLED.wait().await;
    temperature()
}

/// A temperature sample from the sensor task: kept, reported (`temperature/system`), handed to
/// a waiting app.
fn sampled(centi: i32) {
    TEMPERATURE.store(centi, Ordering::Relaxed);
    report(props::common::TEMPERATURE_SYSTEM, centi);
    TEMPERATURE_SAMPLED.signal(());
}

/// The thermometer stopped answering: no temperature until it is read again, neither reported (the
/// heartbeat would repeat the last one as if it were measured) nor for the app.
fn temperature_lost() {
    TEMPERATURE.store(i32::MIN, Ordering::Relaxed);
    forget(props::common::TEMPERATURE_SYSTEM);
    TEMPERATURE_SAMPLED.signal(());
}
