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

use tower_host::port::{Port, dongle_port};
pub(crate) use tower_host::port::{port_key, same_port};

/// The ports the app is working on (by [`port_key`], with what it does there and since when, and
/// its [`Action`]), and the supervisor's nudge.
#[derive(Default)]
pub(crate) struct Ports {
    claimed: Mutex<HashMap<String, (String, Action)>>,
    nudge: AtomicBool,
}

/// What a claim is for: whether stopping the service would cut it short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// A look at a board (describing it, resetting it): seconds, and nothing half written.
    Probe,
    /// Work a stop would cut short (a flash, a cable pairing).
    Work,
}

impl Ports {
    /// Claim `port` for one action, `what` it is (`flashing radio_button`); while another action
    /// holds it, what that one is and since when, and its kind.
    pub(crate) fn claim(
        &self,
        port: &str,
        what: &str,
        action: Action,
    ) -> Result<Claim<'_>, (String, Action)> {
        let key = port_key(port);
        let mut claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(held) = claimed.get(&key) {
            return Err(held.clone());
        }
        let since = chrono::Local::now().format("%H:%M:%S");
        claimed.insert(key.clone(), (format!("{what} since {since}"), action));
        Ok(Claim { ports: self, key })
    }

    /// What the action holding `port` does and since when, if one holds it.
    pub(crate) fn held(&self, port: &str) -> Option<String> {
        self.claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&port_key(port))
            .map(|(held, _)| held.clone())
    }

    /// Work under way on any port ([`Action::Work`]: what it does and since when), if some is.
    pub(crate) fn working(&self) -> Option<String> {
        self.claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .find(|(_, action)| *action == Action::Work)
            .map(|(held, _)| held.clone())
    }

    /// Whether any port is claimed (a probe too).
    pub(crate) fn any(&self) -> bool {
        !self.claimed.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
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

/// The dongle the local gateway holds (starting or running): its port and its USB serial number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GatewayDongle {
    pub port: String,
    pub usb_serial: Option<String>,
}

impl GatewayDongle {
    /// The gateway's port among `ports` (the ports the OS lists now), as the bridge finds its
    /// dongle again (`tower_host::port::dongle_port`): by its USB serial number, even under a new
    /// name before the bridge has reopened it there; none while no port carries it (another
    /// device in its old socket is not it); the name deciding between twins. Without a serial
    /// number, the port named as the gateway's.
    pub(crate) fn port_among<'a>(&self, ports: &'a [Port]) -> Option<&'a Port> {
        match self.usb_serial.as_deref() {
            Some(serial) => dongle_port(serial, &self.port, ports),
            None => ports.iter().find(|p| same_port(&self.port, &p.name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(name: &str, usb_serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: usb_serial.map(String::from),
            usb_id: None,
        }
    }

    #[test]
    fn the_gateways_port_is_found_by_its_serial_number_else_its_name() {
        const OURS: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";
        const OTHER: &str = "bc-usb-dongle-r1.0-0e4951c19b97";
        let gateway = GatewayDongle {
            port: "/dev/cu.usbserial-14330".into(),
            usb_serial: Some(OURS.into()),
        };
        let found = |ports: &[Port]| gateway.port_among(ports).map(|p| p.name.clone());
        let here = usb("/dev/cu.usbserial-14330", Some(OURS));
        let core = usb("/dev/cu.usbserial-14130", Some("hio-core-module-1"));
        assert_eq!(
            found(&[core.clone(), here.clone()]).as_deref(),
            Some("/dev/cu.usbserial-14330")
        );
        // In a new socket, before the bridge reopened it there.
        let moved = usb("/dev/cu.usbserial-14120", Some(OURS));
        assert_eq!(
            found(std::slice::from_ref(&moved)).as_deref(),
            Some("/dev/cu.usbserial-14120")
        );
        // Unplugged, another dongle in its old socket: not the gateway's.
        assert_eq!(found(&[usb("/dev/cu.usbserial-14330", Some(OTHER)), core]), None);
        // Twins with its serial number: its name decides among them.
        assert_eq!(
            found(&[moved.clone(), here.clone()]).as_deref(),
            Some("/dev/cu.usbserial-14330")
        );
        assert_eq!(found(&[moved, usb("/dev/cu.usbserial-14110", Some(OURS))]), None);
        // No serial number known: its name (either of macOS's).
        let unknown = GatewayDongle {
            port: "/dev/tty.usbserial-14330".into(),
            usb_serial: None,
        };
        let other_here = usb("/dev/cu.usbserial-14330", Some(OTHER));
        assert_eq!(
            unknown.port_among(std::slice::from_ref(&other_here)),
            Some(&other_here)
        );
    }

    #[test]
    fn a_port_is_claimed_once_and_freed() {
        let ports = Ports::default();
        let claim = ports.claim("/dev/a", "flashing blinky", Action::Work).unwrap();
        assert!(
            ports
                .held("/dev/a")
                .unwrap()
                .starts_with("flashing blinky since ")
        );
        let (held, kind) = ports.claim("/dev/a", "resetting", Action::Probe).err().unwrap();
        assert!(held.starts_with("flashing blinky since "), "{held}");
        assert_eq!(kind, Action::Work);
        let probe = ports.claim("/dev/b", "resetting", Action::Probe).unwrap();
        assert!(ports.working().unwrap().starts_with("flashing blinky since "));
        drop(claim);
        assert_eq!(ports.held("/dev/a"), None);
        // A probe is no work a stop would cut short, but a claim all the same.
        assert_eq!(ports.working(), None);
        assert!(ports.any());
        drop(probe);
        assert!(!ports.any());
        assert!(!ports.take_nudge());
        ports.nudge();
        assert!(ports.take_nudge());
        assert!(!ports.take_nudge());
    }

    #[test]
    fn a_port_is_claimed_by_either_name() {
        let ports = Ports::default();
        let _claim = ports
            .claim("/dev/cu.usbserial-1", "flashing blinky", Action::Work)
            .unwrap();
        assert!(ports.held("/dev/tty.usbserial-1").is_some());
        assert!(
            ports
                .claim("/dev/tty.usbserial-1", "resetting", Action::Probe)
                .is_err()
        );
    }
}
