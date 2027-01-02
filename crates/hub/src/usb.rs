//! The USB side of the service: the ports there are, what the board on one runs, a gateway started
//! on a dongle. The supervisor and the service's handle reach it only through the [`Usb`] trait, so
//! that the simulated dongle (`simulate`) and a test's fakes stand where the computer's ports do.
//! [`find_dongle`] is the one place that decides which port the chosen dongle is on.

use std::sync::mpsc::Sender;

use tower_host::dfu;
use tower_host::link::Link;
use tower_host::port::{Board, OpenError, Port, enumerate};
use tower_mqtt::bridge::{Bridge, BridgeConfig, StartError};

use crate::console::{self, Cable};
use crate::devices::{self, Described, DeviceError};
use crate::msg::HubMsg;
use crate::past::Past;
use crate::state::SeenDongle;

pub(crate) trait Usb: Send + Sync + 'static {
    /// Whether these are simulated: the service then leaves the boards on USB alone, and the
    /// gateway runs on the simulated dongle, whatever the settings choose.
    fn simulated(&self) -> bool {
        false
    }

    /// What the history of a simulated service begins with.
    fn past(&self) -> Option<Past> {
        None
    }

    /// The serial ports (nothing is opened to list them), or why they cannot be listed.
    fn ports(&self) -> Result<Vec<Port>, String>;

    /// The bootloaders waiting for a program (nothing is opened to list them).
    fn bootloaders(&self) -> Vec<Bootloader> {
        Vec::new()
    }

    /// What the board on `port` runs. Blocks for seconds when it has just started.
    fn describe(&self, port: &str) -> Result<Described, DeviceError>;

    /// Open `port` for a console, without a reset.
    fn console(&self, port: &str) -> Result<Box<dyn Cable>, OpenError>;

    /// Start the gateway on `port`. What drives the simulated dongle goes to `hub`.
    fn start(&self, port: &str, config: BridgeConfig, hub: &Sender<HubMsg>) -> Result<Bridge, StartError>;
}

/// A Core Module r1's bootloader on USB (`0483:df11`, the STM32 ROM's DFU).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bootloader {
    /// Where it is attached, the same as the board's console before and after.
    pub(crate) location: String,
    pub(crate) usb_serial: Option<String>,
}

/// This computer's USB ports.
pub(crate) struct Computer;

impl Usb for Computer {
    fn ports(&self) -> Result<Vec<Port>, String> {
        enumerate().map_err(|e| e.to_string())
    }

    /// None where the USB devices cannot be listed (a container with a serial port alone): the serial
    /// ports are worth listing all the same.
    fn bootloaders(&self) -> Vec<Bootloader> {
        let found = dfu::list().unwrap_or_else(|e| {
            tracing::debug!("no bootloaders listed: {e}");
            Vec::new()
        });
        found
            .iter()
            .map(|d| Bootloader {
                location: d.location(),
                usb_serial: d.serial().map(str::to_string),
            })
            .collect()
    }

    fn describe(&self, port: &str) -> Result<Described, DeviceError> {
        devices::describe(port)
    }

    fn console(&self, port: &str) -> Result<Box<dyn Cable>, OpenError> {
        Ok(Box::new(Link::open(port, false, console::READ_TIMEOUT)?))
    }

    fn start(&self, port: &str, config: BridgeConfig, _hub: &Sender<HubMsg>) -> Result<Bridge, StartError> {
        let port = Some(port.to_string());
        Bridge::start(&BridgeConfig { port, ..config })
    }
}

/// Where the chosen dongle is.
#[derive(Debug, PartialEq)]
pub(crate) enum Found {
    Plugged(SeenDongle),
    /// Nothing is chosen, or the chosen dongle is not plugged in; the dongles that are.
    Absent(Vec<SeenDongle>),
    /// Several dongles have the chosen number: which one is meant is not guessed.
    Twins,
}

/// The USB id of the Radio Dongle's serial bridge (an FT231X).
const DONGLE_BRIDGE: (u16, u16) = (0x0403, 0x6015);

