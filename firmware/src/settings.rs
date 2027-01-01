//! Persisted, named settings: what `system settings print|get|set` shows and changes, a menu on the
//! LCD edits, a host sets over the radio, and the firmware reads with [`get`].
//!
//! A setting is an entry of a table: its key in the store, its name, its type and its default. An app
//! hands its table to [`app!`](crate::app); the SDK's own ([`ADDR`]) comes before it. Every value is an
//! `i32` whose meaning is the type's ([`props::Type`]: on or off, a number with a unit, one of a list
//! of names, a colour), the same as on the radio, so there is one text form and one range check for the
//! shell, the menu and the host.
//!
//! ```ignore
//! const INTERVAL: u8 = 0x10;
//! const MODE: u8 = 0x11;
//! const MODES: &[&str] = &["p2p", "star", "mesh"];
//! static SETTINGS: &[Setting] = &[
//!     Setting::new(INTERVAL, "interval", Type::number(1, 3600, 0, "s"), 30),
//!     Setting::new(MODE, "mode", Type::Enum(MODES), props::index(MODES, "star")).read_at_start(),
//! ];
//! app!(run, commands: &[], settings: SETTINGS);
//! // in the app:
//! let interval = Duration::from_secs(settings::get(INTERVAL) as u64);
//! ```
//!
//! [`get`] is cheap after its first call for a key: the values are kept in RAM, as a read of the store
//! goes through its whole log and checks every record, some milliseconds of the CPU at work.

use core::cell::RefCell;
use core::fmt;

use critical_section::Mutex;
use tower_protocol::props;

use crate::storage::{NS_SETTINGS, Nv, Scoped};

/// What a setting's value is.
#[derive(Clone, Copy)]
pub enum Type {
    Value(props::Type),
    /// A radio address, its bits in the `i32`; 0 (`auto`) stands for the chip's own
    /// ([`unique_id32`](crate::board::unique_id32)). Text: `0x1a2b3c4d` or `auto`.
    Address,
}

/// A persisted, named setting.
#[derive(Clone, Copy)]
pub struct Setting {
    /// The key within the settings' namespace of the store ([`NS_SETTINGS`]). `0x00..=0x0F` are the
    /// SDK's own. The store outlives a reflash, so the product apps keep clear of each other: theirs
    /// are in docs/firmware/taf.md, "EEPROM keys".
    pub key: u8,
    pub name: &'static str,
    pub ty: Type,
    /// The value until one is stored.
    pub default: i32,
    /// The firmware reads it only when it starts: a change takes effect with the next start, and the
    /// shell says so.
    pub at_start: bool,
    /// Only the cable changes it: over the radio, a mistake would cut the link that the change came on.
    pub local: bool,
}

/// The first key an app's own setting may have.
pub const APP_KEYS: u8 = 0x10;

impl Setting {
    pub const fn new(key: u8, name: &'static str, ty: props::Type, default: i32) -> Self {
        assert!(key >= APP_KEYS, "the keys below 0x10 are the SDK's own");
        Self {
            key,
            name,
            ty: Type::Value(ty),
            default,
            at_start: false,
            local: false,
        }
    }

    /// See [`at_start`](Self::at_start).
    pub const fn read_at_start(mut self) -> Self {
        self.at_start = true;
        self
    }

    /// See [`local`](field@Self::local).
    pub const fn local(mut self) -> Self {
        self.local = true;
        self
    }

    fn accepts(&self, value: i32) -> bool {
        match self.ty {
            Type::Value(ty) => ty.accepts(value),
            // Not one of the addresses that mean something else on the air.
            Type::Address => value == 0 || !crate::radio::net::is_reserved_addr(value as u32),
        }
    }

    /// The value `text` stands for, if the setting may have it.
    pub fn parse(&self, text: &str) -> Option<i32> {
        match self.ty {
            Type::Value(ty) => ty.parse(text),
            Type::Address => tower_shell::parse_addr(text)
                .map(|addr| addr as i32)
                .filter(|&value| self.accepts(value)),
        }
    }

    /// `value` in its text form: of an address the one it stands for.
    pub fn show(&self, value: i32) -> impl fmt::Display {
        Show(self.ty, value)
    }

    /// What values it takes, in words.
    pub fn range(&self) -> impl fmt::Display {
        Range(self.ty)
    }
}

/// The key of [`ADDR`].
pub const ADDR_KEY: u8 = 0x01;

/// The board's radio address ([`radio_addr`]).
pub static ADDR: Setting = Setting {
    key: ADDR_KEY,
    name: "addr",
    ty: Type::Address,
    default: 0,
    at_start: true,
    local: true,
};

/// The SDK's own settings; an app's come after them.
static BASE: &[Setting] = &[ADDR];

/// How many settings are kept in RAM, the first of the table. What is past them is read from the store
/// every time.
const KEPT: usize = 24;

struct Settings {
    kv: Option<Nv>,
    app: &'static [Setting],
    on_change: Option<fn(u8)>,
    values: [i32; KEPT],
    /// The entries of `values` that hold the value in force: a bit each.
    known: u32,
}

static SETTINGS: Mutex<RefCell<Settings>> = Mutex::new(RefCell::new(Settings {
    kv: None,
    app: &[],
    on_change: None,
    values: [0; KEPT],
    known: 0,
}));

/// Why a setting was not changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// There is no such setting.
    Unknown,
    /// It does not take this value.
    BadValue,
    /// The store did not take it.
    Storage,
}

/// Take the app's table. [`app!`](crate::app) does it before the app runs.
pub(crate) fn init(kv: Nv, app: &'static [Setting]) {
    critical_section::with(|cs| {
        let mut s = SETTINGS.borrow_ref_mut(cs);
        s.kv = Some(kv);
        s.app = app;
        s.known = 0;
    });
}

