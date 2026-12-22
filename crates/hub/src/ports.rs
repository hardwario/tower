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

pub(crate) use tower_host::port::{port_key, same_port};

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

/// The dongle the local gateway holds (starting or running): its port and its USB serial number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GatewayDongle {
    pub port: String,
    pub usb_serial: Option<String>,
}

impl GatewayDongle {
    /// Whether the port `name`, whose USB bridge reports `usb_serial`, is the gateway's dongle:
    /// by the USB serial number when both are known (the bridge follows its dongle by it), else
    /// by the port's name. So another dongle put into the gateway's old socket (macOS names a
    /// port by its socket) is not the gateway's, and the gateway's own in a new socket is, before
    /// the bridge has reopened it there.
    pub(crate) fn is(&self, name: &str, usb_serial: Option<&str>) -> bool {
        match (self.usb_serial.as_deref(), usb_serial) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => same_port(&self.port, name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateways_port_is_its_serial_number_else_its_name() {
        let gateway = GatewayDongle {
            port: "/dev/cu.usbserial-14330".into(),
            usb_serial: Some("bc-usb-dongle-r1.0-8cf56936bcb1".into()),
        };
        assert!(gateway.is("/dev/cu.usbserial-14330", Some("bc-usb-dongle-r1.0-8cf56936bcb1")));
        assert!(gateway.is(
            "/dev/tty.usbserial-14330",
            Some("bc-usb-dongle-r1.0-8cf56936bcb1")
        ));
        // Another dongle in the gateway's old socket.
        assert!(!gateway.is("/dev/cu.usbserial-14330", Some("bc-usb-dongle-r1.0-0e4951c19b97")));
        // The gateway's dongle in a new socket, before the bridge reopened it there.
        assert!(gateway.is("/dev/cu.usbserial-14120", Some("bc-usb-dongle-r1.0-8cf56936bcb1")));
        assert!(!gateway.is("/dev/cu.usbserial-14120", None));
        // A serial number unknown on either side: the name decides.
        assert!(gateway.is("/dev/cu.usbserial-14330", None));
        let unknown = GatewayDongle {
            usb_serial: None,
            ..gateway
        };
        assert!(unknown.is("/dev/cu.usbserial-14330", Some("bc-usb-dongle-r1.0-0e4951c19b97")));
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
    fn a_port_is_claimed_by_either_name() {
        let ports = Ports::default();
        let _claim = ports.claim("/dev/cu.usbserial-1", "flashing blinky").unwrap();
        assert!(ports.held("/dev/tty.usbserial-1").is_some());
        assert!(ports.claim("/dev/tty.usbserial-1", "resetting").is_err());
    }
}
