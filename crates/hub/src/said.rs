//! What a node said last. A gateway that just started knows none of its nodes' values, and a sleeping node
//! says them all only with its heartbeat; until then the values from before are shown, with their age.

use std::collections::{BTreeMap, BTreeSet};

use tower_mqtt::payload;

/// The heartbeat of a node that has not said its own (docs/cli/mqtt-api.md).
const HEARTBEAT_S: u64 = 900;

/// The latest value of each property of a node.
#[derive(Debug, Default)]
pub(crate) struct Said {
    values: BTreeMap<String, payload::State>,
    /// Those from before, not said again yet.
    remembered: BTreeSet<String>,
    /// Since when the node is heard again, without a long silence, and when it was heard last.
    again: Option<(u64, u64)>,
}

impl Said {
    pub(crate) fn before(values: BTreeMap<String, payload::State>) -> Self {
        let mut said = Self {
            values,
            ..Self::default()
        };
        said.remember();
        said
    }

    pub(crate) fn values(&self) -> &BTreeMap<String, payload::State> {
        &self.values
    }

    /// When the node said the newest of them.
    pub(crate) fn newest(&self) -> Option<u64> {
        self.values.values().map(|state| state.ts).max()
    }

    /// From now on they are values from before.
    pub(crate) fn remember(&mut self) {
        self.remembered = self.values.keys().cloned().collect();
        self.again = None;
    }

    /// The node says a value. Within a heartbeat it says all it has, so what it did not repeat in two is no
    /// more: a module that was unplugged, a property of other firmware.
    pub(crate) fn say(&mut self, prop: String, state: payload::State) {
        let now = state.ts;
        self.remembered.remove(&prop);
        self.values.insert(prop, state);
        let heartbeat = (self.values.get("heartbeat"))
            .and_then(|state| state.value.as_u64())
            .unwrap_or(HEARTBEAT_S);
        let heard = |since: u64| now.saturating_sub(since) <= 2 * heartbeat;
        let (since, _) = self.again.filter(|&(_, last)| heard(last)).unwrap_or((now, now));
        self.again = Some((since, now));
        if !heard(since) {
            for prop in std::mem::take(&mut self.remembered) {
                self.values.remove(&prop);
            }
        }
    }

    /// The node has this no longer.
    pub(crate) fn clear(&mut self, prop: &str) {
        self.remembered.remove(prop);
        self.values.remove(prop);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn state(value: Value, ts: u64) -> payload::State {
        payload::State { value, ts }
    }

    fn names(said: &Said) -> Vec<&str> {
        said.values().keys().map(String::as_str).collect()
    }

    #[test]
    fn values_from_before_hold_until_the_node_has_said_all_it_has() {
        let before = [
            ("co2", json!(600)),
            ("humidity", json!(40)),
            ("heartbeat", json!(60)),
        ];
        let mut said = Said::before(
            before
                .map(|(prop, value)| (prop.into(), state(value, 100)))
                .into(),
        );
        assert_eq!(said.newest(), Some(100));
        // Days later, without the CO2 Module.
        said.say("humidity".into(), state(json!(45), 90_000));
        assert_eq!(said.values()["co2"], state(json!(600), 100));
        assert_eq!(said.values()["humidity"], state(json!(45), 90_000));
        said.say("heartbeat".into(), state(json!(60), 90_060));
        said.say("humidity".into(), state(json!(46), 90_120));
        assert_eq!(names(&said), ["co2", "heartbeat", "humidity"]);
        said.say("humidity".into(), state(json!(46), 90_121));
        assert_eq!(names(&said), ["heartbeat", "humidity"]);
        // What it said in this run holds, however seldom it says it.
        said.say("humidity".into(), state(json!(46), 99_999));
        assert_eq!(names(&said), ["heartbeat", "humidity"]);
    }

    #[test]
    fn a_long_silence_says_nothing_of_what_the_node_has() {
        let before = [("co2".into(), state(json!(600), 100))];
        let mut said = Said::before(before.into());
        // Heard once, then out of reach for a day: the value it says first is not all it has.
        said.say("humidity".into(), state(json!(40), 1000));
        said.say("humidity".into(), state(json!(41), 90_000));
        assert_eq!(names(&said), ["co2", "humidity"]);
        said.say("humidity".into(), state(json!(42), 91_000));
        said.say("humidity".into(), state(json!(43), 91_801));
        assert_eq!(names(&said), ["humidity"]);
    }

    #[test]
    fn the_gateways_next_start_makes_them_values_from_before_again() {
        let mut said = Said::default();
        said.say("co2".into(), state(json!(600), 100));
        said.say("humidity".into(), state(json!(40), 100));
        said.remember();
        said.say("humidity".into(), state(json!(40), 200));
        assert_eq!(names(&said), ["co2", "humidity"]);
        said.clear("co2");
        assert_eq!(names(&said), ["humidity"]);
    }
}
