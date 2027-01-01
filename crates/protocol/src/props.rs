//! The TOWER application property schema (taf, the TOWER Application Framework).
//!
//! A standard TOWER app does not invent radio messages: it declares **properties**, and the
//! framework carries their values in three generic messages
//! ([`NodeMsg::Report`](crate::radio::NodeMsg::Report), [`NodeMsg::Event`](crate::radio::NodeMsg::Event),
//! [`NodeCmd::Set`](crate::radio::NodeCmd::Set)). Every value on the wire is an `i32`; the
//! property's [`Type`] says what it means (a flag, a fixed-point quantity with a unit, an index
//! into names). The tables below are the contract between a node and the host: the firmware's
//! runtime derives its shell settings from them, the bridge derives its MQTT topics and validates
//! commands against them, so neither end needs code per property.
//!
//! Each app is a [`Kind`], with its own properties (ids [`APP_BASE`] and up) on top of the
//! [`COMMON`] ones every app has (ids below [`APP_BASE`]). The standard apps are here; an app of
//! one's own declares its `Kind` in its firmware. A host reads a node by the node's own table,
//! which the node names with a fingerprint and sends to a host that does not have it
//! ([`table`](crate::table)): so a node and a host built from different tables understand each
//! other, and no table is part of [`RADIO_TAG`](crate::radio::RADIO_TAG).

use core::fmt;

use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

/// The first id of an app's own properties; [`COMMON`] uses the ids below.
pub const APP_BASE: u8 = 16;

/// The shell settings key of a [`Access::Param`] / [`Access::LocalParam`] property (the shell
/// reserves `0x00..=0x0F`; `0x10..=0x1F` stay free for non-taf apps): `0x20 + id` for a common one,
/// and for an app's own one of the 16 keys of its kind, from `0x20 + 16 * kind.id` on. Derived, so
/// two properties can never alias one stored setting. That holds between kinds, too: the store
/// outlives a reflash, and a board flashed with another app must not take the old one's
/// `sensitivity` for its `relay-boot`.
pub const fn setting_key(kind: &Kind, id: u8) -> u8 {
    if id < APP_BASE {
        return 0x20 + id;
    }
    assert!(
        kind.id >= 1 && kind.id <= 13 && id < 2 * APP_BASE,
        "a kind with settings of its own has an id of 1 to 13, and they have ids of 16 to 31"
    );
    0x20 + 16 * kind.id + (id - APP_BASE)
}

/// The property id of a setting of [`setting_key`]'s, whichever kind it belongs to. Of another key (the
/// shell's own) an id that no property has.
pub const fn setting_id(key: u8) -> u8 {
    if key < 0x30 {
        key.wrapping_sub(0x20)
    } else {
        APP_BASE + key % 16
    }
}

/// What a property's `i32` value means. Variant and field order are a table's bytes
/// ([`table`](crate::table)), here and in [`Access`], [`Prop`] and [`Class`].
#[derive(Serialize, Schema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    /// `0` or `1`.
    Bool,
    /// A quantity: the wire value is the quantity times 10^`decimals`, within `min..=max` (both
    /// in wire units), in `unit` (empty when dimensionless).
    Number {
        min: i32,
        max: i32,
        decimals: u8,
        unit: &'static str,
    },
    /// An index into `names`.
    Enum(&'static [&'static str]),
}

/// Who writes a property and where it lives.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Measured or derived by the node; reported, retained on MQTT.
    State,
    /// A state the host may also set (a relay, a setpoint). Reported like a state; the app
    /// decides whether it survives a reboot.
    Control,
    /// Something that happened; the value is its detail. Not retained.
    Event,
    /// A setting kept in the node's EEPROM; settable over the radio and the console.
    Param,
    /// A setting kept in the node's EEPROM; settable over the USB console only (changing it over
    /// the radio could cut the link, like the band).
    LocalParam,
}

