//! In place of `firmware/src/rt/crashlog.rs`: the world hears of a crash itself, and fails the test.

pub struct Crash {
    pub kind: Kind,
}

#[derive(Clone, Copy)]
pub struct Kind;

impl Kind {
    pub fn as_str(self) -> &'static str {
        ""
    }
}

impl Crash {
    pub fn message(&self) -> &str {
        ""
    }
}

pub fn take() -> Option<Crash> {
    None
}

pub fn last() -> Option<Crash> {
    None
}

pub fn record_wedge() {}

pub fn retract_wedge() {}
