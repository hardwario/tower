//! A flash that the app does not leave behind: a board whose flash is cut off has no firmware until it is
//! flashed again. Who asked for it does not matter, this window or an assistant; the service knows of them
//! all.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The longest the exit waits: a flash takes about a minute, and two where the USB bridge's latency timer
/// cannot be set (docs/flasher.md), or fails.
pub const PATIENCE: Duration = Duration::from_secs(180);

const LOOK_EVERY: Duration = Duration::from_millis(100);

/// The user closed the window during a flash: it closes after it.
#[derive(Default)]
pub struct CloseAfter(AtomicBool);

impl CloseAfter {
    /// The user asks for it. Whether it is the first time: then somebody has to [`wait`](Self::wait).
    pub fn ask(&self) -> bool {
        !self.0.swap(true, Ordering::Relaxed)
    }

    /// The flash failed: the user sees that, and decides again.
    pub fn call_off(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    /// Wait for the end of the flash. Whether the window closes now.
    pub fn wait(&self, flashing: impl Fn() -> bool) -> bool {
        wait(flashing, Duration::MAX);
        // Who asked for the flash hears of its end about now, and may call it off.
        std::thread::sleep(LOOK_EVERY);
        self.0.swap(false, Ordering::Relaxed)
    }
}

/// Wait while `flashing`, for `patience` at most. Whether the flash ended.
pub fn wait(flashing: impl Fn() -> bool, patience: Duration) -> bool {
    let begun = Instant::now();
    while flashing() {
        if begun.elapsed() >= patience {
            return false;
        }
        std::thread::sleep(LOOK_EVERY);
    }
    true
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// Under way for the first `looks` looks.
    fn flash(looks: usize) -> impl Fn() -> bool {
        let seen = AtomicUsize::new(0);
        move || seen.fetch_add(1, Ordering::Relaxed) < looks
    }

    #[test]
    fn the_window_closes_after_the_flash_unless_it_failed() {
        let close = CloseAfter::default();
        assert!(close.ask());
        assert!(!close.ask(), "asked twice, it closes once");
        assert!(close.wait(flash(2)));
        assert!(close.ask());
        close.call_off();
        assert!(!close.wait(flash(0)));
    }

    #[test]
    fn the_exit_waits_for_the_flash_but_not_for_ever() {
        assert!(wait(flash(2), PATIENCE));
        assert!(!wait(|| true, Duration::from_millis(1)));
    }
}
