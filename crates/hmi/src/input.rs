//! Button gesture recognition: debounce, click, double click, hold, auto-repeat and chords
//! (several buttons pressed together), as a pure state machine.
//!
//! The driver samples the raw state of its buttons as a bit mask (bit `n` set = button `n` down)
//! and feeds it to [`Recognizer::update`] with the current time, whenever an input edge wakes
//! it, every scan interval while [`Recognizer::needs_polling`] says buttons are down, and at
//! [`Recognizer::next_deadline`]. Between gestures the recognizer needs nothing, so a driver with
//! an edge interrupt sleeps until the next press.
//!
//! The rules, per *session* (from the first press until every button is up again):
//!
//! 1. **Press** / **Release** for each button as its debounced state changes.
//! 2. **Hold**, at most once per session: when the buttons down have been held for
//!    [`Config::hold_ms`] without another one joining. It reports the buttons down at that moment,
//!    so holding two together is a chord hold.
//! 3. **Repeat**, with [`Config::repeat_ms`] set: after the Hold, every `repeat_ms` while the same
//!    buttons stay down (scrolling a value).
//! 4. **Click**, when the session ends without a Hold and lasted at most [`Config::click_ms`]. It
//!    reports every button pressed during the session: a quick press of two together is a chord
//!    click.
//! 5. **DoubleClick**, with [`Config::double_click_ms`] set: a second click of the same buttons
//!    within that time replaces the two Clicks. Each Click is then held back until that time has
//!    passed without a second one, so only enable it where it is used.

/// A debounced button event: `buttons` is the mask of the buttons involved (one bit for a single
/// button, several for a chord).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonEvent {
    pub buttons: u8,
    pub kind: Kind,
}

/// What happened (see the [module docs](self) for the rules).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Press,
    Release,
    Click,
    DoubleClick,
    Hold,
    Repeat,
}

impl core::fmt::Display for Kind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Kind::Press => "press",
            Kind::Release => "release",
            Kind::Click => "click",
            Kind::DoubleClick => "double click",
            Kind::Hold => "hold",
            Kind::Repeat => "repeat",
        })
    }
}

/// Recognizer timing, in milliseconds.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// A change must be stable this long to count.
    pub debounce_ms: u32,
    /// Longest session that still ends in a Click.
    pub click_ms: u32,
    /// Hold time before a Hold.
    pub hold_ms: u32,
    /// Repeat period after a Hold (`None`: no repeats).
    pub repeat_ms: Option<u32>,
    /// Window for a second click to make a DoubleClick (`None`: no double clicks, no delay).
    pub double_click_ms: Option<u32>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            debounce_ms: 20,
            click_ms: 500,
            hold_ms: 800,
            repeat_ms: None,
            double_click_ms: None,
        }
    }
}

/// The recognizer (see the [module docs](self)).
pub struct Recognizer {
    cfg: Config,
    /// Debounced state.
    stable: u8,
    /// Last raw sample, and since when it differs from `stable`.
    raw: u8,
    raw_since: u64,
    /// Every button pressed in this session.
    session: u8,
    session_start: u64,
    /// When the set of buttons down last grew (the hold timer).
    grew_at: u64,
    hold_fired: bool,
    hold_mask: u8,
    next_repeat: u64,
    /// A click held back for a possible double click: its buttons and deadline, and whether the
    /// current session is the second press of it.
    pending: Option<(u8, u64)>,
}

