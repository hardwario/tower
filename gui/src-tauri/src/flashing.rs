//! The flashes under way, which the app does not leave behind: a board whose flash is cut off has no firmware
//! until it is flashed again.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// The longest the exit waits: a flash takes about 15 seconds, or fails.
pub const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Flashing {
    now: Mutex<Now>,
    ended: Condvar,
}

#[derive(Default)]
struct Now {
    flashes: usize,
    /// The user closed the window meanwhile.
    closing: bool,
}

impl Flashing {
    /// Run a flash. `close` is called after the last one when the user closed the window meanwhile.
    pub fn run<T>(&self, flash: impl FnOnce() -> T, close: impl FnOnce()) -> T {
        self.now().flashes += 1;
        // Counted down also when the flash panics, or the app would never close again.
        let counted = Counted(self);
        let answer = flash();
        drop(counted);
        let now = self.now();
        if now.closing && now.flashes == 0 {
            drop(now);
            close();
        }
        answer
    }

    /// The user closes the window: whether it may close now. If not, the last flash closes it.
    pub fn may_close(&self) -> bool {
        let mut now = self.now();
        now.closing = now.flashes > 0;
        !now.closing
    }

    /// The process ends whatever the app says (Cmd+Q, a logout): wait for the flashes.
    pub fn wait(&self, patience: Duration) {
        let waited = (self.ended).wait_timeout_while(self.now(), patience, |now| now.flashes > 0);
        if waited.is_ok_and(|(_, timeout)| timeout.timed_out()) {
            tracing::warn!("the app ends in the middle of a flash");
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Counted<'a>(&'a Flashing);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.now().flashes -= 1;
        self.0.ended.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Instant;

    use super::*;

    #[test]
    fn the_window_closes_after_the_last_flash() {
        let flashing = Flashing::default();
        assert!(flashing.may_close());
        let closed = Cell::new(0);
        let close = || closed.set(closed.get() + 1);
        flashing.run(
            || {
                flashing.run(|| assert!(!flashing.may_close()), close);
                assert_eq!(closed.get(), 0, "another flash is under way");
            },
            close,
        );
        assert_eq!(closed.get(), 1);
    }

    #[test]
    fn a_flash_nobody_closed_the_window_during_leaves_it_open() {
        Flashing::default().run(|| (), || panic!("closed"));
    }

    #[test]
    fn the_exit_waits_for_the_flash_but_not_for_ever() {
        let flashing = Flashing::default();
        flashing.wait(PATIENCE);
        std::thread::scope(|s| {
            let (begun, wait) = std::sync::mpsc::channel();
            let flash = &flashing;
            s.spawn(move || {
                flash.run(
                    || {
                        begun.send(Instant::now()).unwrap();
                        std::thread::sleep(Duration::from_millis(100));
                    },
                    || (),
                )
            });
            let begun = wait.recv().unwrap();
            flashing.wait(Duration::from_millis(1));
            flashing.wait(PATIENCE);
            assert!(begun.elapsed() >= Duration::from_millis(100));
        });
    }
}
