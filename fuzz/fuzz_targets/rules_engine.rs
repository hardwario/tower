//! `rules_engine`: the rules of TOWER Playground (`crates/rules`).
//!
//! The input is a few rules about two nodes, and what then happens: values, events, nodes lost and removed,
//! and the time, which goes on by a tick or by days, is set back, and has a summer. Two engines get all of
//! it; the second is given the same rules again now and then, which changes nothing.
//!
//! * A rule starts once for one input at the most, and not when it is turned off.
//! * It is done again after its pause at the earliest.
//! * A rule for a time of day starts when that time of an allowed day goes by, and only then: once a day.
//! * A rule for a value starts only while the value is so, or still within its slack.
//! * What is set follows from the rule and from what the node said, or was asked for just before.
//! * A rule is the same after a way through `rules.json`.
#![no_main]

use std::collections::BTreeMap;

use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use tower_rules::{
    Action, Clock, Comparison, Condition, Days, Ended, Engine, Input, NewValue, Op, Output, PropRef, Rule,
    TimeOfDay, Trigger, Value,
};

const MAX_RULES: usize = 4;
const MAX_STEPS: usize = 200;
const SECOND: u64 = 1000;
const HOUR: u64 = 3600 * SECOND;
const DAY: u64 = 24 * HOUR;
/// Friday, 2027-01-15, 08:00 UTC.
const START: u64 = 1_800_000_000_000;

/// Few properties and few values, so that rules and inputs meet.
fn prop(u: &mut Unstructured<'_>) -> arbitrary::Result<PropRef> {
    Ok(PropRef {
        addr: u.int_in_range(1..=2)?,
        prop: u.choose(&["temperature", "relay", "mode"])?.to_string(),
    })
}

/// A value of the kind that the property has.
fn value(u: &mut Unstructured<'_>, of: &PropRef) -> arbitrary::Result<Value> {
    Ok(match of.prop.as_str() {
        "temperature" => Value::Number(f64::from(u.int_in_range(-4i8..=4)?) / 2.0),
        "relay" => Value::Bool(u.arbitrary()?),
        _ => Value::Text(u.choose(&["a", "b"])?.to_string()),
    })
}

/// A time that is short, or one that only an edited file has.
fn ms(u: &mut Unstructured<'_>) -> arbitrary::Result<u64> {
    Ok(match u.int_in_range(0..=7)? {
        0 => u64::MAX,
        1 => u.arbitrary()?,
        2 => 0,
        _ => u.int_in_range(0..=600)? * SECOND / 2,
    })
}

fn comparison(u: &mut Unstructured<'_>) -> arbitrary::Result<Comparison> {
    let prop = prop(u)?;
    Ok(Comparison {
        value: value(u, &prop)?,
        op: *u.choose(&[Op::Is, Op::IsNot, Op::Above, Op::Below])?,
        prop,
    })
}

fn time(u: &mut Unstructured<'_>) -> arbitrary::Result<TimeOfDay> {
    Ok(TimeOfDay {
        hour: u.int_in_range(0..=23)?,
        minute: *u.choose(&[0, 1, 30, 59])?,
    })
}

fn days(u: &mut Unstructured<'_>) -> arbitrary::Result<Days> {
    Ok(if u.ratio(2, 3)? { Days::ALL } else { Days(u.arbitrary()?) })
}

fn trigger(u: &mut Unstructured<'_>) -> arbitrary::Result<Trigger> {
    Ok(match u.int_in_range(0..=5)? {
        0 => {
            let prop = prop(u)?;
            Trigger::Event {
                value: if u.arbitrary()? { Some(value(u, &prop)?) } else { None },
                prop,
                times: u.int_in_range(0..=3)?,
                within_ms: ms(u)?,
            }
        }
        1 | 2 => Trigger::Becomes {
            is: comparison(u)?,
            slack: f64::from(u.int_in_range(0u8..=3)?) / 2.0,
            for_ms: ms(u)?,
        },
        3 => Trigger::Changes { prop: prop(u)? },
        4 => Trigger::Silent {
            addr: u.int_in_range(1..=2)?,
        },
        _ => Trigger::Time {
            at: time(u)?,
            days: days(u)?,
        },
    })
}

