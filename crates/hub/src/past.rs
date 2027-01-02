//! The hours behind a simulated network (a scenario's `past_hours`): made-up values and events that end where
//! the simulation begins, so that the demo's charts and its history have something to show. Only ever written
//! to the history of a simulated service, which keeps its data in a folder of its own.

use std::f64::consts::TAU;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone as _, Timelike as _};
use tower_mqtt::payload::prop_value;
use tower_protocol::props::{Access, Prop, Type};

use crate::radio;
use crate::scenario::{NodeSetup, Scenario};
use crate::simulate::{GATEWAY_ADDR, usual_event};
use crate::state::{EventSample, StateSample};

/// How often a node reported, in seconds.
const EVERY: u64 = 300;
/// A switch was on for a while, this many hours before the end.
const SWITCHED: [(u64, bool); 4] = [(21, true), (17, false), (7, true), (3, false)];

#[derive(Debug, Default)]
pub(crate) struct Past {
    pub values: Vec<StateSample>,
    pub events: Vec<EventSample>,
}

impl Past {
    /// Up to now.
    pub(crate) fn of(scenario: &Scenario) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Self::until(scenario, now.as_secs())
    }

    fn until(scenario: &Scenario, end: u64) -> Self {
        let mut past = Self::default();
        let hours = u64::from(scenario.past_hours);
        // Oldest first, as a history comes to be. The simulation itself says the last values.
        let times = || (1..=hours * 3600 / EVERY).rev().map(move |k| end - k * EVERY);
        for node in &scenario.nodes {
            let mut by_chance = Chance(u64::from(node.addr) | 1);
            for (prop, value) in node
                .values()
                .iter()
                .filter_map(|&(id, v)| Some((node.kind.prop(id)?, v)))
            {
                match (prop.access, prop.ty) {
                    (
                        Access::State,
                        Type::Number {
                            min, max, decimals, ..
                        },
                    ) => {
                        let scale = 10f64.powi(i32::from(decimals));
                        let (size, peak) = swing(prop.name);
                        // Another room, another hour.
                        let peak = peak + f64::from(node.addr % 5) / 2.0;
                        let last = size * day(end, peak);
                        for ts in times() {
                            let moved = size * (day(ts, peak) + by_chance.part() / 10.0) - last;
                            let value = (value + (moved * scale).round() as i32).clamp(min, max);
                            past.say(node, prop, value, ts);
                        }
                    }
                    // A meter that got to where it is at two pulses an hour.
                    (Access::Control, Type::Number { .. }) if prop.name.starts_with("count-") => {
                        for ts in times() {
                            let before = (2 * (end - ts) / 3600) as i32;
                            past.say(node, prop, (value - before).max(0), ts);
                        }
                    }
                    (Access::State | Access::Control, Type::Bool) => {
                        for (ago, on) in SWITCHED.into_iter().filter(|&(ago, _)| ago <= hours) {
                            past.say(node, prop, on.into(), end - ago * 3600);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(rssi) = node.rssi {
                for ts in times() {
                    let heard = f64::from(rssi) + (by_chance.part() * 3.0).round();
                    past.values
                        .push(radio::sample(node.addr, radio::SIGNAL, heard, ts));
                }
            }
            let event = usual_event(node.kind).and_then(|(id, value)| Some((node.kind.prop(id)?, value)));
            if let Some((prop, value)) = event {
                let awake = times().filter(|&ts| (6.0..23.0).contains(&hour(ts)));
                for (ts, count) in awake.filter(|_| by_chance.one_in(8)).zip(1..) {
                    past.events.push(EventSample {
                        addr: node.addr,
                        prop: prop.name.into(),
                        value: prop_value(&prop.ty, value),
                        count,
                        counter: count,
                        ts,
                    });
                }
            }
        }
        let mut by_chance = Chance(end | 1);
        for ts in times() {
            let noise = -106.5 + by_chance.part();
            past.values
                .push(radio::sample(GATEWAY_ADDR, radio::NOISE, noise.round(), ts));
        }
        past
    }

    fn say(&mut self, node: &NodeSetup, prop: &Prop, value: i32, ts: u64) {
        self.values.push(StateSample {
            addr: node.addr,
            prop: prop.name.into(),
            value: prop_value(&prop.ty, value),
            ts,
        });
    }
}

/// How far a property goes up and down in a day, in its unit, and the hour when it is highest.
fn swing(name: &str) -> (f64, f64) {
    match name {
        n if n.starts_with("temperature/") => (1.2, 17.0),
        "humidity" => (4.0, 5.0),
        "co2" => (170.0, 21.0),
        "tvoc" => (90.0, 20.0),
        "illuminance" => (260.0, 13.0),
        "pressure" => (2.0, 9.0),
        "moisture" => (1.5, 7.0),
        "moisture-raw" => (100.0, 7.0),
        "vibration" => (0.01, 14.0),
        _ => (0.0, 0.0),
    }
}

/// From -1 to 1 and back in a day, highest at the hour `peak`.
fn day(ts: u64, peak: f64) -> f64 {
    ((hour(ts) - peak) / 24.0 * TAU).cos()
}

/// The hour of the day on this computer's clock, with its fraction.
fn hour(ts: u64) -> f64 {
    let at = i64::try_from(ts)
        .ok()
        .and_then(|ts| Local.timestamp_opt(ts, 0).earliest());
    at.map_or(0.0, |t| f64::from(t.num_seconds_from_midnight()) / 3600.0)
}

/// Pseudo-random numbers (xorshift: plenty for what is made up).
pub(crate) struct Chance(pub u64);

impl Chance {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.next().is_multiple_of(n)
    }

    /// From -1 to 1.
    fn part(&mut self) -> f64 {
        (self.next() % 2001) as f64 / 1000.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const END: u64 = 1_798_800_000;

    #[test]
    fn the_past_ends_where_the_simulation_begins() {
        let demo: Scenario = include_str!("../../../gui/simulate/demo.yaml").parse().unwrap();
        let past = Past::until(&demo, END);
        let from = END - u64::from(demo.past_hours) * 3600;
        assert!(past.values.iter().all(|v| (from..END).contains(&v.ts)));
        assert!(past.events.iter().all(|e| (from..END).contains(&e.ts)));
        for node in &demo.nodes {
            for (id, value) in node.values() {
                let prop = node.kind.prop(id).unwrap();
                let Type::Number {
                    min, max, decimals, ..
                } = prop.ty
                else {
                    continue;
                };
                let said = || {
                    past.values
                        .iter()
                        .filter(|v| v.addr == node.addr && v.prop == prop.name)
                };
                let Some(last) = said().next_back() else {
                    assert_ne!(prop.access, Access::State, "{}", prop.name);
                    continue;
                };
                // No step where the made-up values end and the simulated ones begin.
                let unit = 10f64.powi(i32::from(decimals));
                let step = (last.value.as_f64().unwrap() - f64::from(value) / unit).abs();
                assert!(step <= swing(prop.name).0 / 4.0, "{}: {step}", prop.name);
                let within = f64::from(min) / unit..=f64::from(max) / unit;
                assert!(said().all(|v| within.contains(&v.value.as_f64().unwrap())));
            }
        }
        // The button and the motion detector: what they are for.
        assert!(past.events.len() > 20, "{}", past.events.len());
    }

    #[test]
    fn a_network_without_a_past_has_none() {
        let past = Past::until(&Scenario::default(), END);
        assert!(past.values.is_empty() && past.events.is_empty());
    }
}
