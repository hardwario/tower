//! The serial ports the app is working on, and the supervisor's nudge.
//!
//! A port the app is working on is **claimed** for the time of the action, so the supervisor
//! does not probe it meanwhile (a dongle being flashed would read as a mute device); the port
//! the gateway holds is never touched (its engine cannot let it go yet, T43). After a flash the
//! supervisor is **nudged**: a dongle it refused (other firmware, another schema) waits for the
//! USB ports to change, and a re-flashed dongle does not change them.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The ports the app is working on (by [`port_key`], with what it does there and since when), and
/// the supervisor's nudge.
#[derive(Default)]
pub(crate) struct Ports {
    claimed: Mutex<HashMap<String, String>>,
    nudge: AtomicBool,
}

impl Ports {
    /// Claim `port` for one action, `what` it is (`flashing radio_button`); while another action
    /// holds it, what that one is and since when.
    pub(crate) fn claim(&self, port: &str, what: &str) -> Result<Claim<'_>, String> {
        let key = port_key(port);
        let mut claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(held) = claimed.get(&key) {
            return Err(held.clone());
        }
        let since = chrono::Local::now().format("%H:%M:%S");
        claimed.insert(key.clone(), format!("{what} since {since}"));
        Ok(Claim { ports: self, key })
    }

    /// [`claim`](Self::claim), giving another action on `port` up to `wait` to end.
    pub(crate) fn claim_within(&self, port: &str, what: &str, wait: Duration) -> Result<Claim<'_>, String> {
        let until = Instant::now() + wait;
        loop {
            match self.claim(port, what) {
                Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                claimed => return claimed,
            }
        }
    }

    /// What the action holding `port` does and since when, if one holds it.
    pub(crate) fn held(&self, port: &str) -> Option<String> {
        self.claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&port_key(port))
            .cloned()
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
    key: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.ports
            .claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// One name per serial device, for telling whether two names are the same port: a link resolved
/// (Linux's `/dev/serial/by-id/...`), and macOS's dial-in twin `/dev/tty.X` taken as its
/// `/dev/cu.X`, which the ports are listed by.
pub(crate) fn port_key(port: &str) -> String {
    let resolved = std::fs::canonicalize(port)
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| port.to_string());
    match resolved.strip_prefix("/dev/tty.") {
        Some(rest) => format!("/dev/cu.{rest}"),
        None => resolved,
    }
}

/// Whether `a` and `b` name the same serial device.
pub(crate) fn same_port(a: &str, b: &str) -> bool {
    a == b || port_key(a) == port_key(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_waits_for_the_one_before_it() {
        let ports = Ports::default();
        let describing = ports.claim("/dev/a", "describing it").unwrap();
        let short = Duration::from_millis(100);
        let held = ports
            .claim_within("/dev/a", "flashing blinky", short)
            .err()
            .unwrap();
        assert!(held.starts_with("describing it since"), "{held}");
        std::thread::scope(|s| {
            let flash = s.spawn(|| {
                let wait = Duration::from_secs(10);
                ports.claim_within("/dev/a", "flashing blinky", wait).is_ok()
            });
            std::thread::sleep(short);
            drop(describing);
            assert!(flash.join().unwrap());
        });
    }

    #[test]
    fn a_port_is_claimed_once_and_freed() {
        let ports = Ports::default();
        let claim = ports.claim("/dev/a", "flashing blinky").unwrap();
        assert!(
            ports
                .held("/dev/a")
                .unwrap()
                .starts_with("flashing blinky since ")
        );
        let held = ports.claim("/dev/a", "resetting").err().unwrap();
        assert!(held.starts_with("flashing blinky since "), "{held}");
        assert!(ports.claim("/dev/b", "resetting").is_ok());
        drop(claim);
        assert_eq!(ports.held("/dev/a"), None);
        assert!(!ports.take_nudge());
        ports.nudge();
        assert!(ports.take_nudge());
        assert!(!ports.take_nudge());
    }

    #[test]
    fn a_port_is_known_by_either_name() {
        assert!(same_port("/dev/tty.usbserial-14330", "/dev/cu.usbserial-14330"));
        assert!(!same_port("/dev/cu.usbserial-14330", "/dev/cu.usbserial-14120"));
        assert_eq!(port_key("/dev/ttyUSB0"), "/dev/ttyUSB0");
        assert_eq!(port_key("COM3"), "COM3");
        let ports = Ports::default();
        let _claim = ports.claim("/dev/cu.usbserial-1", "flashing blinky").unwrap();
        assert!(ports.held("/dev/tty.usbserial-1").is_some());
        assert!(ports.claim("/dev/tty.usbserial-1", "resetting").is_err());
    }
}