fn rule(u: &mut Unstructured<'_>, id: usize) -> arbitrary::Result<Rule> {
    let mut only_if = Vec::new();
    for _ in 0..u.int_in_range(0..=2)? {
        only_if.push(if u.arbitrary()? {
            Condition::Value(comparison(u)?)
        } else {
            Condition::Time {
                from: time(u)?,
                to: time(u)?,
                days: days(u)?,
            }
        });
    }
    let mut then = Vec::new();
    for _ in 0..u.int_in_range(0..=4)? {
        then.push(match u.int_in_range(0..=3)? {
            0 => Action::Wait { ms: ms(u)? },
            1 => Action::Notify { text: String::new() },
            _ => {
                let prop = prop(u)?;
                let to = match u.int_in_range(0..=2)? {
                    0 => NewValue::Value(value(u, &prop)?),
                    1 => NewValue::Toggle,
                    _ => NewValue::Add(0.5),
                };
                Action::Set { prop, to }
            }
        });
    }
    Ok(Rule {
        id: format!("r-{id:08x}"),
        name: String::new(),
        enabled: u.ratio(7, 8)?,
        when: trigger(u)?,
        only_if,
        then,
        pause_ms: if u.arbitrary()? { 0 } else { ms(u)? },
    })
}

/// The time, and how far the clock on the wall is from it.
struct Wall {
    unix_ms: u64,
    ahead: u64,
}

impl Wall {
    fn clock(&self) -> Clock {
        let wall = self.unix_ms + self.ahead;
        Clock {
            unix_ms: self.unix_ms,
            // 1970 began on a Thursday.
            weekday: ((wall / DAY + 3) % 7) as u8,
            second: (wall % DAY / SECOND) as u32,
        }
    }
}

/// How often the time `at` of an allowed day is in what follows `from`, up to `to` (on the wall).
fn went_by(at: TimeOfDay, allowed: Days, from: u64, to: u64) -> usize {
    let in_day = (u64::from(at.hour) * 60 + u64::from(at.minute)) * 60 * SECOND;
    (from / DAY..=to / DAY)
        .filter(|day| allowed.has(((day + 3) % 7) as u8))
        .map(|day| day * DAY + in_day)
        .filter(|moment| *moment > from && *moment <= to)
        .count()
}

/// What is known about the nodes, kept apart from the engine.
#[derive(Default)]
struct World {
    values: BTreeMap<PropRef, Value>,
    asked: BTreeMap<PropRef, (Value, u64)>,
}

