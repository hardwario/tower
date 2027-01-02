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

/// The store key of a [`Access::Setting`] / [`Access::LocalSetting`] property (the shell
/// reserves `0x00..=0x0F`; `0x10..=0x1F` stay free for non-taf apps): `0x20 + id` for a common one,
/// and for an app's own one of the 16 keys of its kind, from `0x20 + 16 * kind.id` on. Derived, so
/// two properties can never alias one stored setting. That holds between kinds, too: the store
/// outlives a reflash, and a board flashed with another app must not take the old one's
/// `motion-sensitivity` for its `relay-boot`.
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

/// What a property's `i32` value means. (This, [`Access`], [`Prop`] and [`Class`] are the form of a
/// table's bytes, [`table`](crate::table).)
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
    /// A colour, `0xRRGGBB`; its text form is `#rrggbb`.
    Color,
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
    /// Kept in the node's EEPROM; settable over the radio and the console. `default` is its value
    /// until one is stored.
    Setting { default: i32 },
    /// Kept in the node's EEPROM; settable over the USB console only (changing it over the radio
    /// could cut the link, like the band).
    LocalSetting { default: i32 },
}

impl Access {
    /// Whether a host may set the property over the radio (`nodes/{addr}/set/{prop}`): a control
    /// or a setting can; a console-only setting, a measurement and an event cannot. The one rule,
    /// for the bridge that takes a set and for the host that offers one.
    pub fn settable_over_radio(self) -> bool {
        matches!(self, Access::Control | Access::Setting { .. })
    }

    /// Whether the value is kept in the node's EEPROM as a setting.
    pub const fn is_setting(self) -> bool {
        self.default().is_some()
    }

    /// A setting's value until one is stored; `None` of everything else.
    pub const fn default(self) -> Option<i32> {
        match self {
            Access::Setting { default } | Access::LocalSetting { default } => Some(default),
            Access::State | Access::Control | Access::Event => None,
        }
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
}

impl Prop {
    /// A measured value.
    pub const fn state(id: u8, name: &'static str, ty: Type) -> Self {
        Self::new(id, name, ty, Access::State)
    }

    /// A state that the host may set.
    pub const fn control(id: u8, name: &'static str, ty: Type) -> Self {
        Self::new(id, name, ty, Access::Control)
    }

    /// Something that happens.
    pub const fn event(id: u8, name: &'static str, ty: Type) -> Self {
        Self::new(id, name, ty, Access::Event)
    }

    /// A setting, with its default as a wire value (an [`index`] of an enumeration).
    pub const fn setting(id: u8, name: &'static str, ty: Type, default: i32) -> Self {
        Self::new(id, name, ty, Access::Setting { default })
    }

    /// A setting that only the cable may change.
    pub const fn local_setting(id: u8, name: &'static str, ty: Type, default: i32) -> Self {
        Self::new(id, name, ty, Access::LocalSetting { default })
    }

    const fn new(id: u8, name: &'static str, ty: Type, access: Access) -> Self {
        Self { id, name, ty, access }
    }
}

/// The value of the [`Type::Enum`] name `name` of `names`, for a default. A name that is not there does
/// not compile.
pub const fn index(names: &[&str], name: &str) -> i32 {
    let mut i = 0;
    while i < names.len() {
        if same(names[i].as_bytes(), name.as_bytes()) {
            return i as i32;
        }
        i += 1;
    }
    panic!("the enumeration has no such name")
}

const fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// How a node uses the radio.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Sleeps between uplinks: a downlink waits on the gateway for the node's next uplink.
    Sleeping,
    /// Keeps its receiver on (mains powered): a downlink is sent at once.
    Listening,
}

impl Class {
    pub const fn name(self) -> &'static str {
        match self {
            Class::Sleeping => "sleeping",
            Class::Listening => "listening",
        }
    }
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

/// `on`, a flag's value.
const ON: i32 = 1;
/// `off`.
const OFF: i32 = 0;

/// One of a node's thermometers, a member of the group `temperature/`: hundredths of a degree,
/// the TMP112's range.
const fn thermometer(id: u8, name: &'static str) -> Prop {
    Prop::state(id, name, Type::number(-4000, 12500, 2, "°C"))
}

