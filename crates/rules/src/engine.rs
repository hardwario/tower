//! The engine: the [`World`] it owns, the [`Rule`]s it drives, the timers it routes.

use std::collections::{BTreeMap, VecDeque};

use crate::spec::{RuleId, RuleSpec, Value, WebhookSpec};

/// A timer a rule armed; the runner arms it and sends [`Input::Timer`] when it is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);

/// The engine's only clock, fed by the runner (which applies the time zone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub unix_ms: i64,
    pub local: LocalTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    /// 0 = Monday.
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A property's state. `retained` = a broker replay: it seeds, never an edge.
    State {
        addr: u32,
        prop: String,
        value: Value,
        ts: i64,
        retained: bool,
    },
    /// An event; `counter` de-duplicates a QoS-1 redelivery, `rx_ms` is the runner's receipt
    /// time (the MQTT `ts` has 1 s resolution).
    Event {
        addr: u32,
        prop: String,
        value: Value,
        count: u32,
        counter: u32,
        ts: i64,
        rx_ms: i64,
    },
    /// A node's record, or its removal.
    Node {
        addr: u32,
        name: String,
        kind: String,
        removed: bool,
    },
    /// A timer a rule armed is due.
    Timer { id: TimerId },
    /// 1 Hz.
    Tick { now: Clock },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Set {
        addr: u32,
        prop: String,
        value: Value,
        rule: RuleId,
    },
    /// Templates unrendered; the runner renders them.
    Notify {
        title: String,
        body: String,
        rule: RuleId,
    },
    Webhook {
        spec: WebhookSpec,
        rule: RuleId,
    },
    StartTimer {
        id: TimerId,
        after_ms: u64,
    },
    CancelTimer {
        id: TimerId,
    },
    Log {
        rule: RuleId,
        level: Level,
        message: String,
    },
    /// One per trigger: the rule log's row and the app's event.
    Fired {
        rule: RuleId,
        trigger: String,
        value: Option<Value>,
        ts: i64,
    },
}

/// A property's latest state.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub value: Value,
    pub ts: i64,
}

/// A property's latest event.
#[derive(Clone, Debug, PartialEq)]
pub struct EventSample {
    pub value: Value,
    pub count: u32,
    pub ts: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeRecord {
    pub name: String,
    pub kind: String,
}

/// The event counters remembered per node to drop a redelivery.
const SEEN_COUNTERS: usize = 16;

/// What the engine knows: the latest states, node records and last events. It is updated
/// before the rules see an input, so a condition on the triggering property sees the new value.
#[derive(Debug, Default)]
pub struct World {
    states: BTreeMap<(u32, String), Sample>,
    events: BTreeMap<(u32, String), EventSample>,
    nodes: BTreeMap<u32, NodeRecord>,
    seen: BTreeMap<u32, VecDeque<u32>>,
}

impl World {
    pub fn state(&self, addr: u32, prop: &str) -> Option<&Sample> {
        self.states.get(&(addr, prop.to_string()))
    }

    pub fn last_event(&self, addr: u32, prop: &str) -> Option<&EventSample> {
        self.events.get(&(addr, prop.to_string()))
    }

    pub fn node(&self, addr: u32) -> Option<&NodeRecord> {
        self.nodes.get(&addr)
    }

    /// Take `input` in. `false` = a redelivered event, which no rule must see.
    fn update(&mut self, input: &Input) -> bool {
        match input {
            Input::State {
                addr,
                prop,
                value,
                ts,
                ..
            } => {
                let sample = Sample {
                    value: value.clone(),
                    ts: *ts,
                };
                self.states.insert((*addr, prop.clone()), sample);
            }
            Input::Event {
                addr,
                prop,
                value,
                count,
                counter,
                ts,
                ..
            } => {
                let seen = self.seen.entry(*addr).or_default();
                if seen.contains(counter) {
                    return false;
                }
                if seen.len() == SEEN_COUNTERS {
                    seen.pop_front();
                }
                seen.push_back(*counter);
                let sample = EventSample {
                    value: value.clone(),
                    count: *count,
                    ts: *ts,
                };
                self.events.insert((*addr, prop.clone()), sample);
            }
            Input::Node {
                addr, removed: true, ..
            } => {
                self.nodes.remove(addr);
                self.seen.remove(addr);
                self.states.retain(|(a, _), _| a != addr);
                self.events.retain(|(a, _), _| a != addr);
            }
            Input::Node { addr, name, kind, .. } => {
                let record = NodeRecord {
                    name: name.clone(),
                    kind: kind.clone(),
                };
                self.nodes.insert(*addr, record);
            }
            Input::Timer { .. } | Input::Tick { .. } => {}
        }
        true
    }
}

/// A rule: the engine hands it every input (a timer only when it armed it) with the World
/// already updated, and it acts through `ctx`.
pub trait Rule: Send {
    fn id(&self) -> &str;
    fn handle(&mut self, input: &Input, world: &World, ctx: &mut Ctx);
}

/// What one rule does with one input: its outputs, and the timers it arms or cancels.
pub struct Ctx {
    rule: RuleId,
    next_timer: u64,
    out: Vec<Output>,
    armed: Vec<TimerId>,
    cancelled: Vec<TimerId>,
}

impl Ctx {
    pub fn set(&mut self, addr: u32, prop: impl Into<String>, value: Value) {
        self.out.push(Output::Set {
            addr,
            prop: prop.into(),
            value,
            rule: self.rule.clone(),
        });
    }

