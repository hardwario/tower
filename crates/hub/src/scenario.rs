//! A simulation's scenario (`--simulate=<file>`, docs/gui/simulate.md): the simulated dongle's
//! nodes, its pace and its schedule of [`SimCmd`]s. A file whose name ends in `.json` is read as
//! JSON, any other as YAML. A [`Scenario`] is checked as it is read, so one that exists is valid.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use tower_gateway::registry::{CAPACITY, MAX_NAME};
use tower_mqtt::topics;
use tower_protocol::props::{self, Access, Kind, Prop};

use crate::simulate::{FIRST_NODE, GATEWAY_ADDR, Pace};

/// The simulated network: its pace, its nodes and its schedule.
#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "File")]
pub struct Scenario {
    pub pace: Pace,
    pub(crate) nodes: Vec<NodeSetup>,
    pub(crate) schedule: Vec<Timed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    pace: PaceSpec,
    nodes: Vec<NodeSpec>,
    #[serde(default)]
    schedule: Vec<Timed>,
}

/// One command to the simulated dongle while it runs: an entry of a scenario's `schedule`, the
/// argument of [`ServiceHandle::simulate`](crate::ServiceHandle::simulate).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum SimCmd {
    /// Replace the nodes, the pace and the schedule; the dongle reboots.
    Load {
        scenario: Box<Scenario>,
    },
    AddNode(NodeSpec),
    RemoveNode {
        node: Addr,
    },
    /// A new value and its report, or an event (`button`, `motion`).
    Set {
        node: Addr,
        prop: String,
        value: serde_json::Value,
    },
    Rssi {
        node: Addr,
        rssi: i8,
    },
    /// No uplinks and no downlinks until `online`.
    Offline {
        node: Addr,
    },
    Online {
        node: Addr,
    },
    /// The serial link drops, until `reconnect` or `for_s` seconds.
    Disconnect {
        for_s: Option<Seconds>,
    },
    Reconnect,
    Pace {
        pace: PaceSpec,
    },
}

/// What a [`SimCmd`] that took effect answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimAnswer {
    Done,
    /// `add_node`'s new nodes.
    Added(Vec<Addr>),
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Timed {
    pub at_s: Seconds,
    #[serde(flatten)]
    pub cmd: SimCmd,
}

/// A node's address as the MQTT API writes it (`0x51570101`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Addr(pub(crate) u32);

impl std::fmt::Display for Addr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&topics::node_hex(self.0))
    }
}

impl TryFrom<String> for Addr {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        topics::parse_node_hex(&text)
            .map(Self)
            .ok_or_else(|| format!("{text:?} is not an address like 0x51570101"))
    }
}

/// A time of the simulation, in seconds: a day at most, so no clock overflows on it.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(try_from = "u64")]
pub struct Seconds(u64);

impl Seconds {
    const MAX: u64 = 24 * 3600;

    pub(crate) fn duration(self) -> Duration {
        Duration::from_secs(self.0)
    }
}

impl TryFrom<u64> for Seconds {
    type Error = String;

    fn try_from(s: u64) -> Result<Self, String> {
        if s > Self::MAX {
            return Err(format!("{s} s is more than a day ({} s)", Self::MAX));
        }
        Ok(Self(s))
    }
}

/// `demo`, `fast`, or the durations that differ from `demo`'s.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum PaceSpec {
    Named(PaceName),
    Custom(CustomPace),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaceName {
    Demo,
    Fast,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomPace {
    sleeping_period_ms: Option<u64>,
    listening_period_ms: Option<u64>,
    join_after_ms: Option<u64>,
    listening_delivery_ms: Option<u64>,
    ambient_every_ms: Option<u64>,
    stagger_ms: Option<u64>,
}

impl Default for PaceSpec {
    fn default() -> Self {
        Self::Named(PaceName::Demo)
    }
}

impl PaceSpec {
    pub(crate) fn pace(&self) -> Result<Pace, String> {
        let c = match self {
            Self::Named(PaceName::Demo) => return Ok(Pace::DEMO),
            Self::Named(PaceName::Fast) => return Ok(Pace::FAST),
            Self::Custom(c) => c,
        };
        let d = Pace::DEMO;
        let ms = |v: Option<u64>, demo: Duration| v.map_or(demo, Duration::from_millis);
        let pace = Pace {
            sleeping_period: ms(c.sleeping_period_ms, d.sleeping_period),
            listening_period: ms(c.listening_period_ms, d.listening_period),
            join_after: ms(c.join_after_ms, d.join_after),
            listening_delivery: ms(c.listening_delivery_ms, d.listening_delivery),
            ambient_every: ms(c.ambient_every_ms, d.ambient_every),
            stagger: ms(c.stagger_ms, d.stagger),
        };
        if pace.sleeping_period.is_zero() || pace.listening_period.is_zero() || pace.ambient_every.is_zero() {
            return Err("pace: a period of 0 ms".into());
        }
        Ok(pace)
    }
}

/// One entry of a scenario's `nodes`: `count` nodes of one kind.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    kind: String,
    #[serde(default = "one")]
    count: u8,
    #[serde(default)]
    name: String,
    addr: Option<Addr>,
    rssi: Option<i8>,
    period_s: Option<u32>,
    #[serde(default)]
    values: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    offline: bool,
}

fn one() -> u8 {
    1
}

