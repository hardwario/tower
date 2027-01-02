//! Home Assistant finds the nodes by itself (its *MQTT discovery*): for every node a retained message on
//! `homeassistant/device/tower_{addr}/config` that says what the node is, what it has and on which topics
//! of ours. It follows from the node's property table, so an app of somebody's own is there as well.
//!
//! What a node has not reported is left out (a climate monitor without a CO2 sensor has no `co2`), until it
//! is heard. What it does not have any more, as it runs another app now, is named with its platform alone:
//! that takes it out of Home Assistant. What is made of it: the settings stay with TOWER, a thermostat is
//! one `climate`, an LED strip one `light`, motion a sensor that turns itself off.
//!
//! An earlier run may have told of nodes that are gone, or of what a node had then, and another gateway on
//! the same broker tells of its own nodes. So the bridge listens to those messages too, and before it says
//! anything it hears what there is ([`Telling`]). A message is of this gateway when it names its status.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use tower_protocol::props::{Access, Fixed, Prop, Type};
use tower_protocol::table::Table;

use super::nodes::NodeMirror;
use super::{Engine, Output, json as bytes};
use crate::{payload, topics};

/// Readings that are there to compare and to diagnose: the room's temperature is `temperature/climate`, and
/// the soil's moisture `moisture`.
const DIAGNOSTIC: [&str; 4] = [
    "temperature/hygrometer",
    "temperature/barometer",
    "temperature/co2",
    "moisture-raw",
];

/// The values of a contact on a door or a window.
const CONTACT: &[&str] = &["closed", "open"];

/// Seconds that a motion may be late, past the `motion-holdoff` that the next one waits for.
const MOTION_LATE_S: u64 = 5;

/// Ticks (seconds) for the broker to bring what it has from before.
const LISTEN: u64 = 2;

/// Home Assistant's smallest step of a number is 0.001.
const STEP_DECIMALS: u8 = 3;

/// Whether Home Assistant is told of the nodes.
#[derive(Debug, Default)]
pub(super) enum Telling {
    #[default]
    No,
    /// It will be, once connected to the broker.
    Wanted,
    /// What the broker has from before comes first: since which tick, and what came, by the node.
    Listening(u64, BTreeMap<u32, Value>),
    Yes,
}

impl Engine {
    /// Tell Home Assistant about the nodes.
    pub fn announce_to_home_assistant(&mut self) {
        self.home_assistant = Telling::Wanted;
    }

    /// The broker is there, for the first time or again.
    pub(super) fn listen_to_home_assistant(&mut self, out: &mut Vec<Output>) {
        if matches!(self.home_assistant, Telling::No) {
            return;
        }
        out.push(Output::Subscribe(topics::HOME_ASSISTANT_FILTER.into()));
        if matches!(self.home_assistant, Telling::Wanted) {
            self.home_assistant = Telling::Listening(self.tick, BTreeMap::new());
        }
    }

    /// Something was said of node `addr`: by an earlier run, by this one, or by another gateway.
    pub(super) fn on_told(&mut self, addr: u32, message: &[u8]) {
        let Ok(config) = serde_json::from_slice::<Value>(message) else {
            return; // taken out
        };
        if let Telling::Listening(_, found) = &mut self.home_assistant {
            found.insert(addr, config);
        } else if !self.says_so(&config)
            && let Some(i) = self.node_index(addr)
        {
            self.nodes[i].went(config);
        }
    }

    /// Whether this gateway says `config`.
    fn says_so(&self, config: &Value) -> bool {
        config["availability"][0]["topic"] == topics::gateway_status(&self.prefix)
    }

