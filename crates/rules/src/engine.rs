//! What the rules do: [`Engine`].

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde::Serialize;

use crate::spec::{
    Action, Comparison, Condition, Days, NewValue, Op, PropRef, Rule, RuleId, TimeOfDay, Trigger, Value,
};

/// How late a rule for a time of day may start, when the computer slept over it.
pub const LATE: Duration = Duration::from_secs(300);

/// A time of day that comes again sooner than this is the same one: the hour that the end of summer time
/// repeats, or a clock that was set back.
const SAME_DAY: Duration = Duration::from_secs(12 * 3600);

/// How long what a node says may still be older than what it was asked for.
const SETTLES: Duration = Duration::from_secs(5);

/// What time it is where the user is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    /// Since 1970, in milliseconds.
    pub unix_ms: u64,
    /// 0: Monday.
    pub weekday: u8,
    /// Seconds since midnight.
    pub second: u32,
}

impl Clock {
    /// Milliseconds since midnight.
    fn in_day(&self) -> u64 {
        u64::from(self.second) * 1000 + self.unix_ms % 1000
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A property's value. `retained`: the broker had kept it, so it says how things stand, and not that they
    /// changed.
    State {
        prop: PropRef,
        value: Value,
        retained: bool,
    },
    /// Something happened at a node. `counter` is that of its message, by which one that came twice is known.
    Event {
        prop: PropRef,
        value: Value,
        counter: u32,
    },
    /// Whether a node is lost: it has said nothing for too long.
    Lost { addr: u32, lost: bool },
    /// The node is not in the network any more.
    Removed { addr: u32 },
    /// The time, a few times a second.
    Tick(Clock),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// The rule's `when` came, and this is what it led to.
    Started { rule: RuleId, ended: Ended },
    Set {
        rule: RuleId,
        prop: PropRef,
        value: Value,
    },
    /// A value cannot be made of the present one, which is not known.
    NotSet { rule: RuleId, prop: PropRef },
    Notify {
        rule: RuleId,
        text: String,
        /// What the value that started the rule is now, for an empty text.
        value: Option<Value>,
    },
}

/// What became of a rule whose `when` came.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "ended", rename_all = "snake_case")]
pub enum Ended {
    /// It is done.
    Done,
    /// The condition with this place in the list does not hold.
    OnlyIf { condition: usize },
    /// It was done a moment ago (`pause_ms`).
    TooSoon,
}

/// The messages remembered per property, to know one that came twice.
const REMEMBERED: usize = 16;

/// How things stand, as far as the nodes said.
#[derive(Debug, Default)]
struct World {
    values: BTreeMap<PropRef, Value>,
    /// What a property was set to and when, until its node says what it is: two clicks before that are two
    /// steps up.
    asked: BTreeMap<PropRef, (Value, u64)>,
    lost: BTreeMap<u32, bool>,
    seen: BTreeMap<PropRef, VecDeque<u32>>,
}

impl World {
    /// Whether `is` holds; not when the value is not known.
    fn holds(&self, is: &Comparison) -> bool {
        self.values
            .get(&is.prop)
            .is_some_and(|value| compare(value, is.op, &is.value))
    }

    /// What `prop` is, or is about to be.
    fn soon(&self, prop: &PropRef) -> Option<&Value> {
        let asked = self.asked.get(prop).map(|(value, _)| value);
        asked.or_else(|| self.values.get(prop))
    }

    /// Whether the message `counter` about `prop` is new.
    fn is_new(&mut self, prop: &PropRef, counter: u32) -> bool {
        let seen = self.seen.entry(prop.clone()).or_default();
        if seen.contains(&counter) {
            return false;
        }
        if seen.len() == REMEMBERED {
            seen.pop_front();
        }
        seen.push_back(counter);
        true
    }
}

fn compare(value: &Value, op: Op, with: &Value) -> bool {
    match (op, value, with) {
        (Op::Is, a, b) => a == b,
        (Op::IsNot, a, b) => a != b,
        (Op::Above, Value::Number(a), Value::Number(b)) => a > b,
        (Op::Below, Value::Number(a), Value::Number(b)) => a < b,
        (Op::Above | Op::Below, ..) => false,
    }
}

/// A rule and where it is.
struct Running {
    rule: Rule,
    /// `Becomes`: whether it is so. `None`: no value yet.
    so: Option<bool>,
    /// `Becomes` with `for_ms`: since when it has been so, until the rule started for it.
    since: Option<u64>,
    /// `Event` with `times`: when they came. `Time`: when it came last.
    times: VecDeque<u64>,
    /// The next step, and when it is due.
    next: Option<(usize, u64)>,
    /// When it was last done.
    done: Option<u64>,
}

impl Running {
    /// `rule` in the place of this one. When only its name is another, what it does goes on.
    fn become_rule(self, rule: &Rule, world: &World) -> Self {
        let named = Rule {
            name: rule.name.clone(),
            ..self.rule.clone()
        };
        if named == *rule {
            Self { rule: named, ..self }
        } else {
            Self::new(rule.clone(), world)
        }
    }