#[derive(Clone, Debug)]
pub(crate) struct NodeSetup {
    pub kind: &'static Kind,
    pub addr: u32,
    pub name: String,
    pub rssi: Option<i8>,
    pub period: Option<Duration>,
    pub values: Vec<(u8, i32)>,
    pub offline: bool,
}

impl NodeSpec {
    pub(crate) fn resolve(&self, taken: &mut Vec<u32>) -> Result<Vec<NodeSetup>, String> {
        let kind = props::kind(&self.kind).ok_or_else(|| format!("kind: no kind {:?}", self.kind))?;
        if self.count == 0 {
            return Err("count: 0".into());
        }
        if self.period_s == Some(0) {
            return Err("period_s: 0".into());
        }
        let mut values = Vec::new();
        for (name, value) in &self.values {
            let prop = kind
                .prop_named(name)
                .filter(|p| !matches!(p.access, Access::Event | Access::LocalParam))
                .ok_or_else(|| format!("values.{name}: no such property of a {} node", kind.name))?;
            values.push((
                prop.id,
                parse_value(prop, value).map_err(|e| format!("values.{name}: {e}"))?,
            ));
        }
        let first = self.addr.map(|a| a.0);
        let mut nodes = Vec::new();
        for i in 0..u32::from(self.count) {
            let addr = match first {
                Some(first) => first.checked_add(i).ok_or("addr: out of range")?,
                None => free_addr(taken),
            };
            if addr == 0 || addr == GATEWAY_ADDR {
                return Err(format!(
                    "addr: {} is not a node's address",
                    topics::node_hex(addr)
                ));
            }
            if taken.contains(&addr) {
                return Err(format!("addr: {} is taken", topics::node_hex(addr)));
            }
            if taken.len() >= CAPACITY {
                return Err(format!("the dongle's registry holds {CAPACITY} nodes"));
            }
            taken.push(addr);
            let name = match self.count {
                _ if self.name.is_empty() => String::new(),
                1 => self.name.clone(),
                _ => format!("{} {}", self.name, i + 1),
            };
            if name.len() > MAX_NAME {
                return Err(format!("name: {name:?} is longer than {MAX_NAME} bytes"));
            }
            nodes.push(NodeSetup {
                kind,
                addr,
                name,
                rssi: self.rssi,
                period: self.period_s.map(|s| Duration::from_secs(s.into())),
                values: values.clone(),
                offline: self.offline,
            });
        }
        Ok(nodes)
    }
}

pub(crate) fn free_addr(taken: &[u32]) -> u32 {
    (FIRST_NODE..).find(|a| !taken.contains(a)).unwrap_or(FIRST_NODE)
}

pub(crate) fn parse_value(prop: &Prop, value: &serde_json::Value) -> Result<i32, String> {
    let text = match value {
        serde_json::Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    prop.ty
        .parse(&text)
        .ok_or_else(|| format!("{text} is not a valid value"))
}

impl TryFrom<File> for Scenario {
    type Error = String;

    fn try_from(file: File) -> Result<Self, String> {
        let pace = file.pace.pace()?;
        let mut taken = Vec::new();
        let mut nodes = Vec::new();
        for (i, spec) in file.nodes.iter().enumerate() {
            nodes.extend(spec.resolve(&mut taken).map_err(|e| format!("nodes[{i}]: {e}"))?);
        }
        if let Some(i) = file
            .schedule
            .iter()
            .position(|t| matches!(t.cmd, SimCmd::Load { .. }))
        {
            return Err(format!("schedule[{i}]: a scenario cannot load another"));
        }
        Ok(Self {
            pace,
            nodes,
            schedule: file.schedule,
        })
    }
}

/// One unnamed node of each standard kind at demo pace.
impl Default for Scenario {
    fn default() -> Self {
        Self {
            pace: Pace::DEMO,
            nodes: props::KINDS
                .iter()
                .zip(FIRST_NODE..)
                .map(|(kind, addr)| NodeSetup {
                    kind,
                    addr,
                    name: String::new(),
                    rssi: None,
                    period: None,
                    values: Vec::new(),
                    offline: false,
                })
                .collect(),
            schedule: Vec::new(),
        }
    }
}

impl Scenario {
    /// Read and check a scenario file: `.json` as JSON, any other as YAML. The error names the
    /// file and what is wrong in it.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let parsed = if path.extension().is_some_and(|e| e == "json") {
            serde_json::from_str(&text).map_err(|e| e.to_string())
        } else {
            serde_saphyr::from_str(&text).map_err(|e| e.to_string())
        };
        parsed.map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_example_scenario_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gui/simulate");
        let mut loaded = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            Scenario::load(&path).unwrap();
            loaded += 1;
        }
        assert_eq!(loaded, 3);
    }

    #[test]
    fn a_time_beyond_a_day_is_refused() {
        let disconnect =
            |s: u64| serde_json::from_value::<SimCmd>(serde_json::json!({ "do": "disconnect", "for_s": s }));
        let scheduled = |s: u64| {
            serde_json::from_value::<Scenario>(serde_json::json!({
                "nodes": [], "schedule": [{ "at_s": s, "do": "reconnect" }],
            }))
        };
        assert!(disconnect(86_400).is_ok() && scheduled(86_400).is_ok());
        for s in [86_401, u64::MAX] {
            let refused = [disconnect(s).unwrap_err(), scheduled(s).unwrap_err()];
            for e in refused {
                assert!(e.to_string().contains("more than a day"), "{e}");
            }
        }
    }
}