    /// Once the nodes are known and the broker had its time: take what was said before as said, take out the
    /// nodes that are gone, and begin to tell.
    pub(super) fn begin_to_tell(&mut self, out: &mut Vec<Output>) {
        let Telling::Listening(since, found) = &mut self.home_assistant else {
            return;
        };
        if !self.registry_synced || self.tick < *since + LISTEN {
            return;
        }
        let found = std::mem::take(found);
        self.home_assistant = Telling::Yes;
        for (addr, config) in found {
            let ours = self.says_so(&config);
            match self.node_index(addr) {
                Some(i) if ours => self.nodes[i].announced = Some(config),
                Some(i) => self.nodes[i].went(config),
                None if ours => out.push(withdrawal(addr)),
                None => {}
            }
        }
        for node in &mut self.nodes {
            node.news = true;
        }
    }

    /// Node `addr` is gone from this gateway.
    pub(super) fn withdraw(&self, addr: u32, elsewhere: bool, out: &mut Vec<Output>) {
        if !matches!(self.home_assistant, Telling::No) && !elsewhere {
            out.push(withdrawal(addr));
        }
    }

    /// Say what node `i` has, if that is not what was said last. Of one that went to another gateway, that
    /// one speaks, until it is heard here again.
    pub(super) fn announce(&mut self, i: usize, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        if !matches!(self.home_assistant, Telling::Yes) || node.elsewhere || !std::mem::take(&mut node.news) {
            return;
        }
        let node = &self.nodes[i];
        // Without its name yet, Home Assistant would call its entities by something else for good.
        let Some(table) = node.table.filter(|_| !node.entry.name.is_empty()) else {
            return;
        };
        let config = config(&self.prefix, node, table);
        if node.announced.as_ref() != Some(&config) {
            out.push(announcement(node.entry.addr, &config));
            self.nodes[i].announced = Some(config);
        }
    }
}

impl NodeMirror {
    /// Another gateway said `config` of it, which the broker keeps from now on: that is what there is to
    /// replace once the node is back.
    fn went(&mut self, config: Value) {
        self.elsewhere = true;
        self.announced = Some(config);
    }
}

/// The message that takes a node out.
fn withdrawal(addr: u32) -> Output {
    Output::Publish {
        topic: topics::home_assistant(addr),
        payload: Vec::new(),
        retain: true,
    }
}

/// The message that says so.
pub(super) fn announcement(addr: u32, config: &Value) -> Output {
    Output::Publish {
        topic: topics::home_assistant(addr),
        payload: bytes(config),
        retain: true,
    }
}

fn config(prefix: &str, node: &NodeMirror, table: &'static Table) -> Value {
    let before = node
        .announced
        .as_ref()
        .and_then(|config| config["components"].as_object());
    let said = |id: &str| before.is_some_and(|components| components.contains_key(id));
    let entities = Entities { prefix, node }.all(table);
    let mut components: Map<String, Value> = entities
        .iter()
        .filter(|e| e.of.is_none_or(|prop| node.value(prefix, prop).is_some()) || said(&e.id))
        .map(|e| (e.id.clone(), e.config.clone()))
        .collect();
    for (id, was) in before.into_iter().flatten() {
        if !entities.iter().any(|e| e.id == *id) {
            components.insert(id.clone(), json!({ "platform": was["platform"] }));
        }
    }
    let addr = node.entry.addr;
    json!({
        "device": {
            "identifiers": [unique(addr)],
            "name": node.entry.name,
            "manufacturer": "HARDWARIO",
            "model": format!("TOWER {}", table.name),
            "serial_number": topics::node_hex(addr),
        },
        "origin": { "name": "TOWER", "support_url": "https://github.com/hardwario/tower" },
        "availability": [
            {
                "topic": topics::gateway_status(prefix),
                "value_template": "{{ 'online' if value_json.state == 'online' else 'offline' }}",
            },
            {
                "topic": topics::node(prefix, addr),
                "value_template": "{{ 'offline' if value_json.health == 'lost' else 'online' }}",
            },
        ],
        "availability_mode": "all",
        "qos": 1,
        "components": components,
    })
}

