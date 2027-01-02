//! What Home Assistant is told of the nodes: that it takes it so was tried with the real one
//! (docs/test-strategy.md).

use serde_json::{Value as Json, json};

use super::*;

const A: u32 = 0xAB12;
const TOPIC: &str = "homeassistant/device/tower_0000ab12/config";

/// An engine that tells it, with the node "kitchen", on which the standard app `firmware` runs; and what it
/// says at first, when the broker has the messages `before`, by the node.
fn telling_after(firmware: &str, before: &[(u32, &Json)]) -> (Engine, Vec<Output>) {
    let mut e = engine();
    e.announce_to_home_assistant();
    with_kind(&mut e, A, firmware);
    let mut out = e.handle(Input::MqttUp);
    for (addr, config) in before {
        out.extend(e.handle(Input::MqttIn {
            topic: topics::home_assistant(*addr),
            payload: config.to_string().into_bytes(),
            retain: true,
        }));
    }
    assert_eq!(told(&out), None, "it listens first");
    for _ in 0..2 {
        out.extend(e.handle(Input::Tick));
    }
    (e, out)
}

fn telling(firmware: &str) -> Engine {
    telling_after(firmware, &[]).0
}

/// The last thing that `out` says of the node.
fn told(out: &[Output]) -> Option<Json> {
    let last = publishes(out, TOPIC).pop()?;
    Some(serde_json::from_slice(last).expect("JSON"))
}

/// The node, which runs `app`, reports values, by their names.
fn reports(e: &mut Engine, counter: u32, app: &str, values: &[(&str, i32)]) -> Vec<Output> {
    let table = Table::standard_named(app).unwrap();
    let values = values
        .iter()
        .map(|(name, v)| (table.prop_named(name).unwrap().id, *v));
    e.handle(msg_uplink(A, counter, &report(mark_of(app), values.collect())))
}

fn ids(config: &Json) -> Vec<&str> {
    let components = config["components"].as_object().expect("the components");
    components.keys().map(String::as_str).collect()
}

#[test]
fn a_node_is_told_with_what_it_has() {
    let mut e = telling("radio_climate");
    let out = reports(
        &mut e,
        2,
        "climate",
        &[("temperature/climate", 2150), ("humidity", 455)],
    );
    let config = told(&out).expect("told");
    let first = [
        "event_button",
        "event_tilt",
        "sensor_humidity",
        "sensor_rssi",
        "sensor_temperature_climate",
    ];
    assert_eq!(ids(&config), first);
    assert_eq!(config["device"]["name"], "kitchen");
    assert_eq!(config["device"]["model"], "TOWER climate");
    let humidity = json!({
        "platform": "sensor",
        "name": "Humidity",
        "unique_id": "tower_0000ab12_humidity",
        "state_topic": "tower/nodes/0x0000ab12/state/humidity",
        "value_template": "{{ value_json.value }}",
        "unit_of_measurement": "%",
        "device_class": "humidity",
        "state_class": "measurement",
    });
    assert_eq!(config["components"]["sensor_humidity"], humidity);

    // The same properties again are no news; another one is, beside what was there.
    assert_eq!(told(&reports(&mut e, 3, "climate", &[("humidity", 460)])), None);
    let config = told(&reports(&mut e, 4, "climate", &[("co2", 640), ("tvoc", 120)])).expect("told");
    let tvoc = &config["components"]["sensor_tvoc"];
    assert_eq!(
        (&tvoc["name"], &tvoc["unit_of_measurement"], &tvoc["device_class"]),
        (
            &json!("TVOC"),
            &json!("ppb"),
            &json!("volatile_organic_compounds_parts")
        )
    );
    assert_eq!(
        ids(&config),
        [
            "event_button",
            "event_tilt",
            "sensor_co2",
            "sensor_humidity",
            "sensor_rssi",
            "sensor_temperature_climate",
            "sensor_tvoc"
        ]
    );

    // A broker that comes back has lost it, and gets it once.
    let out = e.handle(Input::MqttUp);
    assert_eq!(publishes(&out, TOPIC).len(), 1);
    assert_eq!(told(&out), Some(config));
}