    fn new(rule: Rule, world: &World) -> Self {
        let so = match &rule.when {
            Trigger::Becomes { is, .. } if world.values.contains_key(&is.prop) => Some(world.holds(is)),
            _ => None,
        };
        Self {
            rule,
            so,
            since: None,
            times: VecDeque::new(),
            next: None,
            done: None,
        }
    }

    /// Whether `input` is what the rule waits for. `changed`: it is a value that is another one than before.
    /// `now` is the last tick's time, `before` the tick before it.
    fn is_due(
        &mut self,
        input: &Input,
        changed: bool,
        world: &World,
        now: u64,
        before: Option<&Clock>,
    ) -> bool {
        match (&self.rule.when, input) {
            (
                Trigger::Event {
                    prop,
                    value,
                    times,
                    within_ms,
                },
                Input::Event {
                    prop: at,
                    value: what,
                    ..
                },
            ) if prop == at && value.as_ref().is_none_or(|v| v == what) => {
                self.times.push_back(now);
                while (self.times.front()).is_some_and(|t| *times > 1 && now - t > *within_ms) {
                    self.times.pop_front();
                }
                let enough = self.times.len() >= *times as usize;
                if enough {
                    self.times.clear();
                }
                enough
            }
            (
                Trigger::Becomes { is, slack, for_ms },
                Input::State {
                    prop: at,
                    value,
                    retained,
                },
            ) if is.prop == *at => {
                let was = self.so;
                // Once it is so, a number has to go back by the slack.
                let so = world.holds(is) || (was == Some(true) && within(value, is, *slack));
                self.so = Some(so);
                if !so {
                    self.since = None;
                } else if was == Some(false) && !retained {
                    self.since = Some(now);
                    return self.lasted(*for_ms, now);
                }
                false
            }
            (Trigger::Becomes { for_ms, .. }, Input::Tick(_)) => self.lasted(*for_ms, now),
            (Trigger::Changes { prop }, Input::State { prop: at, .. }) => changed && prop == at,
            (Trigger::Silent { addr }, Input::Lost { addr: at, lost: true }) => addr == at,
            (Trigger::Time { at, days }, Input::Tick(clock)) => {
                let came = before.is_some_and(|before| passed(*at, *days, clock, before))
                    && (self.times.back()).is_none_or(|last| now - last > SAME_DAY.as_millis() as u64);
                if came {
                    self.times = VecDeque::from([now]);
                }
                came
            }
            _ => false,
        }
    }

    /// The node `addr` is gone: what it said does not count any more.
    fn forget(&mut self, addr: u32) {
        let about = match &self.rule.when {
            Trigger::Event { prop, .. } | Trigger::Changes { prop } => Some(prop.addr),
            Trigger::Becomes { is, .. } => Some(is.prop.addr),
            Trigger::Silent { .. } | Trigger::Time { .. } => None,
        };
        if about == Some(addr) {
            self.so = None;
            self.since = None;
            self.times.clear();
        }
    }

    /// Whether it has been so for as long as the rule asks; it says so once.
    fn lasted(&mut self, for_ms: u64, now: u64) -> bool {
        let lasted = self.since.is_some_and(|since| now - since >= for_ms);
        if lasted {
            self.since = None;
        }
        lasted
    }

    /// Do it, if the conditions and the pause allow it.
    fn start(&mut self, world: &World, clock: Option<&Clock>, now: u64, out: &mut Vec<Output>) {
        let holds = |c: &Condition| match c {
            Condition::Value(is) => world.holds(is),
            Condition::Time { from, to, days } => {
                clock.is_some_and(|clock| between(*from, *to, *days, clock))
            }
        };
        let ended = if let Some(condition) = self.rule.only_if.iter().position(|c| !holds(c)) {
            Ended::OnlyIf { condition }
        } else if (self.done).is_some_and(|done| now - done < self.rule.pause_ms) {
            Ended::TooSoon
        } else {
            Ended::Done
        };
        out.push(Output::Started {
            rule: self.rule.id.clone(),
            ended,
        });
        if ended == Ended::Done {
            self.done = Some(now);
            self.go_on(0, world, now, out);
        }
    }