/// Whether a Radio Dongle can be on `port`: one by its USB serial number, or the dongle's bridge with a
/// number that says nothing, as a dongle has whose bridge was never given one of ours. The user chooses
/// it, and the choice is checked. Never a Core Module: it is a node.
fn may_be_a_dongle(port: &Port) -> bool {
    match port.board() {
        Some(board) => board == Board::RadioDongle,
        None => port.usb_id == Some(DONGLE_BRIDGE),
    }
}

/// Find the dongle with the USB serial number `chosen` among `ports` (pure), in any socket. Only what
/// [can be a Radio Dongle](may_be_a_dongle) counts.
pub(crate) fn find_dongle(chosen: Option<&str>, ports: &[Port]) -> Found {
    let dongles: Vec<SeenDongle> = ports
        .iter()
        .filter(|p| may_be_a_dongle(p))
        .filter_map(|p| {
            Some(SeenDongle {
                port: p.name.clone(),
                usb_serial: p.usb_serial.clone()?,
            })
        })
        .collect();
    let mut ours = dongles.iter().filter(|d| Some(d.usb_serial.as_str()) == chosen);
    match (ours.next(), ours.next()) {
        (Some(only), None) => Found::Plugged(only.clone()),
        (Some(_), Some(_)) => Found::Twins,
        (None, _) => Found::Absent(dongles),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "bc-usb-dongle-r1.0-0e4951c19b97";
    const B: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";

    fn port(name: &str, serial: &str) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: Some(serial.into()),
            usb_id: Some((0x0403, 0x6015)),
        }
    }

    fn seen(port: &str, serial: &str) -> SeenDongle {
        SeenDongle {
            port: port.into(),
            usb_serial: serial.into(),
        }
    }

    #[test]
    fn the_gateway_runs_only_on_the_chosen_dongle() {
        let core = port("/dev/core", "hio-core-module-2416969388");
        let mut plain = port("/dev/plain", "A50285BI");
        plain.usb_id = Some((0x10c4, 0xea60));
        let (a, b) = (port("/dev/a", A), port("/dev/b", B));

        // Nothing chosen: asked, also with a single dongle; only dongles are offered.
        assert_eq!(find_dongle(None, &[]), Found::Absent(vec![]));
        let alone = [core.clone(), plain.clone(), a.clone()];
        assert_eq!(find_dongle(None, &alone), Found::Absent(vec![seen("/dev/a", A)]));
        // Chosen and plugged in, in any socket, whatever else there is.
        let both = [core.clone(), a.clone(), b.clone()];
        assert_eq!(find_dongle(Some(B), &both), Found::Plugged(seen("/dev/b", B)));
        let moved = [port("/dev/elsewhere", B)];
        assert_eq!(
            find_dongle(Some(B), &moved),
            Found::Plugged(seen("/dev/elsewhere", B))
        );
        // Chosen and not plugged in: no other dongle stands in for it, not even on its old port.
        let swapped = [port("/dev/b", A)];
        assert_eq!(
            find_dongle(Some(B), &swapped),
            Found::Absent(vec![seen("/dev/b", A)])
        );
        // The dongle's own bridge with a number that says nothing: offered, and found once it is chosen.
        let nameless = port("/dev/nameless", "DO00DEFS");
        let seen_nameless = seen("/dev/nameless", "DO00DEFS");
        let ports = [core.clone(), nameless];
        assert_eq!(
            find_dongle(None, &ports),
            Found::Absent(vec![seen_nameless.clone()])
        );
        assert_eq!(
            find_dongle(Some("DO00DEFS"), &ports),
            Found::Plugged(seen_nameless)
        );
        // A Core Module is a node, even when the settings name it.
        let named = find_dongle(core.usb_serial.as_deref(), std::slice::from_ref(&core));
        assert_eq!(named, Found::Absent(vec![]));
    }

    #[test]
    fn two_dongles_with_one_number_are_not_guessed_between() {
        let twins = [port("/dev/a", A), port("/dev/b", A)];
        assert_eq!(find_dongle(Some(A), &twins), Found::Twins);
        // They do not matter while another one is chosen.
        let with_b = [port("/dev/a", A), port("/dev/b", A), port("/dev/c", B)];
        assert_eq!(find_dongle(Some(B), &with_b), Found::Plugged(seen("/dev/c", B)));
    }
}