/// What comes on a cable: a door is open or closed, water is there or not, and a meter's count adds up.
#[test]
fn the_terminals_are_what_is_on_them() {
    let mut e = telling("radio_sensor");
    let values = [
        ("count-a", 1204),
        ("contact-b", 1),
        ("flood-b", 0),
        ("moisture", 345),
        ("moisture-raw", 8740),
        ("temperature/probe-1", 1180),
    ];
    let config = told(&reports(&mut e, 2, "sensor", &values)).expect("told");
    let at = |id: &str| {
        config["components"][id]
            .as_object()
            .unwrap_or_else(|| panic!("{id}"))
    };
    let count = at("sensor_count_a");
    assert_eq!(count["state_class"], "total_increasing");
    assert!(!count.contains_key("command_topic") && !count.contains_key("unit_of_measurement"));
    let contact = at("binary_sensor_contact_b");
    assert_eq!(
        (
            &contact["device_class"],
            &contact["payload_on"],
            &contact["payload_off"]
        ),
        (&json!("opening"), &json!("open"), &json!("closed"))
    );
    assert_eq!(at("binary_sensor_flood_b")["device_class"], "moisture");
    assert_eq!(at("sensor_moisture")["device_class"], "moisture");
    assert_eq!(at("sensor_moisture_raw")["entity_category"], "diagnostic");
    assert_eq!(at("sensor_temperature_probe_1")["name"], "Temperature (probe 1)");
}

#[test]
fn nobody_is_told_unless_asked_to() {
    let mut e = engine();
    with_kind(&mut e, A, "radio_climate");
    let mut out = reports(&mut e, 2, "climate", &[("humidity", 455)]);
    out.extend(e.handle(Input::MqttUp));
    out.extend(e.handle(Input::Stop(Leave::Nothing)));
    let outside = |o: &&Output| matches!(o, Output::Publish { topic, .. } if !topic.starts_with("tower/"));
    assert_eq!(out.iter().find(outside), None);
}

/// A thermostat is one thing, and so is an LED strip: not a switch beside a number beside a choice.
#[test]
fn what_belongs_together_is_one() {
    let mut e = telling("radio_thermostat");
    let all = [
        ("temperature/system", 2150),
        ("setpoint", 215),
        ("mode", 1),
        ("demand", 1),
    ];
    let config = told(&reports(&mut e, 2, "thermostat", &all)).expect("told");
    assert_eq!(
        ids(&config),
        [
            "binary_sensor_demand",
            "climate_setpoint",
            "event_button",
            "event_tilt",
            "sensor_rssi",
            "sensor_temperature_system"
        ]
    );
    let climate = &config["components"]["climate_setpoint"];
    assert_eq!(climate["platform"], "climate");
    assert_eq!(climate["min_temp"], 5.0);
    assert_eq!(climate["temp_step"], 0.1);
    assert_eq!(climate["mode_command_topic"], "tower/nodes/0x0000ab12/set/mode");

    let mut e = telling("radio_actuator");
    let all = [
        ("power-relay", 1),
        ("strip", 1),
        ("strip-effect", 2),
        ("strip-brightness", 40),
    ];
    let config = told(&reports(&mut e, 2, "actuator", &all)).expect("told");
    assert_eq!(
        ids(&config),
        [
            "event_button",
            "event_tilt",
            "light_strip",
            "sensor_rssi",
            "switch_power_relay"
        ]
    );
    let light = &config["components"]["light_strip"];
    assert_eq!(light["platform"], "light");
    assert_eq!(light["brightness_scale"], 100);
    assert_eq!(light["effect_list"][2], "fire");
    assert_eq!(
        light["rgb_command_topic"],
        "tower/nodes/0x0000ab12/set/strip-color"
    );
    assert_eq!(config["components"]["switch_power_relay"]["platform"], "switch");
}

/// Motion turns itself off, later than the next one would have come: also when that is set to another time.
#[test]
fn motion_lasts_as_long_as_the_node_says() {
    let mut e = telling("radio_motion");
    let config = told(&e.handle(Input::MqttUp)).expect("told");
    let motion = &config["components"]["binary_sensor_motion"];
    assert_eq!(
        (&motion["platform"], &motion["off_delay"]),
        (&json!("binary_sensor"), &json!(15))
    );
    let config = told(&reports(&mut e, 2, "motion", &[("motion-holdoff", 60)])).expect("told");
    assert_eq!(config["components"]["binary_sensor_motion"]["off_delay"], 65);
}

