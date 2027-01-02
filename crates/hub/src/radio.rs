//! What the history keeps of the radio beside what the nodes say: how strong the gateway hears each of them,
//! and the noise on its channel. They tell afterwards why a node fell silent.

use serde_json::json;
use tower_mqtt::payload;
use tower_protocol::props::{Prop, Type};

use crate::state::StateSample;

/// The names they are kept under, among those of the properties. A node's signal...
pub const SIGNAL: &str = "radio/signal";
/// ... and the noise, kept under the gateway's own address.
pub const NOISE: &str = "radio/noise";
/// Of both.
pub const UNIT: &str = "dBm";

/// A node's signal as if it were one of its properties, for who asks for its history.
pub(crate) const HEARD: Prop = Prop::state(
    0,
    SIGNAL,
    Type::Number {
        min: -128,
        max: 0,
        decimals: 0,
        unit: UNIT,
    },
);

/// How strong the gateway heard a node the last time, unless it was `known` already: its record comes again
/// for other reasons too.
pub(crate) fn signal(addr: u32, node: &payload::Node, known: Option<&payload::Node>) -> Option<StateSample> {
    let (ts, rssi) = (node.last_seen?, node.rssi?);
    (known.and_then(|n| n.last_seen) != Some(ts)).then(|| sample(addr, SIGNAL, rssi.into(), ts))
}

/// The gateway measures the noise twice a second: what is kept is the mean of each minute.
#[derive(Debug, Default)]
pub(crate) struct Noise {
    minute: u64,
    sum: f64,
    count: u32,
}

impl Noise {
    /// Another measurement. Answers the minute before, when this is the first one of the next.
    pub(crate) fn measured(&mut self, gateway: u32, rssi: i8, ts: u64) -> Option<StateSample> {
        let minute = ts / 60;
        let mut over = None;
        if minute != self.minute {
            if self.count > 0 {
                let mean = (self.sum / f64::from(self.count)).round();
                over = Some(sample(gateway, NOISE, mean, self.minute * 60));
            }
            *self = Self {
                minute,
                ..Self::default()
            };
        }
        self.sum += f64::from(rssi);
        self.count += 1;
        over
    }
}

pub(crate) fn sample(addr: u32, prop: &str, dbm: f64, ts: u64) -> StateSample {
    StateSample {
        addr,
        prop: prop.into(),
        value: json!(dbm),
        ts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(last_seen: Option<u64>, rssi: Option<i8>) -> payload::Node {
        payload::Node {
            addr: "0x00000007".into(),
            name: "kitchen".into(),
            kind: "climate".into(),
            table: None,
            class: payload::Class::Sleeping,
            last_seen,
            health: payload::Health::Good,
            rssi,
            uplinks: 1,
            queued: 0,
            renewing: false,
        }
    }

    #[test]
    fn a_signal_is_kept_once_for_each_time_the_node_was_heard() {
        let heard = node(Some(100), Some(-70));
        assert_eq!(signal(7, &heard, None), Some(sample(7, SIGNAL, -70.0, 100)));
        assert_eq!(signal(7, &heard, Some(&heard)), None);
        assert_eq!(
            signal(7, &node(Some(160), Some(-71)), Some(&heard)),
            Some(sample(7, SIGNAL, -71.0, 160))
        );
        assert_eq!(signal(7, &node(None, None), Some(&heard)), None);
    }

    #[test]
    fn the_noise_is_the_mean_of_a_minute() {
        let mut noise = Noise::default();
        assert_eq!(noise.measured(1, -100, 6000), None);
        assert_eq!(noise.measured(1, -90, 6059), None);
        assert_eq!(noise.measured(1, -50, 6060), Some(sample(1, NOISE, -95.0, 6000)));
        // The computer slept.
        assert_eq!(noise.measured(1, -60, 9999), Some(sample(1, NOISE, -50.0, 6060)));
    }
}
