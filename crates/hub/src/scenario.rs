//! A simulation's scenario (`--simulate=<file>`, docs/gui/simulate.md): the simulated dongle's
//! nodes and its pace. A file whose name ends in `.json` is read as JSON, any other as YAML. A
//! [`Scenario`] is checked as it is read, so one that exists is valid.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use tower_gateway::registry::{CAPACITY, MAX_NAME};
use tower_mqtt::topics;
use tower_protocol::props::{self, Access, Kind};

use crate::simulate::{FIRST_NODE, GATEWAY_ADDR, Pace};

/// The simulated network: its pace and its nodes.
#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "File")]
pub struct Scenario {
    pub pace: Pace,
    pub(crate) nodes: Vec<NodeSetup>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    pace: PaceSpec,
    nodes: Vec<NodeSpec>,
}

/// `demo`, `fast`, or the durations that differ from `demo`'s.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum PaceSpec {
    Named(PaceName),
    Custom(CustomPace),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PaceName {
    Demo,
    Fast,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomPace {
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
    fn pace(&self) -> Result<Pace, String> {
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
struct NodeSpec {
    kind: String,
    #[serde(default = "one")]
    count: u8,
    #[serde(default)]
    name: String,
    addr: Option<String>,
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
    fn resolve(&self, taken: &mut Vec<u32>) -> Result<Vec<NodeSetup>, String> {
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
            let text = match value {
                serde_json::Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let value = prop
                .ty
                .parse(&text)
                .ok_or_else(|| format!("values.{name}: {text} is not a valid value"))?;
            values.push((prop.id, value));
        }
        let first = match &self.addr {
            Some(text) => Some(
                topics::parse_node_hex(text)
                    .ok_or_else(|| format!("addr: {text:?} is not an address like 0x51570101"))?,
            ),
            None => None,
        };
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

impl TryFrom<File> for Scenario {
    type Error = String;

    fn try_from(file: File) -> Result<Self, String> {
        let pace = file.pace.pace()?;
        let mut taken = Vec::new();
        let mut nodes = Vec::new();
        for (i, spec) in file.nodes.iter().enumerate() {
            nodes.extend(spec.resolve(&mut taken).map_err(|e| format!("nodes[{i}]: {e}"))?);
        }
        Ok(Self { pace, nodes })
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