fn run(u: &mut Unstructured<'_>) -> arbitrary::Result<()> {
    let mut rules = Vec::new();
    for id in 0..u.int_in_range(1..=MAX_RULES)? {
        rules.push(rule(u, id)?);
    }
    let text = serde_json::to_string(&rules).unwrap();
    assert_eq!(serde_json::from_str::<Vec<Rule>>(&text).unwrap(), rules, "{text}");

    let (mut engine, mut again) = (Engine::default(), Engine::default());
    engine.set_rules(&rules);
    again.set_rules(&rules);
    let mut world = World::default();
    let mut wall = Wall {
        unix_ms: START + u.int_in_range(0..=6)? * DAY,
        ahead: HOUR,
    };
    let mut ticked = false;
    // When each rule was done last, and when each that waits for a time of day started last.
    let mut done: BTreeMap<String, u64> = BTreeMap::new();
    let mut came: BTreeMap<String, u64> = BTreeMap::new();

    for _ in 0..MAX_STEPS {
        if u.is_empty() {
            break;
        }
        let was = wall.unix_ms + wall.ahead;
        // Whether the clock went on as a clock does, by less than what a computer may sleep over a rule.
        let mut steady = false;
        let input = match u.int_in_range(0..=11)? {
            0 | 1 => {
                let prop = prop(u)?;
                Input::State {
                    value: value(u, &prop)?,
                    prop,
                    retained: u.ratio(1, 8)?,
                }
            }
            2 => {
                let prop = prop(u)?;
                Input::Event {
                    value: value(u, &prop)?,
                    prop,
                    counter: u.arbitrary::<u8>()?.into(),
                }
            }
            3 => Input::Lost {
                addr: u.int_in_range(1..=2)?,
                lost: u.arbitrary()?,
            },
            4 => Input::Removed {
                addr: u.int_in_range(1..=2)?,
            },
            5 => {
                again.set_rules(&rules);
                continue;
            }
            6 => {
                // What the service does with an `Output::Set`, or the user.
                let prop = prop(u)?;
                let to = if u.arbitrary()? { Some(value(u, &prop)?) } else { None };
                engine.asked(&prop, to.clone());
                again.asked(&prop, to.clone());
                match to {
                    Some(to) => world.asked.insert(prop, (to, if ticked { wall.unix_ms } else { 0 })),
                    None => world.asked.remove(&prop),
                };
                continue;
            }
            7 => {
                match u.int_in_range(0..=2)? {
                    0 => {
                        let back = (u.int_in_range(1..=48 * 60)? * 60 * SECOND).min(wall.unix_ms - START / 2);
                        wall.unix_ms -= back;
                        if ticked {
                            let asked = world.asked.values_mut().map(|(_, at)| at);
                            for at in done.values_mut().chain(came.values_mut()).chain(asked) {
                                *at = at.saturating_sub(back);
                            }
                        }
                    }
                    1 => wall.ahead = if wall.ahead == HOUR { 2 * HOUR } else { HOUR },
                    _ => wall.unix_ms += u.int_in_range(0..=72 * 60)? * 60 * SECOND,
                }
                Input::Tick(wall.clock())
            }
            _ => {
                wall.unix_ms += u.int_in_range(1..=1200)? * 250;
                steady = ticked;
                Input::Tick(wall.clock())
            }
        };
        match &input {
            Input::Tick(_) => ticked = true,
            Input::State { prop, value, .. } => {
                world.values.insert(prop.clone(), value.clone());
                let now = if ticked { wall.unix_ms } else { 0 };
                if world.asked.get(prop).is_some_and(|(to, at)| to == value || now - at > 5 * SECOND) {
                    world.asked.remove(prop);
                }
            }
            Input::Removed { addr } => {
                world.values.retain(|p, _| p.addr != *addr);
                world.asked.retain(|p, _| p.addr != *addr);
            }
            _ => {}
        }
        let now = if ticked { wall.unix_ms } else { 0 };
        let out = engine.handle(&input);
        assert_eq!(out, again.handle(&input), "the same rules given again changed something");

        for rule in &rules {
            let mut started = None;
            for o in &out {
                match o {
                    Output::Started { rule: id, ended } if *id == rule.id => {
                        assert!(started.replace(*ended).is_none(), "started twice for one input");
                    }
                    Output::Set { rule: id, prop, value } if *id == rule.id => {
                        let soon = world.asked.get(prop).map(|(to, _)| to).or_else(|| world.values.get(prop));
                        let made = rule.then.iter().any(|action| match action {
                            Action::Set { prop: p, to } if p == prop => match (to, soon) {
                                (NewValue::Value(to), _) => to == value,
                                (NewValue::Toggle, Some(Value::Bool(on))) => *value == Value::Bool(!on),
                                (NewValue::Add(n), Some(Value::Number(is))) => *value == Value::Number(is + n),
                                _ => false,
                            },
                            _ => false,
                        });
                        assert!(made, "{prop:?} set to {value:?} by {rule:?}, and is {soon:?}");
                    }
                    _ => {}
                }
            }
            let by = |o: &Output| match o {
                Output::Started { rule: id, .. }
                | Output::Set { rule: id, .. }
                | Output::NotSet { rule: id, .. }
                | Output::Notify { rule: id, .. } => *id == rule.id,
            };
            assert!(rule.enabled || !out.iter().any(by), "a rule that is turned off did something");
            if started == Some(Ended::Done) {
                if let Some(last) = done.insert(rule.id.clone(), now) {
                    assert!(now - last >= rule.pause_ms, "done again within its pause");
                }
            }
            match &rule.when {
                Trigger::Time { at, days } if rule.enabled => {
                    // After the clock was set back the same time comes again, and is not another day.
                    let again = came.get(&rule.id).is_some_and(|last| now - last <= 12 * HOUR);
                    assert!(started.is_none() || !again, "the same time twice in a day");
                    if steady && !again {
                        let is = wall.unix_ms + wall.ahead;
                        let due = went_by(*at, *days, was, is) > 0;
                        assert_eq!(started.is_some(), due, "{at:?} {days:?} {was} to {is}");
                    }
                    if started.is_some() {
                        came.insert(rule.id.clone(), now);
                    }
                }
                Trigger::Becomes { is, slack, .. } if started.is_some() => {
                    let so = match (is.op, world.values.get(&is.prop), &is.value) {
                        (Op::Is, Some(a), b) => a == b,
                        (Op::IsNot, Some(a), b) => a != b,
                        (Op::Above, Some(Value::Number(a)), Value::Number(b)) => *a > b - slack,
                        (Op::Below, Some(Value::Number(a)), Value::Number(b)) => *a < b + slack,
                        _ => false,
                    };
                    assert!(so, "started, and it is not so: {:?}", world.values.get(&is.prop));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    let _ = run(&mut Unstructured::new(data));
});
