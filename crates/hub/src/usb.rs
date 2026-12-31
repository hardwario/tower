//! The USB side of the service: the ports there are, what the board on one runs, a gateway started
//! on a dongle. The supervisor and the service's handle reach it only through the [`Usb`] trait, so
//! that the simulated dongle (`simulate`) and a test's fakes stand where the computer's ports do.
//! [`find_dongle`] is the one place that decides which port the chosen dongle is on.

use std::sync::mpsc::Sender;

use tower_host::port::{Board, Port, enumerate};
use tower_mqtt::gateway::{Gateway, GatewayConfig, StartError};
use tower_mqtt::mqtt::EmbeddedBroker;

use crate::devices::{self, Described, DeviceError};
use crate::msg::HubMsg;
use crate::state::SeenDongle;

pub(crate) trait Usb: Send + Sync + 'static {
    /// Whether these are simulated: the service then leaves the boards on USB alone, and the
    /// gateway runs on the simulated dongle, whatever the settings choose.
    fn simulated(&self) -> bool {
        false
    }

    /// The serial ports (nothing is opened to list them), or why they cannot be listed.
    fn ports(&self) -> Result<Vec<Port>, String>;

    /// What the board on `port` runs. Blocks for seconds when it has just started.
    fn describe(&self, port: &str) -> Result<Described, DeviceError>;

    /// Start the gateway on `port`; `broker` is the slot of [`Gateway::start`].
    fn start(
        &self,
        port: &str,
        config: GatewayConfig,
        broker: &mut Option<EmbeddedBroker>,
        hub: &Sender<HubMsg>,
    ) -> Result<Gateway, StartError>;
}

/// This computer's USB ports.
pub(crate) struct Computer;

impl Usb for Computer {
    fn ports(&self) -> Result<Vec<Port>, String> {
        enumerate("listing serial ports").map_err(|e| format!("{e:#}"))
    }

    fn describe(&self, port: &str) -> Result<Described, DeviceError> {
        devices::describe(port)
    }

    fn start(
        &self,
        port: &str,
        config: GatewayConfig,
        broker: &mut Option<EmbeddedBroker>,
        _hub: &Sender<HubMsg>,
    ) -> Result<Gateway, StartError> {
        let port = Some(port.to_string());
        Gateway::start(GatewayConfig { port, ..config }, broker)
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

/// Find the dongle with the USB serial number `chosen` among `ports` (pure), in any socket. Only
/// Radio Dongles count: a Core Module is a node.
pub(crate) fn find_dongle(chosen: Option<&str>, ports: &[Port]) -> Found {
    let dongles: Vec<SeenDongle> = ports
        .iter()
        .filter(|p| p.board() == Some(Board::RadioDongle))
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
        let plain = port("/dev/plain", "A50285BI");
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