impl Access {
    /// Whether a host may set the property over the radio (`nodes/{addr}/set/{prop}`): a control
    /// or a setting can; a console-only setting, a measurement and an event cannot. The one rule,
    /// for the bridge that takes a set and for the host that offers one.
    pub fn settable_over_radio(self) -> bool {
        matches!(self, Access::Control | Access::Param)
    }
}

/// One property.
#[derive(Serialize, Schema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prop {
    pub id: u8,
    /// The MQTT topic under `state/`, `set/` or `event/`, and the shell setting name: lowercase
    /// letters and digits, `-` between words. A [`Access::State`] may be one of a group, named
    /// `group/member` (`temperature/system`): the readings of one quantity from several sensors,
    /// two topic levels, so one MQTT filter (`state/temperature/+`) takes them all. Nothing
    /// that can be set and no event is grouped (a `set` topic and a shell setting are one
    /// word), and no property has a group's name alone (a topic is a value or a parent, never
    /// both).
    pub name: &'static str,
    pub ty: Type,
    pub access: Access,
    /// A setting's value until one is stored, as the shell parses it (`""` for non-settings).
    pub default: &'static str,
}

/// How a node uses the radio.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Sleeps between uplinks: a downlink waits on the gateway for the node's next uplink.
    Sleeping,
    /// Keeps its receiver on (mains powered): a downlink is sent at once.
    Listening,
}

/// What a TOWER app is: its firmware is built from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    /// Which 16 keys of the board's store are for the app's own settings ([`setting_key`]): 1 to 13,
    /// different for every app that a board may be flashed with one after the other. It never leaves
    /// the node.
    pub id: u8,
    /// The name of the kind on the host (the standard apps' firmware is `radio_<name>`).
    pub name: &'static str,
    pub class: Class,
    /// The app needs wall-clock time (the bridge syncs it over the radio).
    pub time: bool,
    /// The app's own properties, ids from [`APP_BASE`].
    pub props: &'static [Prop],
}

impl Kind {
    /// The property `id`: a [`COMMON`] one or the app's own.
    pub fn prop(&self, id: u8) -> Option<&'static Prop> {
        COMMON.iter().chain(self.props).find(|p| p.id == id)
    }

    /// The property called `name`.
    pub fn prop_named(&self, name: &str) -> Option<&'static Prop> {
        COMMON.iter().chain(self.props).find(|p| p.name == name)
    }

    /// Every property of the kind, [`COMMON`] first.
    pub fn all(&self) -> impl Iterator<Item = &'static Prop> {
        COMMON.iter().chain(self.props)
    }
}

const fn bool_prop(id: u8, name: &'static str, access: Access, default: &'static str) -> Prop {
    Prop {
        id,
        name,
        ty: Type::Bool,
        access,
        default,
    }
}

const fn number(min: i32, max: i32, decimals: u8, unit: &'static str) -> Type {
    Type::Number {
        min,
        max,
        decimals,
        unit,
    }
}

/// One of a node's thermometers, a member of the group `temperature/`: hundredths of a degree,
/// the TMP112's range.
const fn thermometer(id: u8, name: &'static str) -> Prop {
    Prop {
        id,
        name,
        ty: number(-4000, 12500, 2, "°C"),
        access: Access::State,
        default: "",
    }
}

/// Common property ids.
pub mod common {
    pub const TEMPERATURE_SYSTEM: u8 = 0;
    pub const HEARTBEAT: u8 = 1;
    pub const REPORT_PERIOD: u8 = 2;
    pub const REPORT_DELTA: u8 = 3;
    pub const LED: u8 = 4;
    pub const BAND: u8 = 5;
    pub const HOLD_TIME: u8 = 6;
    pub const TILT: u8 = 7;
    pub const ACCEL: u8 = 8;
    pub const BUTTON: u8 = 9;
    pub const PRESS: u8 = 10;
    pub const RELEASE: u8 = 11;
    pub const CLICK: u8 = 12;
    pub const HOLD: u8 = 13;
    pub const CLICK_TIMEOUT: u8 = 14;
}