    /// Do the steps from `step` on, up to a wait.
    fn go_on(&mut self, step: usize, world: &World, now: u64, out: &mut Vec<Output>) {
        self.next = None;
        let rule = &self.rule.id;
        let about = match &self.rule.when {
            Trigger::Becomes { is, .. } => Some(&is.prop),
            Trigger::Changes { prop } => Some(prop),
            Trigger::Event { .. } | Trigger::Silent { .. } | Trigger::Time { .. } => None,
        };
        for (i, action) in self.rule.then.iter().enumerate().skip(step) {
            match action {
                Action::Wait { ms } => {
                    self.next = Some((i + 1, now.saturating_add(*ms)));
                    return;
                }
                Action::Notify { text } => out.push(Output::Notify {
                    rule: rule.clone(),
                    text: text.clone(),
                    value: about.and_then(|prop| world.values.get(prop)).cloned(),
                }),
                Action::Set { prop, to } => {
                    let value = match (to, world.soon(prop)) {
                        (NewValue::Value(value), _) => Some(value.clone()),
                        (NewValue::Toggle, Some(Value::Bool(on))) => Some(Value::Bool(!on)),
                        (NewValue::Add(n), Some(Value::Number(value))) => Some(Value::Number(value + n)),
                        _ => None,
                    };
                    let (rule, prop) = (rule.clone(), prop.clone());
                    out.push(match value {
                        Some(value) => Output::Set { rule, prop, value },
                        None => Output::NotSet { rule, prop },
                    });
                }
            }
        }
    }
}

/// Whether a number that was past the limit of `is` has not gone `slack` back yet.
fn within(value: &Value, is: &Comparison, slack: f64) -> bool {
    match (is.op, value, &is.value) {
        (Op::Above, Value::Number(value), Value::Number(limit)) => *value > limit - slack,
        (Op::Below, Value::Number(value), Value::Number(limit)) => *value < limit + slack,
        _ => false,
    }
}

const DAY: u32 = 24 * 3600;

/// The most that a clock on the wall leaves out at once (summer time, a journey to the east), in
/// milliseconds.
const MOST_LEFT_OUT: u64 = 3 * 3600 * 1000;

impl TimeOfDay {
    fn second(self) -> u32 {
        u32::from(self.hour) * 3600 + u32::from(self.minute) * 60
    }
}

/// The day on which something `ago` seconds before `clock` was.
fn day_of(clock: &Clock, ago: u32) -> u8 {
    if ago <= clock.second {
        clock.weekday
    } else {
        (clock.weekday + 6) % 7
    }
}

/// Whether the time `at` of an allowed day came after the tick `before`, and not too long ago. A time that
/// the beginning of summer time leaves out comes when the clock goes on.
fn passed(at: TimeOfDay, days: Days, clock: &Clock, before: &Clock) -> bool {
    const DAY_MS: u64 = DAY as u64 * 1000;
    let since = clock.unix_ms.saturating_sub(before.unix_ms);
    let left_out = (clock.in_day() + 2 * DAY_MS - before.in_day() - since % DAY_MS) % DAY_MS;
    // More is a clock that went back.
    let left_out = if left_out <= MOST_LEFT_OUT { left_out } else { 0 };
    let ago = (clock.in_day() + DAY_MS - u64::from(at.second()) * 1000) % DAY_MS;
    ago < since + left_out
        && ago <= LATE.as_millis() as u64 + left_out
        && days.has(day_of(clock, (ago / 1000) as u32))
}

fn between(from: TimeOfDay, to: TimeOfDay, days: Days, clock: &Clock) -> bool {
    let ago = (clock.second + DAY - from.second()) % DAY;
    let length = (to.second() + DAY - from.second()) % DAY;
    (length == 0 || ago < length) && days.has(day_of(clock, ago))
}

/// The rules at work. What comes in goes to all of them, with how things stand brought up to date first.
#[derive(Default)]
pub struct Engine {
    rules: Vec<Running>,
    world: World,
    clock: Option<Clock>,
    /// See [`Engine::network`].
    cut_off: bool,
}

impl Engine {
    /// Other rules in place of these (`rules.json` changed).
    pub fn set_rules(&mut self, rules: &[Rule]) {
        let mut old = std::mem::take(&mut self.rules);
        self.rules = (rules.iter())
            .map(|rule| match old.iter().position(|o| o.rule.id == rule.id) {
                Some(i) => old.swap_remove(i).become_rule(rule, &self.world),
                None => Running::new(rule.clone(), &self.world),
            })
            .collect();
    }

    /// Whether what a rule sets would reach the nodes now. While it would not, a rule that has begun waits
    /// with its next step: a light is not left on because the gateway was away when it should have gone off.
    pub fn network(&mut self, up: bool) {
        self.cut_off = !up;
    }

    /// What an [`Output::Set`] came to: `prop` was asked to be `value`, or (`None`) it will not be.
    pub fn asked(&mut self, prop: &PropRef, value: Option<Value>) {
        match value {
            Some(value) => drop(self.world.asked.insert(prop.clone(), (value, self.now()))),
            None => drop(self.world.asked.remove(prop)),
        }
    }

