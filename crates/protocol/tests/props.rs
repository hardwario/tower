//! The taf property tables (`src/props.rs`): the invariants the firmware runtime and the bridge
//! rely on, and the value text forms both ends parse and print.

use std::collections::HashSet;

use tower_protocol::props::*;

/// Ids and names are unique within each kind (common ones included), app ids start at
/// `APP_BASE`, names are MQTT- and shell-safe, and a setting's default is a value of its type.
#[test]
fn tables_are_consistent() {
    assert!(COMMON.iter().all(|p| p.id < APP_BASE));
    let mut kinds = HashSet::new();
    let mut kind_ids = HashSet::new();
    for kind in KINDS {
        assert!(kinds.insert(kind.name), "kind {} twice", kind.name);
        assert!(
            (1..=13).contains(&kind.id),
            "{}: no settings keys for id {}",
            kind.name,
            kind.id
        );
        assert!(
            kind_ids.insert(kind.id),
            "{}: kind id {} twice",
            kind.name,
            kind.id
        );
        assert!(
            kind.props.iter().all(|p| p.id >= APP_BASE),
            "{}: app id below APP_BASE",
            kind.name
        );
        // A topic is a value or a parent, never both: no property has a group's name alone.
        for p in kind.all() {
            if let Some((group, _)) = p.name.split_once('/') {
                assert!(
                    kind.prop_named(group).is_none(),
                    "{}: {group:?} is a property and the group of {:?}",
                    kind.name,
                    p.name
                );
            }
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for p in kind.all() {
            assert!(ids.insert(p.id), "{}: id {} twice", kind.name, p.id);
            assert!(names.insert(p.name), "{}: name {} twice", kind.name, p.name);
            // A name is one MQTT topic level and one shell word; a state may be a member of a
            // group (`temperature/system`): two levels, never more.
            let parts: Vec<&str> = p.name.split('/').collect();
            assert!(
                parts.iter().all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                }),
                "{}: name {:?}",
                kind.name,
                p.name
            );
            assert!(
                parts.len() == 1 || (parts.len() == 2 && p.access == Access::State),
                "{}: {:?} is grouped, which only a state may be, one level deep",
                kind.name,
                p.name
            );
            // The shell settings key must not reach past one byte or into the SDK's range.
            assert!(p.id < 0xE0);
            if let Some(default) = p.access.default() {
                assert!(
                    p.ty.accepts(default),
                    "{}: default {default} of {}",
                    kind.name,
                    p.name
                );
            }
            if let Type::Number { min, max, .. } = p.ty {
                assert!(min <= max);
            }
        }
    }
}

fn kind(name: &str) -> &'static Kind {
    KINDS.iter().find(|k| k.name == name).unwrap()
}

/// A kind's properties are found by id and by name.
#[test]
fn properties_resolve_by_id_and_name() {
    let b = kind("button");
    assert_eq!(
        b.prop(common::TEMPERATURE_SYSTEM).unwrap().name,
        "temperature/system"
    );
    assert_eq!(
        b.prop_named("temperature/system").unwrap().id,
        common::TEMPERATURE_SYSTEM
    );
    assert_eq!(b.prop_named("temperature"), None, "a group is not a property");
    assert_eq!(b.prop_named("report-click").unwrap().id, common::REPORT_CLICK);
    assert_eq!(kind("actuator").class, Class::Listening);
}

/// The kind ids say which keys of a board's store an app's settings have: pinned, so a renumbering is a
/// decision, not an accident. A new standard app takes the next free number.
#[test]
fn kind_ids_are_pinned() {
    let ids: Vec<(&str, u8)> = KINDS.iter().map(|k| (k.name, k.id)).collect();
    assert_eq!(
        ids,
        [
            ("actuator", 4),
            ("button", 1),
            ("climate", 2),
            ("motion", 3),
            ("sensor", 6),
            ("thermostat", 5)
        ]
    );
}