impl Recognizer {
    pub const fn new(cfg: Config) -> Self {
        Self {
            cfg,
            stable: 0,
            raw: 0,
            raw_since: 0,
            session: 0,
            session_start: 0,
            grew_at: 0,
            hold_fired: false,
            hold_mask: 0,
            next_repeat: 0,
            pending: None,
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The debounced mask of the buttons down.
    pub fn pressed(&self) -> u8 {
        self.stable
    }

    /// Whether the driver must keep sampling at its scan interval: buttons are down, or a change
    /// is settling. When `false`, only an input edge or [`next_deadline`](Self::next_deadline)
    /// can produce an event.
    pub fn needs_polling(&self) -> bool {
        self.stable != 0 || self.raw != self.stable
    }

    /// Whether only a release or one more button can produce the next event: buttons are down,
    /// their Hold has fired and no Repeat follows. A driver may then poll slowly, and sleep on a
    /// release edge, instead of sampling at its scan interval for as long as a button stays down.
    pub fn waiting_for_release(&self) -> bool {
        self.stable != 0
            && self.raw == self.stable
            && self.hold_fired
            && self.cfg.repeat_ms.is_none()
            && self.pending.is_none()
    }

    /// When a button last went down (of those that are down now, the latest).
    pub fn last_press(&self) -> u64 {
        self.grew_at
    }

    /// When [`update`](Self::update) must run again even if no input changes (a debounce
    /// settling, a Hold, a Repeat, a held-back Click), or `None`.
    pub fn next_deadline(&self) -> Option<u64> {
        let mut d: Option<u64> = None;
        let mut at = |t: u64| d = Some(d.map_or(t, |v: u64| v.min(t)));
        if self.raw != self.stable {
            at(self.raw_since + self.cfg.debounce_ms as u64);
        }
        if self.stable != 0 && !self.hold_fired {
            at(self.grew_at + self.cfg.hold_ms as u64);
        }
        if self.hold_fired
            && self.cfg.repeat_ms.is_some()
            && self.stable == self.hold_mask
            && self.stable != 0
        {
            at(self.next_repeat);
        }
        // While its second press is down, the release or the hold decides, not the window.
        if let Some((_, t)) = self.pending
            && self.stable == 0
        {
            at(t);
        }
        d
    }

    /// Feed the raw button mask sampled at `now` (milliseconds, monotonic); events go to `emit`.
    pub fn update(&mut self, now: u64, raw: u8, emit: &mut impl FnMut(ButtonEvent)) {
        if raw != self.raw {
            self.raw = raw;
            self.raw_since = now;
        }
        if self.raw != self.stable && now.saturating_sub(self.raw_since) >= self.cfg.debounce_ms as u64 {
            self.transition(now, self.raw, emit);
        }
        self.timers(now, emit);
    }

    fn transition(&mut self, now: u64, new: u8, emit: &mut impl FnMut(ButtonEvent)) {
        let old = self.stable;
        self.stable = new;
        let ev = |buttons, kind| ButtonEvent { buttons, kind };
        if old == 0 {
            // A new session.
            self.session = 0;
            self.session_start = now;
            self.hold_fired = false;
        }
        // A held-back click is final once a button that was not in it is pressed.
        if let Some((m, _)) = self.pending
            && new & !m != 0
        {
            emit(ev(m, Kind::Click));
            self.pending = None;
        }
        for bit in (0..8).map(|b| 1u8 << b) {
            if new & bit != 0 && old & bit == 0 {
                emit(ev(bit, Kind::Press));
            }
        }
        for bit in (0..8).map(|b| 1u8 << b) {
            if old & bit != 0 && new & bit == 0 {
                emit(ev(bit, Kind::Release));
            }
        }
        if new & !old != 0 {
            self.session |= new;
            self.grew_at = now;
        }
        if new == 0 {
            // Session over.
            let short = now - self.session_start <= self.cfg.click_ms as u64;
            if !self.hold_fired && short {
                match (self.cfg.double_click_ms, self.pending.take()) {
                    (Some(_), Some((m, _))) if m == self.session => emit(ev(m, Kind::DoubleClick)),
                    (Some(window), before) => {
                        // Only some of its buttons were pressed again: a click of its own.
                        if let Some((m, _)) = before {
                            emit(ev(m, Kind::Click));
                        }
                        self.pending = Some((self.session, now + window as u64));
                    }
                    (None, _) => emit(ev(self.session, Kind::Click)),
                }
            } else if let Some((m, _)) = self.pending.take() {
                // The second press was not a click: the first one stands on its own.
                emit(ev(m, Kind::Click));
            }
        }
    }

    fn timers(&mut self, now: u64, emit: &mut impl FnMut(ButtonEvent)) {
        if self.stable != 0 && !self.hold_fired && now >= self.grew_at + self.cfg.hold_ms as u64 {
            if let Some((m, _)) = self.pending.take() {
                emit(ButtonEvent {
                    buttons: m,
                    kind: Kind::Click,
                });
            }
            self.hold_fired = true;
            self.hold_mask = self.stable;
            emit(ButtonEvent {
                buttons: self.stable,
                kind: Kind::Hold,
            });
            if let Some(r) = self.cfg.repeat_ms {
                self.next_repeat = now + r as u64;
            }
        }
        if let Some(r) = self.cfg.repeat_ms
            && self.hold_fired
            && self.stable != 0
            && self.stable == self.hold_mask
            && now >= self.next_repeat
        {
            emit(ButtonEvent {
                buttons: self.stable,
                kind: Kind::Repeat,
            });
            self.next_repeat = now + r as u64;
        }
        if let Some((m, t)) = self.pending
            && now >= t
            && self.stable == 0
        {
            emit(ButtonEvent {
                buttons: m,
                kind: Kind::Click,
            });
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const L: u8 = 1;
    const R: u8 = 2;

    /// Drive the recognizer with a raw-mask timeline sampled every 5 ms up to `end`.
    fn run(cfg: Config, timeline: &[(u64, u8)], end: u64) -> Vec<(u64, u8, Kind)> {
        let mut r = Recognizer::new(cfg);
        let mut out = Vec::new();
        let mut t = 0;
        while t <= end {
            let raw = timeline
                .iter()
                .rev()
                .find(|(at, _)| *at <= t)
                .map_or(0, |(_, m)| *m);
            r.update(t, raw, &mut |e| out.push((t, e.buttons, e.kind)));
            t += 5;
        }
        out
    }

    fn kinds(ev: &[(u64, u8, Kind)]) -> Vec<(u8, Kind)> {
        ev.iter().map(|e| (e.1, e.2)).collect()
    }

    #[test]
    fn click() {
        let ev = run(Config::default(), &[(0, L), (100, 0)], 1000);
        assert_eq!(
            kinds(&ev),
            [(L, Kind::Press), (L, Kind::Release), (L, Kind::Click)]
        );
        assert_eq!(ev[0].0, 20); // debounced
    }

    #[test]
    fn bounce_is_ignored() {
        let ev = run(
            Config::default(),
            &[(0, L), (5, 0), (10, L), (15, 0), (300, 0)],
            400,
        );
        assert!(ev.is_empty());
    }

    #[test]
    fn hold_then_no_click() {
        let ev = run(Config::default(), &[(0, R), (1500, 0)], 2000);
        assert_eq!(
            kinds(&ev),
            [(R, Kind::Press), (R, Kind::Hold), (R, Kind::Release)]
        );
        assert_eq!(ev[1].0, 820);
    }

    #[test]
    fn repeat_after_hold() {
        let cfg = Config {
            repeat_ms: Some(200),
            ..Config::default()
        };
        let ev = run(cfg, &[(0, L), (1300, 0)], 1500);
        let k = kinds(&ev);
        assert_eq!(k[1], (L, Kind::Hold));
        assert_eq!(k.iter().filter(|e| e.1 == Kind::Repeat).count(), 2); // 1020, 1220
    }

    #[test]
    fn chord_click_and_hold() {
        let ev = run(Config::default(), &[(0, L), (60, L | R), (200, R), (230, 0)], 800);
        assert_eq!(
            kinds(&ev),
            [
                (L, Kind::Press),
                (R, Kind::Press),
                (L, Kind::Release),
                (R, Kind::Release),
                (L | R, Kind::Click)
            ]
        );
        let ev = run(Config::default(), &[(0, L), (60, L | R), (1500, 0)], 1600);
        assert_eq!(kinds(&ev)[2], (L | R, Kind::Hold));
        assert_eq!(ev[2].0, 80 + 800); // the hold timer restarts when R joins
    }

    #[test]
    fn double_click() {
        let cfg = Config {
            double_click_ms: Some(300),
            ..Config::default()
        };
        let ev = run(cfg, &[(0, L), (80, 0), (200, L), (280, 0)], 1000);
        assert_eq!(kinds(&ev).last(), Some(&(L, Kind::DoubleClick)));
        assert!(!kinds(&ev).contains(&(L, Kind::Click)));
        // A single click is delivered once the window has passed.
        let ev = run(cfg, &[(0, L), (80, 0)], 1000);
        assert_eq!(ev.last().map(|e| (e.0, e.1, e.2)), Some((400, L, Kind::Click)));
        // A click of another button flushes the held-back one first.
        let ev = run(cfg, &[(0, L), (80, 0), (150, R), (230, 0)], 1000);
        let k = kinds(&ev);
        assert!(k.contains(&(L, Kind::Click)) && k.contains(&(R, Kind::Click)));
    }

    /// A driver may sleep until an input edge or `next_deadline` instead of sampling all the time:
    /// both see the same events at the same times, whatever the buttons do.
    #[test]
    fn sleeping_until_the_deadline_misses_nothing() {
        let mut rng = 1u32;
        let mut random = move |below: u32| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            u64::from(rng % below)
        };
        for round in 0..400 {
            let cfg = Config {
                repeat_ms: (round & 1 != 0).then_some(150),
                double_click_ms: (round & 2 != 0).then_some(250),
                ..Config::default()
            };
            // Up to a dozen edges on three buttons, from bounces to long holds.
            let mut edges = Vec::new();
            let mut at = 0;
            for _ in 0..3 + random(10) {
                at += [1, 12, 60, 220, 1100][random(5) as usize] + random(40);
                edges.push((at, random(8) as u8));
            }
            edges.push((at + 100, 0));
            let end = at + 2000;
            let raw = |t| {
                let last = edges.iter().rev().find(|(at, _)| *at <= t);
                last.map_or(0, |(_, m)| *m)
            };

            let (mut polled, mut slept) = (Vec::new(), Vec::new());
            let mut r = Recognizer::new(cfg);
            for t in 0..=end {
                r.update(t, raw(t), &mut |e| polled.push((t, e.buttons, e.kind)));
            }
            let mut r = Recognizer::new(cfg);
            let mut t = 0;
            while t <= end {
                r.update(t, raw(t), &mut |e| slept.push((t, e.buttons, e.kind)));
                assert_eq!(r.pressed() != 0 || raw(t) != r.pressed(), r.needs_polling());
                if r.waiting_for_release() {
                    assert_eq!(r.next_deadline(), None, "only a release can come next");
                }
                let edge = edges.iter().map(|(at, _)| *at).find(|at| *at > t);
                let next = [edge, r.next_deadline()].into_iter().flatten().min();
                let Some(next) = next else { break };
                assert!(next > t, "a deadline in the past at {t}: {edges:?}");
                t = next;
            }
            assert_eq!(polled, slept, "{cfg:?} {edges:?}");
            assert_eq!(r.pressed(), 0);
        }
    }

    /// A press that lasts exactly `click_ms` is a click, a longer one is nothing (until the hold).
    #[test]
    fn a_long_press_is_neither_a_click_nor_a_hold() {
        let cfg = Config {
            click_ms: 300,
            ..Config::default()
        };
        let last = |ms| kinds(&run(cfg, &[(0, L), (ms, 0)], 1500)).last().copied();
        assert_eq!(last(300), Some((L, Kind::Click)));
        assert_eq!(last(305), Some((L, Kind::Release)));
        // The buttons of the whole press count, also the one let go first.
        let ev = run(cfg, &[(0, L | R), (60, R), (120, R | 4), (180, 0)], 800);
        assert_eq!(kinds(&ev).last(), Some(&(L | R | 4, Kind::Click)));
    }

    /// The second press of a double click held too long: the first one was a click of its own.
    #[test]
    fn a_click_then_a_hold_are_both() {
        let cfg = Config {
            double_click_ms: Some(300),
            ..Config::default()
        };
        let ev = run(cfg, &[(0, L), (80, 0), (200, L), (1500, 0)], 2500);
        assert_eq!(
            kinds(&ev)[2..],
            [
                (L, Kind::Press),
                (L, Kind::Click),
                (L, Kind::Hold),
                (L, Kind::Release)
            ]
        );
        assert_eq!(ev[3].0, 220 + 800, "decided by the hold");
    }

    /// The hold counts from the last button that joined; one let go does not start it anew.
    #[test]
    fn a_release_does_not_restart_the_hold() {
        let ev = run(
            Config::default(),
            &[(0, L), (300, L | R), (700, L), (2000, 0)],
            2500,
        );
        let holds: Vec<_> = ev.iter().filter(|e| e.2 == Kind::Hold).collect();
        assert_eq!(holds, [&(320 + 800, L, Kind::Hold)]);
    }

    /// Every click is told, whatever the presses around it: two buttons are pressed a moment apart,
    /// so the second session looks like a click of the first button until the other one joins.
    #[test]
    fn no_click_is_lost_to_a_chord() {
        let cfg = Config {
            double_click_ms: Some(300),
            ..Config::default()
        };
        let clicks = |timeline: &[(u64, u8)]| {
            let mut ev = kinds(&run(cfg, timeline, 3000));
            ev.retain(|(_, k)| matches!(k, Kind::Click | Kind::DoubleClick));
            ev
        };
        let both = L | R;
        assert_eq!(
            clicks(&[(0, L), (80, 0), (200, L), (240, both), (300, 0)]),
            [(L, Kind::Click), (both, Kind::Click)]
        );
        assert_eq!(
            clicks(&[(0, both), (80, 0), (200, L), (300, 0)]),
            [(both, Kind::Click), (L, Kind::Click)]
        );
        // A chord twice, its buttons never quite together.
        assert_eq!(
            clicks(&[
                (0, L),
                (40, both),
                (90, R),
                (130, 0),
                (250, R),
                (290, both),
                (350, 0)
            ]),
            [(both, Kind::DoubleClick)]
        );
    }

    #[test]
    fn events_by_name() {
        use Kind::*;
        let names = [Press, Release, Click, DoubleClick, Hold, Repeat].map(|k| std::format!("{k}"));
        assert_eq!(
            names,
            ["press", "release", "click", "double click", "hold", "repeat"]
        );
    }

    /// A second button pressed long after the first one's Hold has its Press, so a driver that
    /// slowed down has to look for it, too.
    #[test]
    fn a_button_joins_one_that_is_held() {
        let mut r = Recognizer::new(Config::default());
        let mut events = std::vec::Vec::new();
        for (t, raw) in [(0, L), (20, L), (820, L), (3000, L | R), (3020, L | R)] {
            r.update(t, raw, &mut |e| events.push(e.kind));
        }
        assert_eq!(events, [Kind::Press, Kind::Hold, Kind::Press]);
        assert_eq!(r.last_press(), 3020);
    }

    #[test]
    fn deadlines_and_polling() {
        let mut r = Recognizer::new(Config::default());
        assert!(!r.needs_polling() && r.next_deadline().is_none());
        r.update(0, L, &mut |_| {});
        assert!(r.needs_polling());
        assert_eq!(r.next_deadline(), Some(20));
        r.update(20, L, &mut |_| {});
        assert_eq!(r.next_deadline(), Some(820)); // hold
        assert!(!r.waiting_for_release());
        r.update(820, L, &mut |_| {});
        assert!(r.waiting_for_release()); // held past the Hold
        assert_eq!(r.last_press(), 20);
        r.update(900, 0, &mut |_| {});
        r.update(920, 0, &mut |_| {});
        assert!(!r.needs_polling() && r.next_deadline().is_none() && !r.waiting_for_release());
    }
}