    fn now(&self) -> u64 {
        self.clock.map_or(0, |c| c.unix_ms)
    }

    pub fn handle(&mut self, input: &Input) -> Vec<Output> {
        let before = self.clock;
        let mut changed = false;
        match input {
            Input::State {
                prop,
                value,
                retained,
            } => {
                let old = self.world.values.insert(prop.clone(), value.clone());
                changed = !retained && old.is_some_and(|old| old != *value);
                let said = |(asked, at): &(Value, u64)| {
                    asked == value || self.now() - at > SETTLES.as_millis() as u64
                };
                if self.world.asked.get(prop).is_some_and(said) {
                    self.world.asked.remove(prop);
                }
            }
            Input::Event { prop, counter, .. } => {
                if !self.world.is_new(prop, *counter) {
                    return Vec::new();
                }
            }
            Input::Lost { addr, lost } => {
                // Like the first value of a property: a node that was lost before is no news.
                let was = self.world.lost.insert(*addr, *lost);
                if was != Some(false) {
                    return Vec::new();
                }
            }
            Input::Removed { addr } => {
                self.world.lost.remove(addr);
                self.world.values.retain(|p, _| p.addr != *addr);
                self.world.asked.retain(|p, _| p.addr != *addr);
                self.world.seen.retain(|p, _| p.addr != *addr);
                self.rules.iter_mut().for_each(|r| r.forget(*addr));
            }
            // A clock that was set back must not make the waits longer, nor a difference negative.
            Input::Tick(clock) => {
                if let Some(before) = before.filter(|before| clock.unix_ms < before.unix_ms) {
                    self.set_back(before.unix_ms - clock.unix_ms);
                }
                self.clock = Some(*clock);
            }
        }
        let now = self.now();
        let clock = self.clock.as_ref();
        let mut out = Vec::new();
        for running in &mut self.rules {
            if running.rule.enabled && running.is_due(input, changed, &self.world, now, before.as_ref()) {
                running.start(&self.world, clock, now, &mut out);
            } else if let Some((step, at)) = running.next
                && at <= now
                && !self.cut_off
            {
                running.go_on(step, &self.world, now, &mut out);
            }
        }
        out
    }

    /// Do a rule's steps now, whatever its `when` and `only_if` say, and even if it is turned off: the user
    /// wants to see it.
    pub fn run(&mut self, rule: &str) -> Vec<Output> {
        let mut out = Vec::new();
        let now = self.now();
        if let Some(running) = self.rules.iter_mut().find(|r| r.rule.id == rule) {
            running.done = Some(now);
            running.go_on(0, &self.world, now, &mut out);
        }
        out
    }