/// The radio bands, by [`common::BAND`] index.
pub const BANDS: &[&str] = &["eu868", "us915"];
/// [`common::ACCEL`] (tilt sensitivity) values; `off` powers the accelerometer down.
pub const SENSITIVITY: &[&str] = &["off", "low", "medium", "high"];
/// [`common::BUTTON`] event values: the Core button's gestures, in this order.
pub const BUTTON_EVENTS: &[&str] = &["press", "release", "click", "hold"];

/// The properties every standard app has.
pub const COMMON: &[Prop] = &[
    // The Core Module's own thermometer (its TMP112). Named for where it sits, as every
    // thermometer of a node is: a node has no plain `temperature`, since which sensor that
    // meant would change with the modules fitted.
    thermometer(common::TEMPERATURE_SYSTEM, "temperature/system"),
    Prop {
        id: common::HEARTBEAT,
        name: "heartbeat",
        ty: number(60, 86400, 0, "s"),
        access: Access::Param,
        default: "900",
    },
    Prop {
        id: common::REPORT_PERIOD,
        name: "report-period",
        ty: number(5, 86400, 0, "s"),
        access: Access::Param,
        default: "60",
    },
    Prop {
        id: common::REPORT_DELTA,
        name: "report-delta",
        ty: number(0, 1000, 2, "°C"),
        access: Access::Param,
        default: "0.50",
    },
    bool_prop(common::LED, "led", Access::Param, "on"),
    Prop {
        id: common::BAND,
        name: "band",
        ty: Type::Enum(BANDS),
        access: Access::LocalParam,
        default: "eu868",
    },
    Prop {
        id: common::HOLD_TIME,
        name: "hold-time",
        ty: number(100, 10000, 0, "ms"),
        access: Access::Param,
        default: "1000",
    },
    // The accelerometer: the face up (1..=6, 0 while moving) after the board moved.
    Prop {
        id: common::TILT,
        name: "tilt",
        ty: number(0, 6, 0, ""),
        access: Access::Event,
        default: "",
    },
    Prop {
        id: common::ACCEL,
        name: "accel",
        ty: Type::Enum(SENSITIVITY),
        access: Access::Param,
        default: "medium",
    },
    // The Core button: each gesture is reported when its setting is on (press and release off,
    // click and hold on: the gesture scheme).
    Prop {
        id: common::BUTTON,
        name: "button",
        ty: Type::Enum(BUTTON_EVENTS),
        access: Access::Event,
        default: "",
    },
    bool_prop(common::PRESS, "press", Access::Param, "off"),
    bool_prop(common::RELEASE, "release", Access::Param, "off"),
    bool_prop(common::CLICK, "click", Access::Param, "on"),
    bool_prop(common::HOLD, "hold", Access::Param, "on"),
    Prop {
        id: common::CLICK_TIMEOUT,
        name: "click-timeout",
        ty: number(50, 5000, 0, "ms"),
        access: Access::Param,
        default: "500",
    },
];

/// `radio_button`: a battery push button: the common properties only (the Core button's gestures,
/// the temperature, tilt).
pub mod button {
    use super::*;

    pub const KIND: Kind = Kind {
        id: 1,
        name: "button",
        class: Class::Sleeping,
        time: false,
        props: &[],
    };
}

/// `radio_climate`: a climate sensor: the Climate Module's temperature, humidity, illuminance
/// and pressure and the CO2 Module's concentration, and every other thermometer the sensors
/// have; each reported only while its sensor is fitted.
pub mod climate {
    use super::*;

    pub const HUMIDITY: u8 = APP_BASE;
    pub const ILLUMINANCE: u8 = APP_BASE + 1;
    pub const PRESSURE: u8 = APP_BASE + 2;
    pub const CO2: u8 = APP_BASE + 3;
    pub const HUMIDITY_DELTA: u8 = APP_BASE + 4;
    pub const ILLUMINANCE_DELTA: u8 = APP_BASE + 5;
    pub const PRESSURE_DELTA: u8 = APP_BASE + 6;
    pub const CO2_DELTA: u8 = APP_BASE + 7;
    pub const CO2_PERIOD: u8 = APP_BASE + 8;
    pub const TEMPERATURE_CLIMATE: u8 = APP_BASE + 9;
    pub const TEMPERATURE_HYGROMETER: u8 = APP_BASE + 10;
    pub const TEMPERATURE_BAROMETER: u8 = APP_BASE + 11;
    pub const TEMPERATURE_CO2: u8 = APP_BASE + 12;

