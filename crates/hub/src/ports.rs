//! The serial ports the app is working on, and the supervisor's nudge.
//!
//! A port the app is working on is **claimed** for the time of the [`Action`], the supervisor's
//! start of the gateway among them, so no two of them open it at once (a dongle being flashed would
//! read as a mute device); a port a running gateway holds is refused before that, by the gateway's
//! state. An open console gives its port up to whoever wants it. After a flash the supervisor is **nudged**: a dongle it refused (other firmware, another
//! schema) waits for the USB ports to change, and a re-flashed dongle does not change them.
//!
//! The running gateway's dongle has a console all the same, which the gateway **shares** here.
//!
//! A Core Module r1 is another USB device while it is flashed, its bootloader: it is **followed** there, and
//! stays the board it was.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tower_host::mgmt::BOOT_ANSWER;
use tower_mqtt::bridge::Consoles;
use tower_mqtt::serial::Tapped;

use crate::devices::Device;

/// How long an action waits for its port: the Devices page may just be asking the board what it
/// runs.
pub(crate) const WAIT_FOR_PORT: Duration = BOOT_ANSWER.saturating_add(Duration::from_secs(1));

/// How long an open console may take to give its port up, whatever the action is ready to wait for.
const CONSOLE_YIELDS: Duration = Duration::from_secs(2);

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
    /// The open console, which gives the port up to any other action.
    Console,
}

impl Action {
    /// The name the window has words for (`console.aside.<code>`).
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Describe => "describe",
            Self::CheckGateway => "check_gateway",
            Self::StartGateway => "start_gateway",
            Self::Reset => "reset",
            Self::Flash(_) => "flash",
            Self::PairByCable => "pair_by_cable",
            Self::Console => "console",
        }
    }

    /// Whether it ends within seconds, so that another action waits for it.
    fn is_brief(&self) -> bool {
        match self {
            Self::Describe | Self::CheckGateway | Self::StartGateway | Self::Reset | Self::Console => true,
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
            Self::Console => f.write_str("showing its console"),
        }
    }
}

/// The action that holds a port, and since when (`flashing blinky since 15:54:54`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) action: Action,
    since: String,
}

impl Held {
    pub(crate) fn is_brief(&self) -> bool {
        self.action.is_brief()
    }

    /// How long its end is waited for by an action that gives it `wait`.
    fn worth(&self, wait: Duration) -> Duration {
        match self.action {
            Action::Console => wait.max(CONSOLE_YIELDS),
            _ => wait,
        }
    }
}

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} since {}", self.action, self.since)
    }
}

/// A claimed port: who holds it, and whether somebody else asked for it since.
struct Entry {
    held: Held,
    wanted: Arc<AtomicBool>,
}

/// The ports the app is working on (by [`port_key`]), the supervisor's nudge, and the running gateway's
/// console.
#[derive(Default)]
pub(crate) struct Ports {
    claimed: Mutex<HashMap<String, Entry>>,
    nudge: AtomicBool,
    /// By the dongle's USB serial number.
    shared: Mutex<Option<(String, Consoles)>>,
    /// The boards in their bootloaders for a flash, by the bootloader's port.
    followed: Mutex<HashMap<String, Device>>,
}

impl Ports {
    fn claimed(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.claimed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Claim `port` for one action; while another one holds it, that one, which then knows that its port is
    /// [wanted](Claim::is_wanted).
    pub(crate) fn claim(&self, port: &str, action: Action) -> Result<Claim<'_>, Held> {
        let key = port_key(port);
        let mut claimed = self.claimed();
        if let Some(entry) = claimed.get(&key) {
            entry.wanted.store(true, Ordering::Relaxed);
            return Err(entry.held.clone());
        }
        let since = chrono::Local::now().format("%H:%M:%S").to_string();
        let wanted = Arc::<AtomicBool>::default();
        let entry = Entry {
            held: Held { action, since },
            wanted: wanted.clone(),
        };
        claimed.insert(key.clone(), entry);
        Ok(Claim {
            ports: self,
            key,
            wanted,
        })
    }

    /// [`claim`](Self::claim), giving a brief action on `port` up to `wait` to end. One that takes
    /// long (a flash) is not waited for.
    pub(crate) fn claim_within(&self, port: &str, action: Action, wait: Duration) -> Result<Claim<'_>, Held> {
        let begun = Instant::now();
        loop {
            match self.claim(port, action.clone()) {
                Err(held) if held.is_brief() && begun.elapsed() < held.worth(wait) => {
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
            .any(|entry| entry.held.action == Action::PairByCable)
    }

    /// Whether `port` is being flashed, or any port is (`None`).
    pub(crate) fn flashing(&self, port: Option<&str>) -> bool {
        let port = port.map(port_key);
        (self.claimed().iter()).any(|(key, entry)| {
            matches!(entry.held.action, Action::Flash(_)) && port.as_ref().is_none_or(|port| port == key)
        })
    }

    /// The gateway runs on the dongle with this USB serial number: from now on a console on that dongle
    /// goes through it.
    pub(crate) fn share(&self, usb_serial: &str, consoles: Consoles) {
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        *shared = Some((usb_serial.to_string(), consoles));
    }

    /// A console on the dongle with this USB serial number, while the gateway runs on it.
    pub(crate) fn shared(&self, usb_serial: &str) -> Option<Tapped> {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let (serial, consoles) = shared.as_ref()?;
        (serial == usb_serial).then(|| consoles.open()).flatten()
    }

    fn followed(&self) -> std::sync::MutexGuard<'_, HashMap<String, Device>> {
        self.followed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `board` is about to reboot into the bootloader `port`, where it is the board it was until the returned
    /// guard is dropped.
    pub(crate) fn follow(&self, board: Device, port: String) -> Follow<'_> {
        self.followed().insert(port.clone(), board);
        Follow { ports: self, port }
    }

    /// The board that is in the bootloader `port` for a flash.
    pub(crate) fn board_in(&self, port: &str) -> Option<Device> {
        self.followed().get(port).cloned()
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
    wanted: Arc<AtomicBool>,
}

impl Claim<'_> {
    /// Whether another action asked for the port: the console then lets go of it.
    pub(crate) fn is_wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.ports.claimed().remove(&self.key);
    }
}

/// A board followed into its bootloader until dropped.
pub(crate) struct Follow<'a> {
    ports: &'a Ports,
    port: String,
}

impl Drop for Follow<'_> {
    fn drop(&mut self) {
        self.ports.followed().remove(&self.port);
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