    pub fn notify(&mut self, title: impl Into<String>, body: impl Into<String>) {
        self.out.push(Output::Notify {
            title: title.into(),
            body: body.into(),
            rule: self.rule.clone(),
        });
    }

    pub fn webhook(&mut self, spec: WebhookSpec) {
        self.out.push(Output::Webhook {
            spec,
            rule: self.rule.clone(),
        });
    }

    pub fn log(&mut self, level: Level, message: impl Into<String>) {
        self.out.push(Output::Log {
            rule: self.rule.clone(),
            level,
            message: message.into(),
        });
    }

    pub fn fired(&mut self, trigger: impl Into<String>, value: Option<Value>, ts: i64) {
        self.out.push(Output::Fired {
            rule: self.rule.clone(),
            trigger: trigger.into(),
            value,
            ts,
        });
    }

    /// Arm a timer; its [`Input::Timer`] comes to this rule only.
    pub fn timer(&mut self, after_ms: u64) -> TimerId {
        let id = TimerId(self.next_timer);
        self.next_timer += 1;
        self.armed.push(id);
        self.out.push(Output::StartTimer { id, after_ms });
        id
    }

    pub fn cancel(&mut self, id: TimerId) {
        self.cancelled.push(id);
        self.out.push(Output::CancelTimer { id });
    }
}

pub struct Engine {
    rules: Vec<Box<dyn Rule>>,
    world: World,
    /// Every armed timer and the index of the rule that armed it.
    timers: BTreeMap<TimerId, usize>,
    next_timer: u64,
    now: Option<Clock>,
}

impl Engine {
    pub fn new(rules: Vec<Box<dyn Rule>>) -> Self {
        Self {
            rules,
            world: World::default(),
            timers: BTreeMap::new(),
            next_timer: 0,
            now: None,
        }
    }

    /// The latest states, node records and last events.
    pub fn world(&self) -> &World {
        &self.world
    }

    /// The last [`Input::Tick`]'s clock.
    pub fn now(&self) -> Option<Clock> {
        self.now
    }

    /// Take one input: update the World, then hand it to the rules (a timer to its owner only).
    /// Pure: no clock, no I/O.
    pub fn handle(&mut self, input: Input) -> Vec<Output> {
        if !self.world.update(&input) {
            return Vec::new();
        }
        if let Input::Tick { now } = input {
            self.now = Some(now);
        }
        let targets: Vec<usize> = match input {
            Input::Timer { id } => self.timers.remove(&id).into_iter().collect(),
            _ => (0..self.rules.len()).collect(),
        };
        let mut out = Vec::new();
        for i in targets {
            let mut ctx = Ctx {
                rule: self.rules[i].id().to_string(),
                next_timer: self.next_timer,
                out: Vec::new(),
                armed: Vec::new(),
                cancelled: Vec::new(),
            };
            self.rules[i].handle(&input, &self.world, &mut ctx);
            self.next_timer = ctx.next_timer;
            for id in ctx.armed {
                self.timers.insert(id, i);
            }
            for id in ctx.cancelled {
                self.timers.remove(&id);
            }
            out.append(&mut ctx.out);
        }
        out
    }

    /// Swap the rules (`rules.json` changed): the old rules' timers are cancelled, the World
    /// stays.
    pub fn replace(&mut self, rules: Vec<Box<dyn Rule>>) -> Vec<Output> {
        let out = std::mem::take(&mut self.timers)
            .into_keys()
            .map(|id| Output::CancelTimer { id })
            .collect();
        self.rules = rules;
        out
    }
}

/// A rule built from its data ([`RuleSpec`]); the only kind the service builds from
/// `rules.json`.
pub struct DataRule {
    spec: RuleSpec,
}

impl DataRule {
    pub fn new(spec: RuleSpec) -> Self {
        Self { spec }
    }

    pub fn spec(&self) -> &RuleSpec {
        &self.spec
    }
}

impl Rule for DataRule {
    fn id(&self) -> &str {
        &self.spec.id
    }

    /// Not yet: the triggers, conditions and actions of the spec (docs/architecture.md,
    /// *Semantics*) come with phase 5 (gui/TASKS.md, GT6). Until then a data rule emits nothing.
    fn handle(&mut self, _input: &Input, _world: &World, _ctx: &mut Ctx) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{Action, Edge, PropRef, Retrigger, SetValue, Trigger};