/// Common property ids.
pub mod common {
    pub const TEMPERATURE_SYSTEM: u8 = 0;
    pub const HEARTBEAT: u8 = 1;
    pub const SAMPLE_PERIOD: u8 = 2;
    pub const TEMPERATURE_DELTA: u8 = 3;
    pub const LED: u8 = 4;
    pub const BAND: u8 = 5;
    pub const HOLD_TIME: u8 = 6;
    pub const TILT: u8 = 7;
    pub const TILT_SENSITIVITY: u8 = 8;
    pub const BUTTON: u8 = 9;
    pub const REPORT_PRESS: u8 = 10;
    pub const REPORT_RELEASE: u8 = 11;
    pub const REPORT_CLICK: u8 = 12;
    pub const REPORT_HOLD: u8 = 13;
    pub const CLICK_TIMEOUT: u8 = 14;
}

/// The radio bands, by [`common::BAND`] value; as a type, [`Band`](crate::mgmt::Band).
pub const BANDS: &[&str] = &["eu868", "us915"];
/// [`common::TILT_SENSITIVITY`] values; `off` powers the accelerometer down.
pub const SENSITIVITY: &[&str] = &["off", "low", "medium", "high"];
/// [`common::BUTTON`] event values: the Core button's gestures, in this order.
pub const BUTTON_EVENTS: &[&str] = &["press", "release", "click", "hold"];

/// The properties every standard app has.
pub const COMMON: &[Prop] = &[
    // The Core Module's own thermometer (its TMP112). Named for where it sits, as every
    // thermometer of a node is: a node has no plain `temperature`, since which sensor that
    // meant would change with the modules fitted.
    thermometer(common::TEMPERATURE_SYSTEM, "temperature/system"),
    // The longest silence: every state and setting is reported this often, news or not.
    Prop::setting(
        common::HEARTBEAT,
        "heartbeat",
        Type::number(60, 86400, 0, "s"),
        900,
    ),
    // How often the sensors are read; what is news then is reported.
    Prop::setting(
        common::SAMPLE_PERIOD,
        "sample-period",
        Type::number(5, 86400, 0, "s"),
        60,
    ),
    // The change of a thermometer that is news.
    Prop::setting(
        common::TEMPERATURE_DELTA,
        "temperature-delta",
        Type::number(0, 1000, 2, "°C"),
        50,
    ),
    Prop::setting(common::LED, "led", Type::Bool, ON),
    Prop::local_setting(common::BAND, "band", Type::Enum(BANDS), index(BANDS, "eu868")),
    Prop::setting(
        common::HOLD_TIME,
        "hold-time",
        Type::number(100, 10000, 0, "ms"),
        1000,
    ),
    // The accelerometer: the face up (1..=6, 0 while moving) after the board moved.
    Prop::event(common::TILT, "tilt", Type::number(0, 6, 0, "")),
    Prop::setting(
        common::TILT_SENSITIVITY,
        "tilt-sensitivity",
        Type::Enum(SENSITIVITY),
        index(SENSITIVITY, "medium"),
    ),
    // The Core button: each gesture is reported when its setting is on (press and release off,
    // click and hold on: the gesture scheme).
    Prop::event(common::BUTTON, "button", Type::Enum(BUTTON_EVENTS)),
    Prop::setting(common::REPORT_PRESS, "report-press", Type::Bool, OFF),
    Prop::setting(common::REPORT_RELEASE, "report-release", Type::Bool, OFF),
    Prop::setting(common::REPORT_CLICK, "report-click", Type::Bool, ON),
    Prop::setting(common::REPORT_HOLD, "report-hold", Type::Bool, ON),
    Prop::setting(
        common::CLICK_TIMEOUT,
        "click-timeout",
        Type::number(50, 5000, 0, "ms"),
        500,
    ),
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
    pub const TVOC: u8 = APP_BASE + 13;
    pub const TVOC_DELTA: u8 = APP_BASE + 14;

    pub const KIND: Kind = Kind {
        id: 2,
        name: "climate",
        class: Class::Sleeping,
        time: false,
        props: &[
            // Relative humidity.
            Prop::state(HUMIDITY, "humidity", Type::number(0, 1000, 1, "%")),
            // The OPT3001's range: 0.01 to 83865.6 lux.
            Prop::state(ILLUMINANCE, "illuminance", Type::number(0, 838_656, 1, "lx")),
            // The MPL3115A2's range: 200 to 1100 hPa (not reduced to sea level).
            Prop::state(PRESSURE, "pressure", Type::number(2000, 11000, 1, "hPa")),
            // The LP8's range.
            Prop::state(CO2, "co2", Type::number(0, 10000, 0, "ppm")),
            // The change that is news, per value (the temperatures' is a common setting). The
            // illuminance spans five decades, so its delta is a share of the reading.
            Prop::setting(HUMIDITY_DELTA, "humidity-delta", Type::number(1, 500, 1, "%"), 20),
            Prop::setting(
                ILLUMINANCE_DELTA,
                "illuminance-delta",
                Type::number(1, 100, 0, "%"),
                20,
            ),
            Prop::setting(
                PRESSURE_DELTA,
                "pressure-delta",
                Type::number(1, 1000, 1, "hPa"),
                10,
            ),
            Prop::setting(CO2_DELTA, "co2-delta", Type::number(1, 2000, 0, "ppm"), 50),
            // The least time between two CO2 measurements (each costs the sensor's lamp pulse);
            // 16 s is the LP8's own minimum.
            Prop::setting(CO2_PERIOD, "co2-period", Type::number(16, 86400, 0, "s"), 300),
            // The Climate Module's thermometer, the room's temperature: it sits away from the
            // Core Module's own heat (`temperature/system`). Its TMP112 on the first revision,
            // the SHT30 on the second. Held to `temperature-delta`, as every thermometer is.
            thermometer(TEMPERATURE_CLIMATE, "temperature/climate"),
            // The other sensors' own thermometers, there to compare and to diagnose. The
            // humidity sensor's (an SHT20's; an SHT30's when the module has a TMP112 too) ...
            thermometer(TEMPERATURE_HYGROMETER, "temperature/hygrometer"),
            // ... the barometer's die ...
            thermometer(TEMPERATURE_BAROMETER, "temperature/barometer"),
            // ... and the LP8's, at its last measurement.
            thermometer(TEMPERATURE_CO2, "temperature/co2"),
            // The VOC-LP Tag's SGPC3 and its range: the total of volatile organic compounds, over the
            // cleanest air of the past hours.
            Prop::state(TVOC, "tvoc", Type::number(0, 60000, 0, "ppb")),
            Prop::setting(TVOC_DELTA, "tvoc-delta", Type::number(1, 10000, 0, "ppb"), 50),
        ],
    };
}