/// What Home Assistant knows a node by.
fn unique(addr: u32) -> String {
    format!("tower_{addr:08x}")
}

/// One thing in Home Assistant: it is there once the node has reported `of`, if it waits for that.
struct Entity {
    id: String,
    of: Option<&'static Prop>,
    config: Value,
}

struct Entities<'a> {
    prefix: &'a str,
    node: &'a NodeMirror,
}

impl Entities<'_> {
    /// Everything that a node with `table` can have.
    fn all(&self, table: &'static Table) -> Vec<Entity> {
        let whole: Vec<(&'static Prop, Vec<&'static Prop>, Value)> =
            [self.thermostat(table), self.strip(table)]
                .into_iter()
                .flatten()
                .collect();
        let within = |prop: &Prop| {
            whole
                .iter()
                .any(|(_, parts, _)| parts.iter().any(|p| p.id == prop.id))
        };
        let single = (table.props.iter())
            .filter(|p| !within(p))
            .filter_map(|p| Some((p, self.single(table, p)?)));
        let whole = whole.iter().map(|(of, _, config)| (*of, config.clone()));
        let mut all: Vec<Entity> = whole
            .chain(single)
            .map(|(of, config)| self.entity(of, config))
            .collect();
        all.push(Entity {
            id: "sensor_rssi".into(),
            of: None,
            config: json!({
                "platform": "sensor",
                "name": "Signal",
                "unique_id": format!("{}_rssi", unique(self.node.entry.addr)),
                "state_topic": topics::node(self.prefix, self.node.entry.addr),
                "value_template": "{{ value_json.rssi }}",
                "device_class": "signal_strength",
                "unit_of_measurement": "dBm",
                "state_class": "measurement",
                "entity_category": "diagnostic",
            }),
        });
        all
    }

    fn entity(&self, of: &'static Prop, mut config: Value) -> Entity {
        let name = of.name.replace(['/', '-'], "_");
        config["unique_id"] = format!("{}_{name}", unique(self.node.entry.addr)).into();
        if config.get("name").is_none() {
            config["name"] = name_of(of.name).into();
        }
        Entity {
            // With its platform: a state that became a control is another thing.
            id: format!("{}_{name}", config["platform"].as_str().unwrap_or_default()),
            of: (of.access != Access::Event).then_some(of),
            config,
        }
    }

    /// Where the value of `prop` is published.
    fn says(&self, prop: &Prop) -> String {
        topics::node_prop(self.prefix, self.node.entry.addr, prop)
    }

    /// Where a new one goes.
    fn takes(&self, prop: &Prop) -> String {
        topics::node_set(self.prefix, self.node.entry.addr, prop.name)
    }

    /// A property by itself; `None` of a setting.
    fn single(&self, table: &Table, prop: &'static Prop) -> Option<Value> {
        let control = match prop.access {
            Access::State => false,
            Access::Control => true,
            Access::Event => return Some(self.event(table, prop)),
            Access::Setting { .. } | Access::LocalSetting { .. } => return None,
        };
        let mut config = json!({ "state_topic": self.says(prop), "value_template": VALUE });
        if control {
            config["command_topic"] = self.takes(prop).into();
        }
        let platform = match (prop.ty, control) {
            (Type::Bool, _) => {
                config["value_template"] = ON_OFF.into();
                config["payload_on"] = "true".into();
                config["payload_off"] = "false".into();
                if prop.name.starts_with("flood") {
                    config["device_class"] = "moisture".into();
                }
                if control { "switch" } else { "binary_sensor" }
            }
            // A meter's count is there to be read, and for the statistics. To set it once is for TOWER.
            (Type::Number { .. }, true) if prop.name.starts_with("count") => {
                if let Some(config) = config.as_object_mut() {
                    config.remove("command_topic");
                }
                config["state_class"] = "total_increasing".into();
                "sensor"
            }
            (
                Type::Number {
                    min,
                    max,
                    decimals,
                    unit,
                },
                _,
            ) => {
                if !unit.is_empty() {
                    config["unit_of_measurement"] = unit.into();
                }
                if let Some(class) = device_class(prop.name, unit) {
                    config["device_class"] = class.into();
                }
                if control {
                    config["min"] = number(min, decimals);
                    config["max"] = number(max, decimals);
                    config["step"] = number(1, decimals.min(STEP_DECIMALS));
                    "number"
                } else {
                    config["state_class"] = "measurement".into();
                    "sensor"
                }
            }
            (Type::Enum(names), true) => {
                config["options"] = names.into();
                "select"
            }
            (Type::Color, true) => "text",
            (Type::Enum(CONTACT), false) => {
                config["payload_on"] = "open".into();
                config["payload_off"] = "closed".into();
                config["device_class"] = "opening".into();
                "binary_sensor"
            }
            (Type::Enum(_) | Type::Color, false) => "sensor",
        };
        config["platform"] = platform.into();
        if DIAGNOSTIC.contains(&prop.name) {
            config["entity_category"] = "diagnostic".into();
        }
        Some(config)
    }

    fn event(&self, table: &Table, prop: &Prop) -> Value {
        // Whoever moves on is there: on with the first motion, and off when none came for so long that the
        // next one would have.
        if let Some(holdoff) = table
            .prop_named("motion-holdoff")
            .filter(|_| prop.name == "motion")
        {
            let default = || {
                holdoff
                    .access
                    .default()
                    .map(|v| payload::prop_value(&holdoff.ty, v))
            };
            let seconds = self.node.value(self.prefix, holdoff).or_else(default);
            return json!({
                "platform": "binary_sensor",
                "state_topic": self.says(prop),
                "value_template": "on",
                "payload_on": "on",
                "off_delay": seconds.and_then(|s| s.as_u64()).unwrap_or(0) + MOTION_LATE_S,
                "device_class": "motion",
            });
        }
        // One without names (a board that was turned) is one kind of event, and its value comes with it.
        let (types, template) = match prop.ty {
            Type::Enum(names) => (
                names.to_vec(),
                r#"{"event_type": "{{ value_json.value }}"}"#.into(),
            ),
            _ => (
                vec![prop.name],
                format!(
                    r#"{{"event_type": "{}", "value": {{{{ value_json.value | tojson }}}}}}"#,
                    prop.name
                ),
            ),
        };
        json!({
            "platform": "event",
            "state_topic": self.says(prop),
            "event_types": types,
            "value_template": template,
        })
    }

    /// A setpoint with a mode is a thermostat.
    fn thermostat(&self, table: &'static Table) -> Option<(&'static Prop, Vec<&'static Prop>, Value)> {
        let setpoint = control(table, "setpoint")?;
        let mode = control(table, "mode")?;
        let Type::Number {
            min, max, decimals, ..
        } = setpoint.ty
        else {
            return None;
        };
        if mode.ty != Type::Enum(&["auto", "manual", "off"]) {
            return None;
        }
        let mut config = json!({
            "platform": "climate",
            "name": null, // the node's own
            "temperature_unit": "C",
            "temperature_state_topic": self.says(setpoint),
            "temperature_state_template": VALUE,
            "temperature_command_topic": self.takes(setpoint),
            "min_temp": number(min, decimals),
            "max_temp": number(max, decimals),
            "temp_step": number(1, decimals),
            "modes": ["auto", "heat", "off"],
            "mode_state_topic": self.says(mode),
            "mode_state_template": "{{ 'heat' if value_json.value == 'manual' else value_json.value }}",
            "mode_command_topic": self.takes(mode),
            "mode_command_template": "{{ 'manual' if value == 'heat' else value }}",
        });
        if let Some(own) = table.prop_named("temperature/system") {
            config["current_temperature_topic"] = self.says(own).into();
            config["current_temperature_template"] = VALUE.into();
        }
        if let Some(demand) = table.prop_named("demand").filter(|p| p.ty == Type::Bool) {
            config["action_topic"] = self.says(demand).into();
            config["action_template"] = "{{ 'heating' if value_json.value else 'idle' }}".into();
        }
        Some((setpoint, vec![setpoint, mode], config))
    }

    /// An LED strip is a light, with what else the node can set of it.
    fn strip(&self, table: &'static Table) -> Option<(&'static Prop, Vec<&'static Prop>, Value)> {
        let strip = control(table, "strip").filter(|p| p.ty == Type::Bool)?;
        let mut parts = vec![strip];
        let mut config = json!({
            "platform": "light",
            "state_topic": self.says(strip),
            "state_value_template": ON_OFF,
            "command_topic": self.takes(strip),
            "payload_on": "true",
            "payload_off": "false",
        });
        for name in ["strip-brightness", "strip-color", "strip-effect"] {
            let Some(prop) = control(table, name) else {
                continue;
            };
            let (what, template, more, its) = match prop.ty {
                Type::Number { max, decimals: 0, .. } => {
                    ("brightness", VALUE, "brightness_scale", max.into())
                }
                Type::Color => ("rgb", RGB, "rgb_command_template", HEX.into()),
                Type::Enum(names) => ("effect", VALUE, "effect_list", names.into()),
                _ => continue,
            };
            config[format!("{what}_state_topic")] = self.says(prop).into();
            config[format!("{what}_value_template")] = template.into();
            config[format!("{what}_command_topic")] = self.takes(prop).into();
            config[more] = its;
            parts.push(prop);
        }
        Some((strip, parts, config))
    }
}