/// The property ids are pinned: an id is what both ends put on the air for a value (a report, an
/// event, a set), and `0x20 + id` is the key a node stores the setting under in its EEPROM, so
/// a renumbered property reads another one's stored value. A new property takes the next free
/// id of its table.
#[test]
fn property_ids_are_pinned() {
    let ids = |props: &[Prop]| -> Vec<(&'static str, u8)> { props.iter().map(|p| (p.name, p.id)).collect() };
    assert_eq!(
        ids(COMMON),
        [
            ("temperature/system", 0),
            ("heartbeat", 1),
            ("sample-period", 2),
            ("temperature-delta", 3),
            ("led", 4),
            ("band", 5),
            ("hold-time", 6),
            ("tilt", 7),
            ("tilt-sensitivity", 8),
            ("button", 9),
            ("report-press", 10),
            ("report-release", 11),
            ("report-click", 12),
            ("report-hold", 13),
            ("click-timeout", 14),
        ]
    );
    assert_eq!(APP_BASE, 16);
    let own = |name: &str| ids(kind(name).props);
    assert!(own("button").is_empty());
    assert_eq!(
        own("climate"),
        [
            ("humidity", 16),
            ("illuminance", 17),
            ("pressure", 18),
            ("co2", 19),
            ("humidity-delta", 20),
            ("illuminance-delta", 21),
            ("pressure-delta", 22),
            ("co2-delta", 23),
            ("co2-period", 24),
            ("temperature/climate", 25),
            ("temperature/hygrometer", 26),
            ("temperature/barometer", 27),
            ("temperature/co2", 28),
            ("tvoc", 29),
            ("tvoc-delta", 30),
        ]
    );
    assert_eq!(
        own("motion"),
        [
            ("motion", 16),
            ("motion-sensitivity", 17),
            ("motion-holdoff", 18),
            ("vibration", 19),
            ("vibration-delta", 20)
        ]
    );
    assert_eq!(
        own("actuator"),
        [
            ("power-relay", 16),
            ("relay-boot", 17),
            ("strip", 18),
            ("strip-effect", 19),
            ("strip-brightness", 20),
            ("strip-color", 21),
            ("strip-speed", 22),
            ("signal-relay", 23),
        ]
    );
    assert_eq!(
        own("sensor"),
        [
            ("input-a", 16),
            ("input-b", 17),
            ("debounce", 18),
            ("moisture-dry", 19),
            ("moisture-wet", 20),
            ("moisture-delta", 21),
            ("count-a", 22),
            ("count-b", 23),
            ("contact-a", 24),
            ("contact-b", 25),
            ("flood-a", 26),
            ("flood-b", 27),
            ("moisture", 28),
            ("moisture-raw", 29),
            ("temperature/soil", 30),
            ("temperature/probe-1", 31),
            ("temperature/probe-2", 32),
            ("temperature/probe-3", 33),
        ]
    );
    assert_eq!(
        own("thermostat"),
        [("setpoint", 16), ("mode", 17), ("demand", 18), ("hysteresis", 19)]
    );
    // The id constants the firmware and the bridge use are those ids.
    assert_eq!(
        (motion::MOTION, motion::SENSITIVITY, motion::HOLDOFF),
        (16, 17, 18)
    );
    assert_eq!(
        (
            actuator::POWER_RELAY,
            actuator::RELAY_BOOT,
            actuator::STRIP,
            actuator::EFFECT
        ),
        (16, 17, 18, 19)
    );
    assert_eq!(
        (
            actuator::BRIGHTNESS,
            actuator::COLOR,
            actuator::SPEED,
            actuator::SIGNAL_RELAY
        ),
        (20, 21, 22, 23)
    );
    assert_eq!(
        (
            climate::HUMIDITY,
            climate::ILLUMINANCE,
            climate::PRESSURE,
            climate::CO2
        ),
        (16, 17, 18, 19)
    );
    assert_eq!(
        (
            climate::HUMIDITY_DELTA,
            climate::ILLUMINANCE_DELTA,
            climate::PRESSURE_DELTA,
            climate::CO2_DELTA,
            climate::CO2_PERIOD
        ),
        (20, 21, 22, 23, 24)
    );
    assert_eq!(
        (
            climate::TEMPERATURE_CLIMATE,
            climate::TEMPERATURE_HYGROMETER,
            climate::TEMPERATURE_BAROMETER,
            climate::TEMPERATURE_CO2
        ),
        (25, 26, 27, 28)
    );
    assert_eq!(
        (
            thermostat::SETPOINT,
            thermostat::MODE,
            thermostat::DEMAND,
            thermostat::HYSTERESIS
        ),
        (16, 17, 18, 19)
    );
    assert_eq!(
        (common::TEMPERATURE_SYSTEM, common::BUTTON, common::CLICK_TIMEOUT),
        (0, 9, 14)
    );
}

/// The settings keys: above the SDK's reserved range, the common ones the same for every kind, and no
/// key an app's own setting of two kinds: a board flashed with another app keeps the store.
#[test]
fn a_setting_key_belongs_to_one_setting() {
    let mut own = std::collections::BTreeMap::new();
    for kind in KINDS {
        for p in kind.all().filter(|p| p.access.is_setting()) {
            let key = setting_key(kind, p.id);
            assert_eq!(setting_id(key), p.id, "{} {}", kind.name, p.name);
            if p.id < APP_BASE {
                assert_eq!(key, 0x20 + p.id);
            } else {
                assert!(key >= 0x30);
                assert_eq!(
                    own.insert(key, (kind.name, p.name)),
                    None,
                    "{} {}",
                    kind.name,
                    p.name
                );
            }
        }
    }
}

/// The Core Module's thermometer reads below zero: the temperature every kind reports spans the
/// sensor's range, -40 to 125 °C in hundredths; and so does every other thermometer of a node.
#[test]
fn the_temperature_spans_the_sensors_range() {
    let temperature = COMMON[common::TEMPERATURE_SYSTEM as usize];
    assert_eq!(temperature.name, "temperature/system");
    for kind in KINDS {
        for p in kind.all().filter(|p| p.name.starts_with("temperature/")) {
            assert_eq!((p.ty, p.access), (temperature.ty, Access::State), "{}", p.name);
        }
    }
    let ty = temperature.ty;
    assert!(ty.accepts(-4000) && ty.accepts(-1) && ty.accepts(0) && ty.accepts(12500));
    assert!(!ty.accepts(-4001) && !ty.accepts(12501));
    assert_eq!(ty.parse("-12.5"), Some(-1250));
    assert_eq!(ty.display(-1250).to_string(), "-12.50");
}

#[test]
fn fixed_point_parses_and_prints() {
    assert_eq!(parse_fixed("21.5", 1), Some(215));
    assert_eq!(parse_fixed("21", 1), Some(210));
    assert_eq!(parse_fixed("-0.25", 2), Some(-25));
    assert_eq!(parse_fixed(".5", 1), Some(5));
    assert_eq!(parse_fixed("7", 0), Some(7));
    assert_eq!(parse_fixed("1.25", 1), None, "too many decimals");
    assert_eq!(parse_fixed("1e3", 0), None);
    assert_eq!(parse_fixed("", 0), None);
    assert_eq!(parse_fixed("-", 1), None);
    assert_eq!(parse_fixed("99999999999", 0), None, "overflow");
    let show = |v, d| Fixed(v, d).to_string();
    assert_eq!(show(215, 1), "21.5");
    assert_eq!(show(-25, 2), "-0.25");
    assert_eq!(show(-5, 1), "-0.5");
    assert_eq!(show(7, 0), "7");
    assert_eq!(show(2150, 2), "21.50");
    // Zero has no sign, with or without decimals; the smallest negative step has one.
    assert_eq!(show(0, 0), "0");
    assert_eq!(show(0, 1), "0.0");
    assert_eq!(show(0, 2), "0.00");
    assert_eq!(show(-1, 2), "-0.01");
    assert_eq!(show(i32::MIN, 1), "-214748364.8");
}

#[test]
fn types_parse_validate_and_display() {
    let t = kind("thermostat");
    let setpoint = t.prop_named("setpoint").unwrap().ty;
    assert_eq!(setpoint.parse("21.5"), Some(215));
    assert_eq!(setpoint.parse("40"), None, "above max");
    assert_eq!(setpoint.display(215).to_string(), "21.5");
    let mode = t.prop_named("mode").unwrap().ty;
    assert_eq!(mode.parse("manual"), Some(1));
    assert_eq!(mode.parse("eco"), None);
    assert_eq!(mode.display(2).to_string(), "off");
    assert_eq!(mode.display(9).to_string(), "9");
    assert!(!mode.accepts(-1) && !mode.accepts(3) && mode.accepts(0));
    assert_eq!(Type::Bool.parse("on"), Some(1));
    assert_eq!(Type::Bool.parse("false"), Some(0));
    assert_eq!(Type::Bool.parse("2"), None);
    assert_eq!(Type::Bool.display(1).to_string(), "on");
    assert_eq!(setpoint.parse("0x10"), None);
    let color = kind("actuator").prop_named("strip-color").unwrap().ty;
    assert_eq!(color.parse("#00ff7F"), Some(0x00ff7f));
    assert_eq!(color.parse("00ff7f"), Some(0x00ff7f));
    for wrong in [
        "", "#", "#fff", "#1000000", "0xff0000", "#+0ff00", "#zzzzzz", "65280",
    ] {
        assert_eq!(color.parse(wrong), None, "{wrong:?}");
    }
    assert_eq!(color.display(0x00ff7f).to_string(), "#00ff7f");
    assert_eq!(color.display(0).to_string(), "#000000");
    assert!(color.accepts(0xFF_FFFF) && !color.accepts(0x100_0000) && !color.accepts(-1));
}

/// A default is given by its name.
#[test]
fn an_index_is_found_by_name() {
    assert_eq!(index(&["low", "high"], "high"), 1);
    assert!(std::panic::catch_unwind(|| index(&["low", "high"], "hig")).is_err());
}

/// What is a setting, and its default.
#[test]
fn only_settings_have_a_default() {
    assert_eq!(Access::Setting { default: -5 }.default(), Some(-5));
    assert_eq!(Access::LocalSetting { default: 0 }.default(), Some(0));
    for access in [Access::State, Access::Control, Access::Event] {
        assert!(!access.is_setting() && access.default().is_none(), "{access:?}");
    }
}

/// What a host may set over the radio: a control and a setting, nothing else (a console-only
/// setting such as the band could cut the link). The bridge refuses and the app offers by this.
#[test]
fn only_controls_and_settings_are_settable_over_radio() {
    for access in [Access::Control, Access::Setting { default: 0 }] {
        assert!(access.settable_over_radio(), "{access:?}");
    }
    for access in [Access::State, Access::Event, Access::LocalSetting { default: 0 }] {
        assert!(!access.settable_over_radio(), "{access:?}");
    }
}