/// `radio_motion`: a PIR Module motion detector, and how strongly the board shakes (with the accelerometer
/// of every Core Module, so also without the PIR Module).
pub mod motion {
    use super::*;

    pub const MOTION: u8 = APP_BASE;
    pub const SENSITIVITY: u8 = APP_BASE + 1;
    pub const HOLDOFF: u8 = APP_BASE + 2;
    pub const VIBRATION: u8 = APP_BASE + 3;
    pub const VIBRATION_DELTA: u8 = APP_BASE + 4;

    /// [`SENSITIVITY`] values, least sensitive first.
    pub const LEVELS: &[&str] = &["low", "medium", "high", "very-high"];

    pub const KIND: Kind = Kind {
        id: 3,
        name: "motion",
        class: Class::Sleeping,
        time: false,
        props: &[
            // The value is how many detections the event stands for (several within
            // `motion-holdoff` travel as one uplink).
            Prop::event(MOTION, "motion", Type::number(1, 65535, 0, "")),
            Prop::setting(
                SENSITIVITY,
                "motion-sensitivity",
                Type::Enum(LEVELS),
                index(LEVELS, "high"),
            ),
            Prop::setting(HOLDOFF, "motion-holdoff", Type::number(1, 3600, 0, "s"), 10),
            // The root mean square without gravity. The accelerometer's range, all three axes.
            Prop::state(VIBRATION, "vibration", Type::number(0, 3500, 2, "m/s²")),
            Prop::setting(
                VIBRATION_DELTA,
                "vibration-delta",
                Type::number(1, 3500, 2, "m/s²"),
                20,
            ),
        ],
    };
}