    /// A rule written in Rust, the hall light in miniature: motion switches the relay on and
    /// (re)starts a timer, the timer switches it off. It sees the World already updated, its
    /// timer comes back to it alone, a redelivered event never reaches it, and `replace`
    /// cancels what it left armed.
    struct HallLight {
        pending: Option<TimerId>,
    }

    impl Rule for HallLight {
        fn id(&self) -> &str {
            "r-hall"
        }
        fn handle(&mut self, input: &Input, world: &World, ctx: &mut Ctx) {
            match input {
                Input::Event { addr: 1, prop, .. } if prop == "motion" => {
                    assert!(world.last_event(1, "motion").is_some(), "the World first");
                    ctx.set(2, "power-relay", Value::Bool(true));
                    if let Some(id) = self.pending.take() {
                        ctx.cancel(id);
                    }
                    self.pending = Some(ctx.timer(300_000));
                }
                Input::Timer { id } => {
                    assert_eq!(Some(*id), self.pending.take());
                    ctx.set(2, "power-relay", Value::Bool(false));
                }
                _ => {}
            }
        }
    }

    fn motion(counter: u32) -> Input {
        Input::Event {
            addr: 1,
            prop: "motion".into(),
            value: Value::Bool(true),
            count: 1,
            counter,
            ts: 0,
            rx_ms: 0,
        }
    }

    fn relay(value: bool) -> Output {
        Output::Set {
            addr: 2,
            prop: "power-relay".into(),
            value: Value::Bool(value),
            rule: "r-hall".into(),
        }
    }

    #[test]
    fn a_rust_rule_drives_the_engine() {
        let mut e = Engine::new(vec![Box::new(HallLight { pending: None })]);
        let t0 = TimerId(0);
        let t1 = TimerId(1);
        assert_eq!(
            e.handle(motion(7)),
            [
                relay(true),
                Output::StartTimer {
                    id: t0,
                    after_ms: 300_000
                }
            ]
        );
        assert_eq!(e.handle(motion(7)), [], "a redelivery is dropped");
        assert_eq!(
            e.handle(motion(8)),
            [
                relay(true),
                Output::CancelTimer { id: t0 },
                Output::StartTimer {
                    id: t1,
                    after_ms: 300_000
                }
            ]
        );
        assert_eq!(
            e.handle(Input::Timer { id: t0 }),
            [],
            "a cancelled timer is nobody's"
        );
        assert_eq!(e.handle(Input::Timer { id: t1 }), [relay(false)]);
        e.handle(motion(9));
        assert_eq!(e.replace(Vec::new()), [Output::CancelTimer { id: TimerId(2) }]);
    }

    /// The data round-trips through its JSON form (`rules.json`), addresses as the MQTT API
    /// writes them; a data rule is accepted by the engine and, for now, does nothing.
    #[test]
    fn rule_data_round_trips_and_runs() {
        let json = r#"{
            "id": "r-0000beef", "name": "Too warm", "enabled": true,
            "when": {"kind": "crosses", "prop": {"addr": "0x0000cd34", "prop": "temperature/climate"},
                     "edge": "above", "value": 26.0, "hysteresis": 0.5},
            "then": [{"kind": "set", "prop": {"addr": "0x0000ab12", "prop": "power-relay"},
                      "value": {"kind": "toggle"}},
                     {"kind": "notify", "title": "{node.name}", "body": "{value} {unit}"}],
            "cooldown_ms": 1800000
        }"#;
        let spec: RuleSpec = serde_json::from_str(json).unwrap();
        assert_eq!(spec.retrigger, Retrigger::Restart, "the default");
        assert!(matches!(
            spec.when,
            Trigger::Crosses {
                edge: Edge::Above,
                ref prop,
                ..
            } if *prop == PropRef { addr: 0xcd34, prop: "temperature/climate".into() }
        ));
        assert!(matches!(
            spec.then[0],
            Action::Set {
                value: SetValue::Toggle,
                ..
            }
        ));
        let text = serde_json::to_string(&spec).unwrap();
        assert!(text.contains(r#""addr":"0x0000cd34""#), "{text}");
        assert_eq!(serde_json::from_str::<RuleSpec>(&text).unwrap(), spec);

        let mut e = Engine::new(vec![Box::new(DataRule::new(spec))]);
        let reading = Input::State {
            addr: 0xcd34,
            prop: "temperature/climate".into(),
            value: Value::Number(27.0),
            ts: 0,
            retained: false,
        };
        assert_eq!(e.handle(reading), []);
        assert_eq!(
            e.world().state(0xcd34, "temperature/climate").map(|s| &s.value),
            Some(&Value::Number(27.0))
        );
    }
}