    /// The clock went back by `ms`: every time that is remembered goes with it.
    fn set_back(&mut self, ms: u64) {
        for (_, at) in self.world.asked.values_mut() {
            *at = at.saturating_sub(ms);
        }
        for r in &mut self.rules {
            let times = (r.times.iter_mut())
                .chain(&mut r.since)
                .chain(&mut r.done)
                .chain(r.next.as_mut().map(|(_, at)| at));
            for t in times {
                *t = t.saturating_sub(ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MINUTE: u64 = 60_000;
    /// Monday, 10:00:00.
    const START: Clock = Clock {
        unix_ms: 1_800_000_000_000,
        weekday: 0,
        second: 10 * 3600,
    };

    /// Rules at work, with a clock a test moves.
    struct Bench {
        engine: Engine,
        clock: Clock,
        counter: u32,
    }

    impl Bench {
        /// The rules are written as `rules.json` has them, without what is the same in all: the first is
        /// `r-0`.
        fn new(rules: serde_json::Value) -> Self {
            let mut bench = Self {
                engine: Engine::default(),
                clock: START,
                counter: 0,
            };
            bench.set_rules(rules);
            bench.after(0);
            bench
        }

        fn set_rules(&mut self, rules: serde_json::Value) {
            let rules = rules.as_array().unwrap().iter().enumerate().map(|(i, rule)| {
                let mut rule = rule.clone();
                rule["id"] = json!(format!("r-{i}"));
                let fields = rule.as_object_mut().unwrap();
                fields.entry("enabled").or_insert(json!(true));
                fields.entry("then").or_insert(json!([{ "kind": "notify" }]));
                serde_json::from_value(rule).unwrap()
            });
            self.engine.set_rules(&rules.collect::<Vec<Rule>>());
        }

        /// It is this weekday and time now.
        fn at(&mut self, weekday: u8, hour: u32, minute: u32, second: u32) {
            self.clock.weekday = weekday;
            self.clock.second = (hour * 60 + minute) * 60 + second;
        }

        /// The time passes, and a tick tells it.
        fn after(&mut self, ms: u64) -> Vec<String> {
            let second = u64::from(self.clock.second) + (self.clock.unix_ms % 1000 + ms) / 1000;
            self.clock.unix_ms += ms;
            self.clock.weekday = ((u64::from(self.clock.weekday) + second / u64::from(DAY)) % 7) as u8;
            self.clock.second = (second % u64::from(DAY)) as u32;
            self.say(&Input::Tick(self.clock))
        }

        fn value(&mut self, prop: &str, value: Value) -> Vec<String> {
            self.state(prop, value, false)
        }

        fn state(&mut self, prop: &str, value: Value, retained: bool) -> Vec<String> {
            let prop = prop_ref(prop);
            self.say(&Input::State {
                prop,
                value,
                retained,
            })
        }

        fn event(&mut self, prop: &str, value: Value) -> Vec<String> {
            self.counter += 1;
            let (prop, counter) = (prop_ref(prop), self.counter);
            self.say(&Input::Event { prop, value, counter })
        }

        /// What the engine wants to be done, short: `0 done`, `0 relay=true`, `0 tell`.
        fn say(&mut self, input: &Input) -> Vec<String> {
            self.engine.handle(input).iter().map(short).collect()
        }
    }

    fn prop_ref(prop: &str) -> PropRef {
        let (addr, prop) = (1, prop.to_string());
        PropRef { addr, prop }
    }

    fn short(output: &Output) -> String {
        let n = |rule: &str| rule.trim_start_matches("r-").to_string();
        match output {
            Output::Started { rule, ended } => match ended {
                Ended::Done => format!("{} done", n(rule)),
                Ended::OnlyIf { condition } => format!("{} not if {condition}", n(rule)),
                Ended::TooSoon => format!("{} too soon", n(rule)),
            },
            Output::Set { rule, prop, value } => {
                let value = serde_json::to_string(value).unwrap();
                format!("{} {}={value}", n(rule), prop.prop)
            }
            Output::NotSet { rule, prop } => format!("{} {}?", n(rule), prop.prop),
            Output::Notify { rule, .. } => format!("{} tell", n(rule)),
        }
    }

    fn number(n: f64) -> Value {
        Value::Number(n)
    }
    fn text(t: &str) -> Value {
        Value::Text(t.into())
    }
    const ON: Value = Value::Bool(true);
    const OFF: Value = Value::Bool(false);
    const NOTHING: [&str; 0] = [];
    const TOLD: [&str; 2] = ["0 done", "0 tell"];

    fn addr() -> serde_json::Value {
        json!("0x00000001")
    }

    #[test]
    fn a_light_goes_off_five_minutes_after_the_last_motion() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "motion", "value": null },
            "then": [
                { "kind": "set", "addr": addr(), "prop": "relay", "to": { "value": true } },
                { "kind": "wait", "ms": 5 * MINUTE },
                { "kind": "set", "addr": addr(), "prop": "relay", "to": { "value": false } },
            ],
        }]));
        assert_eq!(b.event("motion", number(1.0)), ["0 done", "0 relay=true"]);
        assert_eq!(b.after(4 * MINUTE), NOTHING);
        assert_eq!(b.event("motion", number(1.0)), ["0 done", "0 relay=true"]);
        assert_eq!(b.after(4 * MINUTE), NOTHING);
        assert_eq!(b.after(MINUTE), ["0 relay=false"]);
        assert_eq!(b.after(10 * MINUTE), NOTHING);
    }

    #[test]
    fn a_value_becomes_warm_once() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "becomes", "addr": addr(), "prop": "t", "op": "above", "value": 26, "slack": 0.5 },
        }]));
        // How things stood before is no news, nor is the first value.
        assert_eq!(b.state("t", number(27.0), true), NOTHING);
        assert_eq!(b.value("t", number(27.5)), NOTHING);
        assert_eq!(b.value("t", number(25.0)), NOTHING);
        assert_eq!(b.value("t", number(26.0)), NOTHING);
        assert_eq!(b.value("t", number(26.1)), TOLD);
        assert_eq!(b.value("t", number(25.6)), NOTHING);
        assert_eq!(
            b.value("t", number(26.4)),
            NOTHING,
            "it has not gone back by the slack"
        );
        assert_eq!(b.value("t", number(25.5)), NOTHING);
        assert_eq!(b.value("t", number(26.4)), TOLD);
        // A new connection to the broker brings the values again, another one among them.
        assert_eq!(b.value("t", number(20.0)), NOTHING);
        assert_eq!(b.state("t", number(30.0), true), NOTHING);
    }

    #[test]
    fn a_value_stays_so_for_a_while() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "becomes", "addr": addr(), "prop": "open", "op": "is", "value": true,
                      "for_ms": 10 * MINUTE },
        }]));
        b.value("open", OFF);
        assert_eq!(b.value("open", ON), NOTHING);
        assert_eq!(b.after(9 * MINUTE), NOTHING);
        assert_eq!(
            b.value("open", ON),
            NOTHING,
            "said again, it is as long as it was"
        );
        assert_eq!(b.after(MINUTE), TOLD);
        assert_eq!(b.after(60 * MINUTE), NOTHING, "once");
        b.value("open", OFF);
        b.value("open", ON);
        b.value("open", OFF);
        assert_eq!(b.after(60 * MINUTE), NOTHING);
    }

    #[test]
    fn a_value_changes() {
        let mut b = Bench::new(json!([{ "when": { "kind": "changes", "addr": addr(), "prop": "mode" } }]));
        assert_eq!(b.value("mode", text("auto")), NOTHING);
        assert_eq!(b.value("mode", text("auto")), NOTHING);
        assert_eq!(b.value("mode", text("off")), TOLD);
        assert_eq!(b.value("other", text("off")), NOTHING);
        assert_eq!(b.state("mode", text("auto"), true), NOTHING);
    }

    #[test]
    fn events_are_counted_and_known() {
        let mut b = Bench::new(json!([
            { "when": { "kind": "event", "addr": addr(), "prop": "button", "value": "hold" } },
            { "when": { "kind": "event", "addr": addr(), "prop": "button", "value": "click",
                        "times": 2, "within_ms": 1000 } },
        ]));
        assert_eq!(b.event("button", text("hold")), TOLD);
        // The broker may bring a message twice.
        b.counter -= 1;
        assert_eq!(b.event("button", text("hold")), NOTHING);
        assert_eq!(b.event("button", text("click")), NOTHING);
        b.after(1500);
        assert_eq!(b.event("button", text("click")), NOTHING);
        b.after(900);
        assert_eq!(b.event("button", text("click")), ["1 done", "1 tell"]);
        b.after(100);
        assert_eq!(
            b.event("button", text("click")),
            NOTHING,
            "two more make the next"
        );
    }

    #[test]
    fn a_node_falls_silent() {
        let mut b = Bench::new(json!([{ "when": { "kind": "silent", "addr": addr() } }]));
        let lost = |lost| Input::Lost { addr: 1, lost };
        assert_eq!(b.say(&lost(true)), NOTHING, "it was before");
        b.say(&lost(false));
        assert_eq!(b.say(&lost(true)), TOLD);
        assert_eq!(b.say(&lost(true)), NOTHING);
        b.say(&Input::Removed { addr: 1 });
        assert_eq!(
            b.say(&lost(true)),
            NOTHING,
            "paired again, it starts from nothing"
        );
    }

    #[test]
    fn a_time_of_day_comes() {
        // Monday and Tuesday, 10:30.
        let mut b = Bench::new(json!([{
            "when": { "kind": "time", "at": { "hour": 10, "minute": 30 }, "days": 0b11 },
        }]));
        assert_eq!(b.after(30 * MINUTE - 1000), NOTHING);
        assert_eq!(b.after(1000), TOLD);
        assert_eq!(b.after(1000), NOTHING);
        // The computer slept over it: a few minutes late is late, an hour is not at all.
        b.after(24 * 60 * MINUTE - 2000);
        assert_eq!(b.after(4 * MINUTE), TOLD);
        let mut b = Bench::new(json!([{
            "when": { "kind": "time", "at": { "hour": 10, "minute": 30 }, "days": Days::ALL },
        }]));
        assert_eq!(b.after(90 * MINUTE), NOTHING);
        // Tuesday's has come, Wednesday is no day of this one; its 23:59 is late on Thursday.
        let mut b = Bench::new(json!([{
            "when": { "kind": "time", "at": { "hour": 23, "minute": 59 }, "days": 0b100 },
        }]));
        b.after((2 * 24 * 60 + 13 * 60 + 58) * MINUTE);
        assert_eq!(b.clock.weekday, 2);
        assert_eq!(b.after(3 * MINUTE), TOLD, "on Thursday, for Wednesday");
    }

    #[test]
    fn conditions_hold_or_say_why_not() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "motion", "value": null },
            "only_if": [
                { "kind": "time", "from": { "hour": 22, "minute": 0 }, "to": { "hour": 6, "minute": 0 }, "days": 1 },
                { "kind": "value", "addr": addr(), "prop": "light", "op": "below", "value": 50 },
            ],
        }]));
        let motion = |b: &mut Bench| b.event("motion", number(1.0));
        assert_eq!(motion(&mut b), ["0 not if 0"]);
        b.after(13 * 60 * MINUTE);
        assert_eq!(motion(&mut b), ["0 not if 1"], "how light it is nobody said");
        b.value("light", number(10.0));
        assert_eq!(motion(&mut b), TOLD);
        // The night that began on Monday goes on until Tuesday morning.
        b.after(6 * 60 * MINUTE);
        assert_eq!(b.clock.weekday, 1);
        assert_eq!(motion(&mut b), TOLD);
        b.after(18 * 60 * MINUTE);
        assert_eq!(motion(&mut b), ["0 not if 0"], "Tuesday's night is not meant");
    }

    #[test]
    fn a_pause_keeps_a_rule_quiet() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "motion", "value": null },
            "pause_ms": 30 * MINUTE,
        }]));
        assert_eq!(b.event("motion", number(1.0)), TOLD);
        b.after(29 * MINUTE);
        assert_eq!(b.event("motion", number(1.0)), ["0 too soon"]);
        b.after(MINUTE);
        assert_eq!(b.event("motion", number(1.0)), TOLD);
    }

    #[test]
    fn a_value_is_made_of_the_present_one() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "button", "value": null },
            "then": [
                { "kind": "set", "addr": addr(), "prop": "relay", "to": "toggle" },
                { "kind": "set", "addr": addr(), "prop": "setpoint", "to": { "add": -0.5 } },
            ],
        }]));
        assert_eq!(
            b.event("button", text("click")),
            ["0 done", "0 relay?", "0 setpoint?"]
        );
        b.state("relay", ON, true);
        b.state("setpoint", number(21.0), true);
        assert_eq!(
            b.event("button", text("click")),
            ["0 done", "0 relay=false", "0 setpoint=20.5"]
        );
    }

    #[test]
    fn a_rule_that_did_not_change_goes_on() {
        let slow = json!({
            "when": { "kind": "event", "addr": addr(), "prop": "motion", "value": null },
            "then": [{ "kind": "wait", "ms": MINUTE }, { "kind": "notify" }],
        });
        let warm = |above: u32| json!({ "when": { "kind": "becomes", "addr": addr(), "prop": "t", "op": "above", "value": above } });
        let mut b = Bench::new(json!([slow, warm(26)]));
        b.value("t", number(25.0));
        b.event("motion", number(1.0));
        b.set_rules(json!([slow, warm(20)]));
        assert_eq!(b.after(MINUTE), ["0 tell"]);
        // The other one knows how things stand: it is warm already.
        assert_eq!(b.value("t", number(25.1)), NOTHING);
        b.value("t", number(19.0));
        assert_eq!(b.value("t", number(25.1)), ["1 done", "1 tell"]);
        // Turned off it ends, with what it waited for.
        b.event("motion", number(1.0));
        let mut off = slow.clone();
        off["enabled"] = json!(false);
        b.set_rules(json!([off]));
        assert_eq!(b.after(MINUTE), NOTHING);
        assert_eq!(b.event("motion", number(1.0)), NOTHING);
        // The user can still see what it does.
        assert_eq!(b.engine.run("r-0"), []);
        assert_eq!(b.after(MINUTE), ["0 tell"]);
        // Another name is no other rule.
        let mut named = slow.clone();
        named["name"] = json!("Another name");
        b.set_rules(json!([slow]));
        b.event("motion", number(1.0));
        b.set_rules(json!([named]));
        assert_eq!(b.after(MINUTE), ["0 tell"]);
    }

    #[test]
    fn a_time_of_day_comes_once_however_often_the_clock_is_told() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "time", "at": { "hour": 9, "minute": 0 }, "days": 127 },
        }]));
        b.at(0, 8, 59, 58);
        b.clock.unix_ms += 123;
        b.after(0);
        let told: Vec<String> = (0..40)
            .flat_map(|i| b.after(if i % 3 == 0 { 1 } else { 249 }))
            .collect();
        assert_eq!(told, TOLD);
    }

    #[test]
    fn summer_time_neither_leaves_a_rule_out_nor_does_it_twice() {
        const HOUR: u64 = 60 * MINUTE;
        let at = |hour: u8| json!({ "when": { "kind": "time", "at": { "hour": hour, "minute": 30 }, "days": 127 } });
        // In spring the clock goes from 2:00 to 3:00.
        let mut b = Bench::new(json!([at(2), at(3)]));
        b.at(6, 1, 59, 59);
        b.after(0);
        b.clock.second = 3 * 3600;
        b.clock.unix_ms += 1000;
        assert_eq!(b.after(0), TOLD);
        assert_eq!(b.after(1000), NOTHING);
        b.after(25 * MINUTE);
        assert_eq!(b.after(5 * MINUTE), ["1 done", "1 tell"]);
        // In autumn it goes from 3:00 back to 2:00.
        b.at(6, 2, 29, 59);
        b.clock.unix_ms += 20 * 24 * HOUR;
        b.after(0);
        assert_eq!(b.after(1000), TOLD);
        b.after(29 * MINUTE);
        b.clock.second = 2 * 3600;
        b.clock.unix_ms += MINUTE;
        assert_eq!(b.after(0), NOTHING);
        b.after(29 * MINUTE);
        assert_eq!(b.after(MINUTE), NOTHING);
        // The next day it is there again.
        b.after(23 * HOUR + 59 * MINUTE);
        assert_eq!(b.after(MINUTE), TOLD);
    }

    #[test]
    fn a_rule_that_has_begun_waits_for_the_network() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "motion", "value": null },
            "then": [
                { "kind": "set", "addr": addr(), "prop": "relay", "to": { "value": true } },
                { "kind": "wait", "ms": MINUTE },
                { "kind": "set", "addr": addr(), "prop": "relay", "to": { "value": false } },
            ],
        }]));
        assert_eq!(b.event("motion", number(1.0)), ["0 done", "0 relay=true"]);
        b.engine.network(false);
        assert_eq!(b.after(2 * MINUTE), NOTHING);
        b.engine.network(true);
        assert_eq!(b.after(250), ["0 relay=false"]);
        assert_eq!(b.after(MINUTE), NOTHING);
    }

    #[test]
    fn clicks_before_the_node_answers_add_up() {
        let more = json!([{ "kind": "set", "addr": addr(), "prop": "setpoint", "to": { "add": 0.5 } }]);
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "button", "value": null },
            "then": more,
        }]));
        let setpoint = prop_ref("setpoint");
        b.state("setpoint", number(21.0), true);
        b.after(0);
        let click = |b: &mut Bench| b.event("button", text("click")).pop().unwrap();
        for to in [21.5, 22.0] {
            assert_eq!(click(&mut b), format!("0 setpoint={to:?}"));
            b.engine.asked(&setpoint, Some(number(to)));
        }
        // What it says meanwhile is older than what it was asked for; later it is how things are.
        b.value("setpoint", number(21.5));
        assert_eq!(click(&mut b), "0 setpoint=22.5");
        b.after(6000);
        b.value("setpoint", number(18.0));
        assert_eq!(click(&mut b), "0 setpoint=18.5");
        // A set that failed is not counted.
        b.engine.asked(&setpoint, Some(number(18.5)));
        b.engine.asked(&setpoint, None);
        assert_eq!(click(&mut b), "0 setpoint=18.5");
    }

    #[test]
    fn a_node_that_was_removed_begins_anew() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "becomes", "addr": addr(), "prop": "t", "op": "above", "value": 26 },
        }]));
        b.value("t", number(25.0));
        b.say(&Input::Removed { addr: 1 });
        // It is warm when it comes back: how things stand, no news.
        assert_eq!(b.value("t", number(27.0)), NOTHING);
        b.value("t", number(25.0));
        assert_eq!(b.value("t", number(27.0)), TOLD);
    }

    #[test]
    fn a_clock_that_goes_back_leaves_the_waits_as_long_as_they_are() {
        let mut b = Bench::new(json!([{
            "when": { "kind": "event", "addr": addr(), "prop": "motion", "value": null },
            "then": [{ "kind": "wait", "ms": MINUTE }, { "kind": "notify" }],
            "pause_ms": MINUTE,
        }]));
        b.event("motion", number(1.0));
        b.clock.unix_ms -= 1_000_000;
        assert_eq!(b.after(0), NOTHING);
        assert_eq!(b.event("motion", number(1.0)), ["0 too soon"]);
        assert_eq!(b.after(MINUTE), ["0 tell"]);
    }

    /// What `rules.json` and the window hold.
    #[test]
    fn a_rule_is_written_as_json() {
        let json = json!({
            "id": "r-0000beef",
            "name": "Too warm",
            "enabled": true,
            "when": { "kind": "becomes", "addr": "0x0000cd34", "prop": "temperature/climate", "op": "above",
                      "value": 26.0, "slack": 0.5, "for_ms": 300_000 },
            "only_if": [{ "kind": "time", "from": { "hour": 8, "minute": 0 }, "to": { "hour": 20, "minute": 0 },
                          "days": 31 }],
            "then": [
                { "kind": "set", "addr": "0x0000ab12", "prop": "power-relay", "to": "toggle" },
                { "kind": "set", "addr": "0x0000ab12", "prop": "mode", "to": { "value": "auto" } },
                { "kind": "wait", "ms": 60_000 },
                { "kind": "notify", "text": "Open a window" },
            ],
            "pause_ms": 1_800_000,
        });
        let rule: Rule = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rule).unwrap(), json);
        let wrong = json!({ "enabled": true, "when": { "kind": "silent", "addr": "kitchen" }, "then": [] });
        assert!(serde_json::from_value::<Rule>(wrong).is_err());
    }
}