    pub const KIND: Kind = Kind {
        id: 2,
        name: "climate",
        class: Class::Sleeping,
        time: false,
        props: &[
            // Relative humidity.
            Prop {
                id: HUMIDITY,
                name: "humidity",
                ty: number(0, 1000, 1, "%"),
                access: Access::State,
                default: "",
            },
            // The OPT3001's range: 0.01 to 83865.6 lux.
            Prop {
                id: ILLUMINANCE,
                name: "illuminance",
                ty: number(0, 838_656, 1, "lx"),
                access: Access::State,
                default: "",
            },
            // The MPL3115A2's range: 200 to 1100 hPa (not reduced to sea level).
            Prop {
                id: PRESSURE,
                name: "pressure",
                ty: number(2000, 11000, 1, "hPa"),
                access: Access::State,
                default: "",
            },
            // The LP8's range.
            Prop {
                id: CO2,
                name: "co2",
                ty: number(0, 10000, 0, "ppm"),
                access: Access::State,
                default: "",
            },
            // The change that is news, per value (the temperature's is `report-delta`). The
            // illuminance spans five decades, so its delta is a share of the reading.
            Prop {
                id: HUMIDITY_DELTA,
                name: "humidity-delta",
                ty: number(1, 500, 1, "%"),
                access: Access::Param,
                default: "2.0",
            },
            Prop {
                id: ILLUMINANCE_DELTA,
                name: "illuminance-delta",
                ty: number(1, 100, 0, "%"),
                access: Access::Param,
                default: "20",
            },
            Prop {
                id: PRESSURE_DELTA,
                name: "pressure-delta",
                ty: number(1, 1000, 1, "hPa"),
                access: Access::Param,
                default: "1.0",
            },
            Prop {
                id: CO2_DELTA,
                name: "co2-delta",
                ty: number(1, 2000, 0, "ppm"),
                access: Access::Param,
                default: "50",
            },
            // The least time between two CO2 measurements (each costs the sensor's lamp pulse);
            // 16 s is the LP8's own minimum.
            Prop {
                id: CO2_PERIOD,
                name: "co2-period",
                ty: number(16, 86400, 0, "s"),
                access: Access::Param,
                default: "300",
            },
            // The Climate Module's thermometer, the room's temperature: it sits away from the
            // Core Module's own heat (`temperature/system`). Its TMP112 on the first revision,
            // the SHT30 on the second. Held to `report-delta`, as every thermometer is.
            thermometer(TEMPERATURE_CLIMATE, "temperature/climate"),
            // The other sensors' own thermometers, there to compare and to diagnose. The
            // humidity sensor's (an SHT20's; an SHT30's when the module has a TMP112 too) ...
            thermometer(TEMPERATURE_HYGROMETER, "temperature/hygrometer"),
            // ... the barometer's die ...
            thermometer(TEMPERATURE_BAROMETER, "temperature/barometer"),
            // ... and the LP8's, at its last measurement.
            thermometer(TEMPERATURE_CO2, "temperature/co2"),
        ],
    };
}

/// `radio_motion`: a PIR Module motion detector.
pub mod motion {
    use super::*;

    pub const MOTION: u8 = APP_BASE;
    pub const SENSITIVITY: u8 = APP_BASE + 1;
    pub const HOLDOFF: u8 = APP_BASE + 2;

    /// [`SENSITIVITY`] values, least sensitive first.
    pub const LEVELS: &[&str] = &["low", "medium", "high", "very-high"];

