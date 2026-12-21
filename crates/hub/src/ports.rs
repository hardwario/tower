//! The serial ports the app is working on, and the supervisor's nudge.
//!
//! A port the app is working on is **claimed** for the time of the action, so the supervisor
//! does not probe it meanwhile (a dongle being flashed would read as a mute device); the port
//! the gateway holds is never touched (its engine cannot let it go yet, T43). After a flash the
//! supervisor is **nudged**: a dongle it refused (other firmware, another schema) waits for the
//! USB ports to change, and a re-flashed dongle does not change them.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The ports the app is working on, and the supervisor's nudge.
#[derive(Default)]
pub(crate) struct Ports {
    claimed: Mutex<HashSet<String>>,
    nudge: AtomicBool,
}

impl Ports {
    /// Claim `port` for one action; `None` while another holds it.
    pub(crate) fn claim(&self, port: &str) -> Option<Claim<'_>> {
        let mut claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
        claimed.insert(port.to_string()).then(|| Claim {
            ports: self,
            port: port.to_string(),
        })
    }

    pub(crate) fn is_claimed(&self, port: &str) -> bool {
        self.claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(port)
    }

    /// Ask the supervisor to try again now (a dongle it refused was flashed).
    pub(crate) fn nudge(&self) {
        self.nudge.store(true, Ordering::Relaxed);
    }

    /// Whether a nudge came (taken).
    pub(crate) fn take_nudge(&self) -> bool {
        self.nudge.swap(false, Ordering::Relaxed)
    }
}

/// A port claimed until dropped.
pub(crate) struct Claim<'a> {
    ports: &'a Ports,
    port: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.ports
            .claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_claimed_once_and_freed() {
        let ports = Ports::default();
        let claim = ports.claim("/dev/a").unwrap();
        assert!(ports.is_claimed("/dev/a"));
        assert!(ports.claim("/dev/a").is_none());
        assert!(ports.claim("/dev/b").is_some());
        drop(claim);
        assert!(!ports.is_claimed("/dev/a"));
        assert!(!ports.take_nudge());
        ports.nudge();
        assert!(ports.take_nudge());
        assert!(!ports.take_nudge());
    }
}
