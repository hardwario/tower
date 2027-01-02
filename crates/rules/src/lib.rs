//! The rules of TOWER Playground, "when, only if, then": what one is ([`Rule`], the data the app edits and
//! keeps in `rules.json`) and what it does ([`Engine`]). No I/O and no clock: what the nodes say and what
//! time it is go in ([`Input`]), what is to be done comes out ([`Output`]), and whoever runs it (the hub)
//! does it. What a rule cannot say is a flow in Node-RED (docs/decisions.md, D46).
//!
//! - **A rule looks at what changes while it runs.** A value the broker had kept says how things stand and
//!   starts nothing, as does the first value of a property: an app that starts in a warm room does not say
//!   that it became warm.
//! - **Time is told** ([`Input::Tick`], about once a second), and is the only one there is: a wait that ended
//!   while the computer slept goes on at the first tick after it, and a time of day that passed in its
//!   sleep is made up for only within [`LATE`].
//! - **A rule is done once at a time.** Started again while it waits, it begins from the start.

mod engine;
mod spec;

pub use engine::{Clock, Ended, Engine, Input, LATE, Output};
pub use spec::{
    Action, Comparison, Condition, Days, NewValue, Op, PropRef, Rule, RuleId, TimeOfDay, Trigger, Value,
};
