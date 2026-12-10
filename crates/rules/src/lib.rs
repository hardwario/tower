//! The rules engine of TOWER's host side, sans-IO: property changes, events, node records and
//! timers go in ([`Input`]), actions come out ([`Output`]), and whoever runs it (the hub of
//! TOWER Playground, or a headless runner) carries them out: MQTT sets, notifications,
//! webhooks, the timers themselves.
//!
//! Two kinds of rule implement [`Rule`]: [`DataRule`], built from a [`RuleSpec`] (the data the
//! app edits and keeps in `rules.json`), and any rule written in Rust, pushed into the same list
//! by whoever builds the binary.
//!
//! **Determinism and sleep.** The engine never reads a clock: [`Input::Tick`] (1 Hz, from the
//! runner's wall clock) is its only time, and its timers are ids the runner arms on that same
//! clock. After the computer wakes from sleep, every timer whose due passed fires on the first
//! tick, in due order, with the real `now`; schedules skip what lies beyond their grace.
//!
//! **Status (T37): a skeleton.** The data, the engine's plumbing (the [`World`], timers routed to
//! the rule that armed them, event de-duplication, [`Engine::replace`]) and the [`Rule`] trait
//! are here; a [`DataRule`] does not act yet. Its semantics and their tests come with phase 5
//! (gui/TASKS.md, GT6; the design: docs/architecture.md, *The rules engine*).

mod engine;
mod spec;

pub use engine::{
    Clock, Ctx, DataRule, Engine, EventSample, Input, Level, LocalTime, NodeRecord, Output, Rule, Sample,
    TimerId, World,
};
pub use spec::{
    Action, Cmp, Condition, Count, Edge, Method, PropRef, Retrigger, RuleId, RuleSpec, SetValue, StateCond,
    TimeOfDay, Trigger, Value, WebhookSpec,
};