    pub const KIND: Kind = Kind {
        id: 3,
        name: "motion",
        class: Class::Sleeping,
        time: false,
        props: &[
            // The value is how many detections the event stands for (several within `holdoff`
            // travel as one uplink).
            Prop {
                id: MOTION,
                name: "motion",
                ty: number(1, 65535, 0, ""),
                access: Access::Event,
                default: "",
            },
            Prop {
                id: SENSITIVITY,
                name: "sensitivity",
                ty: Type::Enum(LEVELS),
                access: Access::Param,
                default: "high",
            },
            Prop {
                id: HOLDOFF,
                name: "holdoff",
                ty: number(1, 3600, 0, "s"),
                access: Access::Param,
                default: "10",
            },
        ],
    };
}

/// `radio_control`: the Power Module's relay (`power-relay`) and LED strip and the Relay
/// Module's relay (`signal-relay`), a listening node.
pub mod control {
    use super::*;

    pub const POWER_RELAY: u8 = APP_BASE;
    pub const RELAY_BOOT: u8 = APP_BASE + 1;
    pub const STRIP: u8 = APP_BASE + 2;
    pub const EFFECT: u8 = APP_BASE + 3;
    pub const BRIGHTNESS: u8 = APP_BASE + 4;
    pub const COLOR: u8 = APP_BASE + 5;
    pub const SPEED: u8 = APP_BASE + 6;
    pub const SIGNAL_RELAY: u8 = APP_BASE + 7;

    /// [`RELAY_BOOT`] values: the relays after a power-up.
    pub const RELAY_BOOT_STATES: &[&str] = &["off", "on", "last"];

    /// [`EFFECT`] values (the `led_strip` effect engine's order).
    pub const EFFECTS: &[&str] = &[
        "rainbow", "palette", "fire", "twinkle", "candle", "plasma", "scanner", "balls", "meteor", "sparkle",
        "running", "chase", "wipe", "curtain", "breathe", "solid", "sunrise", "clock",
    ];

    pub const KIND: Kind = Kind {
        id: 4,
        name: "control",
        class: Class::Listening,
        time: true,
        props: &[
            // The Power Module's relay (mains).
            bool_prop(POWER_RELAY, "power-relay", Access::Control, ""),
            Prop {
                id: RELAY_BOOT,
                name: "relay-boot",
                ty: Type::Enum(RELAY_BOOT_STATES),
                access: Access::Param,
                default: "off",
            },
            bool_prop(STRIP, "strip", Access::Control, ""),
            Prop {
                id: EFFECT,
                name: "effect",
                ty: Type::Enum(EFFECTS),
                access: Access::Control,
                default: "",
            },
            Prop {
                id: BRIGHTNESS,
                name: "brightness",
                ty: number(0, 100, 0, "%"),
                access: Access::Control,
                default: "",
            },
            // 0xRRGGBB.
            Prop {
                id: COLOR,
                name: "color",
                ty: number(0, 0xFF_FFFF, 0, ""),
                access: Access::Control,
                default: "",
            },
            Prop {
                id: SPEED,
                name: "speed",
                ty: number(10, 1000, 0, "%"),
                access: Access::Control,
                default: "",
            },
            // The Relay Module's latching relay; reported only while the module is fitted.
            bool_prop(SIGNAL_RELAY, "signal-relay", Access::Control, ""),
        ],
    };
}

/// `radio_thermostat`: an LCD thermostat with a weekly program; reports its heating demand.
pub mod thermostat {
    use super::*;

    pub const SETPOINT: u8 = APP_BASE;
    pub const MODE: u8 = APP_BASE + 1;
    pub const DEMAND: u8 = APP_BASE + 2;
    pub const HYSTERESIS: u8 = APP_BASE + 3;

    /// [`MODE`] values.
    pub const MODES: &[&str] = &["auto", "manual", "off"];