/// A node that runs another app now: what it does not have any more goes, and the rest stays as it was.
#[test]
fn another_app_takes_the_old_one_out() {
    let mut e = telling("radio_climate");
    let _ = reports(
        &mut e,
        2,
        "climate",
        &[("temperature/system", 2150), ("humidity", 455)],
    );
    let out = e.handle(info_uplink(A, 3, "radio_motion"));
    let config = told(&out).expect("told");
    assert_eq!(
        config["components"]["sensor_humidity"],
        json!({ "platform": "sensor" })
    );
    assert_eq!(
        config["components"]["sensor_temperature_system"]["name"],
        "Temperature (system)"
    );
    assert_eq!(
        config["components"]["binary_sensor_motion"]["device_class"],
        "motion"
    );
}

#[test]
fn a_removed_node_goes_and_a_stopped_bridge_leaves_what_it_should() {
    let gone = |out: &[Output]| publishes(out, TOPIC) == [b""];
    let with = || {
        let mut e = telling("radio_climate");
        let _ = reports(&mut e, 2, "climate", &[("humidity", 455)]);
        e
    };
    let mut e = with();
    let _ = e.handle(Input::Tick);
    e.nodes[0].entry.name = "hall".into();
    e.nodes[0].changed = true;
    let out = e.handle(Input::Tick);
    assert_eq!(told(&out).expect("a new name is news")["device"]["name"], "hall");

    let mut out = Vec::new();
    e.merge_registry(Vec::new(), &mut out);
    assert!(gone(&out), "{out:?}");

    assert!(gone(&with().handle(Input::Stop(Leave::Nothing))));
    for leave in [Leave::Devices, Leave::Everything] {
        assert!(publishes(&with().handle(Input::Stop(leave)), TOPIC).is_empty());
    }
}

/// What the broker has from an earlier run: of a node that is gone it goes, and of one that runs another app
/// now what it does not have any more.
#[test]
fn what_was_said_before_is_put_right() {
    let (mut e, _) = telling_after("radio_climate", &[]);
    let climate = told(&reports(&mut e, 2, "climate", &[("humidity", 455)])).expect("told");

    let (_, out) = telling_after("radio_climate", &[(A, &climate), (7, &climate)]);
    assert_eq!(told(&out), None, "it was said");
    assert_eq!(publishes(&out, &topics::home_assistant(7)), [b""]);

    let (_, out) = telling_after("radio_motion", &[(A, &climate)]);
    let config = told(&out).expect("told");
    assert_eq!(config["device"]["model"], "TOWER motion");
    assert_eq!(
        config["components"]["sensor_humidity"],
        json!({ "platform": "sensor" })
    );
}

/// Two gateways on one broker: each tells of the nodes that it hears.
#[test]
fn a_node_that_went_to_another_gateway_is_left_to_it() {
    let (mut e, _) = telling_after("radio_climate", &[]);
    let mut theirs = told(&reports(&mut e, 2, "climate", &[("humidity", 455)])).expect("told");
    theirs["availability"][0]["topic"] = "garage/gateway/status".into();
    let said = |config: &Json| Input::MqttIn {
        topic: TOPIC.into(),
        payload: config.to_string().into_bytes(),
        retain: false,
    };

    // Before this one starts, and while it runs; also when it forgets the node.
    let (mut late, out) = telling_after("radio_climate", &[(A, &theirs), (7, &theirs)]);
    assert_eq!(
        (told(&out), publishes(&out, &topics::home_assistant(7)).len()),
        (None, 0)
    );
    let _ = e.handle(said(&theirs));
    for e in [&mut e, &mut late] {
        assert_eq!(told(&e.handle(Input::MqttUp)), None);
        let mut out = Vec::new();
        e.merge_registry(Vec::new(), &mut out);
        assert!(publishes(&out, TOPIC).is_empty());
    }

    // It comes back: to one that started without it, and to one that told of it before.
    let (late, _) = telling_after("radio_climate", &[(A, &theirs)]);
    let (mut early, _) = telling_after("radio_climate", &[]);
    let ours = told(&reports(&mut early, 2, "climate", &[("humidity", 455)])).expect("told");
    let _ = early.handle(said(&theirs));
    for (mut e, counter) in [(late, 2), (early, 3)] {
        assert_eq!(
            told(&reports(&mut e, counter, "climate", &[("humidity", 455)])),
            Some(ours.clone())
        );
    }
}