/// The value of a state, and a yes or no as the payloads `true` and `false`.
const VALUE: &str = "{{ value_json.value }}";
const ON_OFF: &str = "{{ value_json.value | tojson }}";
/// A colour (`#ff8000`) as the numbers that Home Assistant has it in, and back.
const RGB: &str = "{% set c = value_json.value %}{{ c[1:3] | int(base=16) }},{{ c[3:5] | int(base=16) }},{{ c[5:7] | int(base=16) }}";
const HEX: &str = "{{ '#%02x%02x%02x' | format(red, green, blue) }}";

fn control(table: &'static Table, name: &str) -> Option<&'static Prop> {
    table.prop_named(name).filter(|p| p.access == Access::Control)
}

/// `value` steps of a number with `decimals`, as JSON.
fn number(value: i32, decimals: u8) -> Value {
    let text = Fixed(value, decimals).to_string();
    serde_json::from_str(&text).unwrap_or_else(|_| value.into())
}

/// What Home Assistant calls what a number measures; it takes the units of each, and no others.
fn device_class(name: &str, unit: &str) -> Option<&'static str> {
    Some(match unit {
        "°C" => "temperature",
        "lx" => "illuminance",
        "hPa" => "atmospheric_pressure",
        "V" | "mV" => "voltage",
        "A" | "mA" => "current",
        "W" | "kW" => "power",
        "%" if name == "humidity" => "humidity",
        "%" if name == "moisture" => "moisture",
        "ppm" if name == "co2" => "carbon_dioxide",
        "ppb" if name == "tvoc" => "volatile_organic_compounds_parts",
        _ => return None,
    })
}

/// A property's name as a person reads it: `power-relay` is the *Power relay*, `temperature/climate` the
/// *Temperature (climate)*.
fn name_of(prop: &str) -> String {
    if let "co2" | "tvoc" = prop {
        return prop.to_uppercase();
    }
    let (name, one) = prop
        .split_once('/')
        .map_or((prop, None), |(name, one)| (name, Some(one)));
    let mut name = name.replace('-', " ");
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    match one {
        Some(one) => format!("{name} ({})", one.replace('-', " ")),
        None => name,
    }
}