    pub const KIND: Kind = Kind {
        id: 5,
        name: "thermostat",
        class: Class::Sleeping,
        time: true,
        props: &[
            Prop {
                id: SETPOINT,
                name: "setpoint",
                ty: number(50, 300, 1, "°C"),
                access: Access::Control,
                default: "",
            },
            Prop {
                id: MODE,
                name: "mode",
                ty: Type::Enum(MODES),
                access: Access::Control,
                default: "",
            },
            bool_prop(DEMAND, "demand", Access::State, ""),
            Prop {
                id: HYSTERESIS,
                name: "hysteresis",
                ty: number(1, 50, 1, "°C"),
                access: Access::Param,
                default: "0.3",
            },
        ],
    };
}

/// Every standard app.
pub const KINDS: &[Kind] = &[
    button::KIND,
    climate::KIND,
    control::KIND,
    motion::KIND,
    thermostat::KIND,
];

impl Type {
    /// Whether `value` is valid for this type.
    pub fn accepts(&self, value: i32) -> bool {
        match *self {
            Type::Bool => value == 0 || value == 1,
            Type::Number { min, max, .. } => (min..=max).contains(&value),
            Type::Enum(names) => usize::try_from(value).is_ok_and(|i| i < names.len()),
        }
    }

    /// Parse the text form (`on`/`off`/`true`/`false`/`1`/`0`, a decimal like `21.5`, a whole
    /// number in hex like `0x00ff00`, an enum name) into a wire value; `None` when it is not valid
    /// for the type.
    pub fn parse(&self, text: &str) -> Option<i32> {
        let value = match *self {
            Type::Bool => match text {
                "on" | "true" | "1" => 1,
                "off" | "false" | "0" => 0,
                _ => return None,
            },
            // A whole number may also be hex (`0x00ff00`: a colour reads best that way).
            Type::Number { decimals: 0, .. } if text.starts_with("0x") || text.starts_with("0X") => {
                i32::try_from(u32::from_str_radix(&text[2..], 16).ok()?).ok()?
            }
            Type::Number { decimals, .. } => parse_fixed(text, decimals)?,
            Type::Enum(names) => names.iter().position(|n| *n == text)? as i32,
        };
        self.accepts(value).then_some(value)
    }

    /// The text form of a wire value: `on`/`off`, `21.5`, an enum name (an out-of-range enum
    /// index prints as the number).
    pub fn display(&self, value: i32) -> Display {
        Display { ty: *self, value }
    }
}

/// The text form of a property value; see [`Type::display`].
pub struct Display {
    ty: Type,
    value: i32,
}

impl fmt::Display for Display {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ty {
            Type::Bool => f.write_str(if self.value != 0 { "on" } else { "off" }),
            Type::Number { decimals, .. } => write_fixed(f, self.value, decimals),
            Type::Enum(names) => match usize::try_from(self.value).ok().and_then(|i| names.get(i)) {
                Some(name) => f.write_str(name),
                None => write!(f, "{}", self.value),
            },
        }
    }
}

/// Parse a decimal with at most `decimals` fraction digits into the integer `value *
/// 10^decimals` (`"21.5"`, 1 -> 215; `"-0.25"`, 2 -> -25; `"7"`, 1 -> 70).
pub fn parse_fixed(text: &str, decimals: u8) -> Option<i32> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (int, frac) = match digits.split_once('.') {
        Some((i, f)) => (i, f),
        None => (digits, ""),
    };
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    if frac.len() > decimals as usize || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value: i64 = 0;
    for b in int.bytes().chain(frac.bytes()) {
        value = value.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    for _ in frac.len()..decimals as usize {
        value = value.checked_mul(10)?;
    }
    let value = if negative { -value } else { value };
    i32::try_from(value).ok()
}

/// Write `value / 10^decimals` with exactly `decimals` fraction digits.
pub fn write_fixed(f: &mut impl fmt::Write, value: i32, decimals: u8) -> fmt::Result {
    if decimals == 0 {
        return write!(f, "{value}");
    }
    let scale = 10i64.pow(u32::from(decimals));
    let v = i64::from(value);
    let sign = if v < 0 { "-" } else { "" };
    let a = v.abs();
    write!(
        f,
        "{sign}{}.{:0width$}",
        a / scale,
        a % scale,
        width = decimals as usize
    )
}
