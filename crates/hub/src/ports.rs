//! The serial ports the app is working on, and the supervisor's nudge.
//!
//! A port the app is working on is **claimed** for the time of the [`Action`], the supervisor's
//! start of the gateway among them, so no two of them open it at once (a dongle being flashed would
//! read as a mute device); a port a running gateway holds is refused before that, by the gateway's
//! state. After a flash the supervisor is **nudged**: a dongle it refused (other firmware, another
//! schema) waits for the USB ports to change, and a re-flashed dongle does not change them.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tower_host::mgmt::BOOT_ANSWER;

/// How long an action waits for its port: the Devices page may just be asking the board what it
/// runs.
pub(crate) const WAIT_FOR_PORT: Duration = BOOT_ANSWER.saturating_add(Duration::from_secs(1));

/// What the app does on a port it claimed. Its text completes "the app is ...".
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// The Devices page asks what the board runs.
    Describe,
    /// A dongle chosen as the gateway's is asked whether it can be.
    CheckGateway,
    /// The supervisor starts the gateway.
    StartGateway,
    Reset,
    /// The image's name.
    Flash(String),
    PairByCable,
}

impl Action {
    /// Whether it ends within seconds, so that another action waits for it.
    fn is_brief(&self) -> bool {
        match self {
            Self::Describe | Self::CheckGateway | Self::StartGateway | Self::Reset => true,
            Self::Flash(_) | Self::PairByCable => false,
        }
    }
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Describe => f.write_str("describing it"),
            Self::CheckGateway => f.write_str("checking it as the gateway"),
            Self::StartGateway => f.write_str("starting the gateway"),
            Self::Reset => f.write_str("resetting it"),
            Self::Flash(image) => write!(f, "flashing {image}"),
            Self::PairByCable => f.write_str("pairing it by cable"),
        }
    }
}

/// The action that holds a port, and since when (`flashing blinky since 15:54:54`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    action: Action,
    since: String,
}

impl Held {
    pub(crate) fn is_brief(&self) -> bool {
        self.action.is_brief()
    }
}

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} since {}", self.action, self.since)
    }
}

/// The ports the app is working on (by [`port_key`]), and the supervisor's nudge.
#[derive(Default)]
pub(crate) struct Ports {
    claimed: Mutex<HashMap<String, Held>>,
    nudge: AtomicBool,
}

impl Ports {
    fn claimed(&self) -> std::sync::MutexGuard<'_, HashMap<String, Held>> {
        self.claimed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Claim `port` for one action; while another one holds it, that one.
    pub(crate) fn claim(&self, port: &str, action: Action) -> Result<Claim<'_>, Held> {
        let key = port_key(port);
        let mut claimed = self.claimed();
        if let Some(held) = claimed.get(&key) {
            return Err(held.clone());
        }
        let since = chrono::Local::now().format("%H:%M:%S").to_string();
        claimed.insert(key.clone(), Held { action, since });
        Ok(Claim { ports: self, key })
    }

    /// [`claim`](Self::claim), giving a brief action on `port` up to `wait` to end. One that takes
    /// long (a flash) is not waited for.
    pub(crate) fn claim_within(&self, port: &str, action: Action, wait: Duration) -> Result<Claim<'_>, Held> {
        let until = Instant::now() + wait;
        loop {
            match self.claim(port, action.clone()) {
                Err(held) if held.is_brief() && Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                claimed => return claimed,
            }
        }
    }

    /// Whether a node is being paired by its cable, on any port.
    pub(crate) fn pairing_by_cable(&self) -> bool {
        self.claimed()
            .values()
            .any(|held| held.action == Action::PairByCable)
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
        self.ports.claimed().remove(&self.key);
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

    fn flash() -> Action {
        Action::Flash("blinky".into())
    }

    #[test]
    fn an_action_waits_for_a_brief_one_before_it() {
        let ports = Ports::default();
        let describing = ports.claim("/dev/a", Action::Describe).unwrap();
        let short = Duration::from_millis(100);
        let held = ports.claim_within("/dev/a", flash(), short).err().unwrap();
        assert!(held.to_string().starts_with("describing it since"), "{held}");
        std::thread::scope(|s| {
            let waiting = s.spawn(|| {
                ports
                    .claim_within("/dev/a", flash(), Duration::from_secs(10))
                    .is_ok()
            });
            std::thread::sleep(short);
            drop(describing);
            assert!(waiting.join().unwrap());
        });
    }

    #[test]
    fn an_action_does_not_wait_for_a_flash() {
        let ports = Ports::default();
        let _flashing = ports.claim("/dev/a", flash()).unwrap();
        let asked = Instant::now();
        let long = Duration::from_secs(10);
        assert!(ports.claim_within("/dev/a", Action::CheckGateway, long).is_err());
        assert!(asked.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_port_is_claimed_once_and_freed() {
        let ports = Ports::default();
        let claim = ports.claim("/dev/a", flash()).unwrap();
        let held = ports.claim("/dev/a", Action::Reset).err().unwrap();
        assert!(held.to_string().starts_with("flashing blinky since "), "{held}");
        assert!(!ports.pairing_by_cable());
        let pairing = ports.claim("/dev/b", Action::PairByCable);
        assert!(pairing.is_ok() && ports.pairing_by_cable());
        drop(pairing);
        assert!(!ports.pairing_by_cable());
        drop(claim);
        assert!(ports.claim("/dev/a", Action::Reset).is_ok());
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
        let _claim = ports.claim("/dev/cu.usbserial-1", flash()).unwrap();
        assert!(ports.claim("/dev/tty.usbserial-1", Action::Reset).is_err());
    }
}