/// Call `hook` with a setting's key each time it was set, whoever did it. One hook.
pub fn on_change(hook: fn(u8)) {
    critical_section::with(|cs| SETTINGS.borrow_ref_mut(cs).on_change = Some(hook));
}

/// Every setting of this firmware: the SDK's, then the app's.
pub fn all() -> impl Iterator<Item = &'static Setting> {
    let app = critical_section::with(|cs| SETTINGS.borrow_ref(cs).app);
    BASE.iter().chain(app)
}

/// The setting of that name.
pub fn find(name: &str) -> Option<&'static Setting> {
    all().find(|s| s.name == name)
}

/// What the store holds for `setting`, if it is a value the setting may have (the store outlives a
/// reflash, and another firmware's setting of this key may have had other ones).
fn stored(kv: Scoped, setting: &Setting) -> Option<i32> {
    let mut b = [0u8; 4];
    match kv.get_bytes(setting.key, &mut b) {
        Ok(Some(4)) => Some(i32::from_le_bytes(b)).filter(|&v| setting.accepts(v)),
        _ => None,
    }
}

/// The value of the setting at `key`: the stored one, else its default. 0 for a key that no setting
/// has.
pub fn get(key: u8) -> i32 {
    let (kv, held) = critical_section::with(|cs| {
        let s = SETTINGS.borrow_ref(cs);
        let held = position(&s, key).filter(|&i| i < KEPT && s.known & 1 << i != 0);
        (s.kv, held.map(|i| s.values[i]))
    });
    if let Some(value) = held {
        return value;
    }
    let Some(setting) = all().find(|s| s.key == key) else {
        return 0;
    };
    let Some(kv) = kv else { return setting.default };
    let value = stored(kv.scope(NS_SETTINGS), setting).unwrap_or(setting.default);
    keep(key, value);
    value
}

/// [`get`] of an on or off setting.
pub fn is_on(key: u8) -> bool {
    get(key) != 0
}

/// Store `value` for the setting at `key`, and tell the firmware ([`on_change`]).
pub fn set(key: u8, value: i32) -> Result<(), Error> {
    let setting = all().find(|s| s.key == key).ok_or(Error::Unknown)?;
    if !setting.accepts(value) {
        return Err(Error::BadValue);
    }
    let (kv, hook) = critical_section::with(|cs| {
        let s = SETTINGS.borrow_ref(cs);
        (s.kv, s.on_change)
    });
    let kv = kv.ok_or(Error::Storage)?.scope(NS_SETTINGS);
    // (Every write is a record more in the store's log, also one of the same value.)
    if stored(kv, setting) != Some(value) {
        kv.set_bytes(key, &value.to_le_bytes())
            .map_err(|_| Error::Storage)?;
    }
    keep(key, value);
    if let Some(hook) = hook {
        hook(key);
    }
    Ok(())
}

/// Where the setting at `key` is in the table.
fn position(s: &Settings, key: u8) -> Option<usize> {
    BASE.iter().chain(s.app).position(|s| s.key == key)
}

fn keep(key: u8, value: i32) {
    critical_section::with(|cs| {
        let mut s = SETTINGS.borrow_ref_mut(cs);
        if let Some(i) = position(&s, key).filter(|&i| i < KEPT) {
            s.values[i] = value;
            s.known |= 1 << i;
        }
    });
}

/// The board's radio address, which a radio app sends under: the `addr` setting's, or the one that
/// comes from the chip's factory ID ([`unique_id32`](crate::board::unique_id32)).
pub fn radio_addr() -> u32 {
    effective(get(ADDR_KEY))
}

fn effective(addr: i32) -> u32 {
    match addr as u32 {
        0 => crate::board::unique_id32(),
        pinned => pinned,
    }
}

struct Show(Type, i32);

impl fmt::Display for Show {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Type::Value(ty) => ty.display(self.1).fmt(f),
            Type::Address => write!(f, "0x{:08x}", effective(self.1)),
        }
    }
}

struct Range(Type);

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Type::Value(ty) => match ty {
                props::Type::Bool => f.write_str("on, off"),
                props::Type::Number { min, max, unit, .. } => {
                    write!(f, "{} to {}", ty.display(min), ty.display(max))?;
                    if unit.is_empty() {
                        Ok(())
                    } else {
                        write!(f, " {unit}")
                    }
                }
                props::Type::Enum(names) => {
                    for (i, name) in names.iter().enumerate() {
                        write!(f, "{}{name}", if i == 0 { "" } else { ", " })?;
                    }
                    Ok(())
                }
                props::Type::Color => f.write_str("#rrggbb"),
            },
            Type::Address => f.write_str("0x1a2b3c4d, auto, random"),
        }
    }
}

/// The settings as what an on-device menu edits ([`tower_hmi::menu`]): an item whose id is a setting's
/// key shows and changes that setting, which the console then shows, too. An on or off setting is a
/// toggle, a number a number, a name a choice (list the same names in the item).
///
/// ```ignore
/// static MENU: Menu = Menu::new("Settings", &[Item::number("Period", 0x10, 5, 600, 5).unit(" s")]);
/// // ... the menu's values: `settings::Menu`
/// ```
#[derive(Clone, Copy)]
pub struct Menu;

impl tower_hmi::menu::Values for Menu {
    fn get(&self, id: u16) -> i32 {
        u8::try_from(id).map_or(0, get)
    }

    fn set(&mut self, id: u16, value: i32) {
        // A value that is not stored is not shown either.
        let _ = u8::try_from(id).map(|key| set(key, value));
    }
}