/// `radio_actuator`: the Power Module's relay (`power-relay`) and LED strip and the Relay
/// Module's relay (`signal-relay`), a listening node.
pub mod actuator {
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
        name: "actuator",
        class: Class::Listening,
        time: true,
        props: &[
            // The Power Module's relay (mains).
            Prop::control(POWER_RELAY, "power-relay", Type::Bool),
            Prop::setting(
                RELAY_BOOT,
                "relay-boot",
                Type::Enum(RELAY_BOOT_STATES),
                index(RELAY_BOOT_STATES, "off"),
            ),
            Prop::control(STRIP, "strip", Type::Bool),
            Prop::control(EFFECT, "strip-effect", Type::Enum(EFFECTS)),
            Prop::control(BRIGHTNESS, "strip-brightness", Type::number(0, 100, 0, "%")),
            Prop::control(COLOR, "strip-color", Type::Color),
            Prop::control(SPEED, "strip-speed", Type::number(10, 1000, 0, "%")),
            // The Relay Module's latching relay; reported only while the module is fitted.
            Prop::control(SIGNAL_RELAY, "signal-relay", Type::Bool),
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

    /// The range of [`SETPOINT`], in tenths of a degree.
    pub const SETPOINT_MIN: i32 = 50;
    pub const SETPOINT_MAX: i32 = 300;

    pub const KIND: Kind = Kind {
        id: 5,
        name: "thermostat",
        class: Class::Sleeping,
        time: true,
        props: &[
            Prop::control(
                SETPOINT,
                "setpoint",
                Type::number(SETPOINT_MIN, SETPOINT_MAX, 1, "°C"),
            ),
            Prop::control(MODE, "mode", Type::Enum(MODES)),
            Prop::state(DEMAND, "demand", Type::Bool),
            Prop::setting(HYSTERESIS, "hysteresis", Type::number(1, 50, 1, "°C"), 3),
        ],
    };
}

/// `radio_sensor`: the Sensor Module. What is on the terminals A and B is a setting of each; what is on
/// 1-Wire (terminal B) is found by itself. A value is reported only while there is what gives it.
pub mod sensor {
    use super::*;

    pub const INPUT_A: u8 = APP_BASE;
    pub const INPUT_B: u8 = APP_BASE + 1;
    pub const DEBOUNCE: u8 = APP_BASE + 2;
    pub const MOISTURE_DRY: u8 = APP_BASE + 3;
    pub const MOISTURE_WET: u8 = APP_BASE + 4;
    pub const MOISTURE_DELTA: u8 = APP_BASE + 5;
    pub const COUNT_A: u8 = APP_BASE + 6;
    pub const COUNT_B: u8 = APP_BASE + 7;
    pub const CONTACT_A: u8 = APP_BASE + 8;
    pub const CONTACT_B: u8 = APP_BASE + 9;
    pub const FLOOD_A: u8 = APP_BASE + 10;
    pub const FLOOD_B: u8 = APP_BASE + 11;
    pub const MOISTURE: u8 = APP_BASE + 12;
    pub const MOISTURE_RAW: u8 = APP_BASE + 13;
    pub const TEMPERATURE_SOIL: u8 = APP_BASE + 14;
    pub const TEMPERATURE_PROBE_1: u8 = APP_BASE + 15;
    pub const TEMPERATURE_PROBE_2: u8 = APP_BASE + 16;
    pub const TEMPERATURE_PROBE_3: u8 = APP_BASE + 17;

    /// [`INPUT_A`] and [`INPUT_B`] values: the same but for the first one, what a terminal is when nothing
    /// was set.
    pub const INPUTS_A: &[&str] = &["off", "pulse", "contact", "flood"];
    pub const INPUTS_B: &[&str] = &["one-wire", "pulse", "contact", "flood"];
    /// [`CONTACT_A`] and [`CONTACT_B`] values.
    pub const CONTACT: &[&str] = &["closed", "open"];

    /// The range of the Soil Sensor's raw reading.
    const RAW: Type = Type::number(0, 16383, 0, "");
    /// A count goes round after this.
    const COUNT: Type = Type::number(0, i32::MAX, 0, "");

    pub const KIND: Kind = Kind {
        id: 6,
        name: "sensor",
        class: Class::Sleeping,
        time: false,
        props: &[
            Prop::setting(INPUT_A, "input-a", Type::Enum(INPUTS_A), index(INPUTS_A, "off")),
            Prop::setting(
                INPUT_B,
                "input-b",
                Type::Enum(INPUTS_B),
                index(INPUTS_B, "one-wire"),
            ),
            // How long a pulse or a contact has to hold to count, and the line between two pulses.
            Prop::setting(DEBOUNCE, "debounce", Type::number(1, 1000, 0, "ms"), 20),
            // What the Soil Sensor reads in dry air and in water: they differ from sensor to sensor, and
            // `moisture` is the share of the way between them.
            Prop::setting(MOISTURE_DRY, "moisture-dry", RAW, 6500),
            Prop::setting(MOISTURE_WET, "moisture-wet", RAW, 13000),
            Prop::setting(MOISTURE_DELTA, "moisture-delta", Type::number(1, 500, 1, "%"), 20),
            // Pulses since the node was first set up; set one to what the meter shows.
            Prop::control(COUNT_A, "count-a", COUNT),
            Prop::control(COUNT_B, "count-b", COUNT),
            Prop::state(CONTACT_A, "contact-a", Type::Enum(CONTACT)),
            Prop::state(CONTACT_B, "contact-b", Type::Enum(CONTACT)),
            // On: water.
            Prop::state(FLOOD_A, "flood-a", Type::Bool),
            Prop::state(FLOOD_B, "flood-b", Type::Bool),
            Prop::state(MOISTURE, "moisture", Type::number(0, 1000, 1, "%")),
            // The reading behind it, to find `moisture-dry` and `moisture-wet` with.
            Prop::state(MOISTURE_RAW, "moisture-raw", RAW),
            // The Soil Sensor's thermometer, in its head above the soil.
            thermometer(TEMPERATURE_SOIL, "temperature/soil"),
            // The DS18B20 thermometers, in the order of their numbers on the bus.
            thermometer(TEMPERATURE_PROBE_1, "temperature/probe-1"),
            thermometer(TEMPERATURE_PROBE_2, "temperature/probe-2"),
            thermometer(TEMPERATURE_PROBE_3, "temperature/probe-3"),
        ],
    };
}

/// Every standard app.
pub const KINDS: &[Kind] = &[
    actuator::KIND,
    button::KIND,
    climate::KIND,
    motion::KIND,
    sensor::KIND,
    thermostat::KIND,
];

/// The largest [`Type::Color`].
pub(crate) const MAX_COLOR: i32 = 0xFF_FFFF;

impl Type {
    /// A quantity of `min..=max` in units of 10^-`decimals` `unit`.
    pub const fn number(min: i32, max: i32, decimals: u8, unit: &'static str) -> Self {
        Type::Number {
            min,
            max,
            decimals,
            unit,
        }
    }

    /// Whether `value` is valid for this type.
    pub fn accepts(&self, value: i32) -> bool {
        match *self {
            Type::Bool => value == 0 || value == 1,
            Type::Number { min, max, .. } => (min..=max).contains(&value),
            Type::Enum(names) => usize::try_from(value).is_ok_and(|i| i < names.len()),
            Type::Color => (0..=MAX_COLOR).contains(&value),
        }
    }

    /// Parse the text form (`on`/`off`/`true`/`false`/`1`/`0`, a decimal like `21.5`, an enum name, a
    /// colour like `#00ff00`, with or without the `#`) into a wire value; `None` when it is not valid
    /// for the type.
    pub fn parse(&self, text: &str) -> Option<i32> {
        let value = match *self {
            Type::Bool => match text {
                "on" | "true" | "1" => 1,
                "off" | "false" | "0" => 0,
                _ => return None,
            },
            Type::Number { decimals, .. } => parse_fixed(text, decimals)?,
            Type::Enum(names) => names.iter().position(|n| *n == text)? as i32,
            Type::Color => {
                let digits = text.strip_prefix('#').unwrap_or(text);
                // (`from_str_radix` takes a sign.)
                if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                i32::from_str_radix(digits, 16).ok()?
            }
        };
        self.accepts(value).then_some(value)
    }

    /// The text form of a wire value: `on`/`off`, `21.5`, an enum name (an out-of-range enum
    /// index prints as the number), `#00ff00`.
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
            Type::Number { decimals, .. } => Fixed(self.value, decimals).fmt(f),
            Type::Enum(names) => match usize::try_from(self.value).ok().and_then(|i| names.get(i)) {
                Some(name) => f.write_str(name),
                None => write!(f, "{}", self.value),
            },
            Type::Color => write!(f, "#{:06x}", self.value),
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

/// Shows `value / 10^decimals` with exactly `decimals` fraction digits: `Fixed(-25, 2)` is `-0.25`.
#[derive(Clone, Copy, Debug)]
pub struct Fixed(pub i32, pub u8);

impl fmt::Display for Fixed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(value, decimals) = *self;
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
}
