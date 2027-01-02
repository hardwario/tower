//! Getting a Core Module r1.x into its ROM's USB DFU bootloader, and finding it there and back. The board
//! has no USB-UART bridge, so it is flashed over DFU (`tower_flasher::dfu`), which it enters in one of two
//! ways: by hand ([`BUTTONS`]), or, when it runs TOWER firmware built for it, by the same
//! reset-into-bootloader line sequence the UART path uses: its USB CDC console mirrors the r2 auto-reset
//! circuit and reboots into the ROM bootloader.
//!
//! That second way **erases the start of the application** (the STM32L083's bootloader, started from the
//! application, returns to it while the flash holds one; firmware/src/sysboot.rs), so it is only for a
//! caller that rewrites the flash anyway.
//!
//! The console and the bootloader are two USB devices, with serial numbers that have nothing in common; what
//! stays is where the board is attached, so that is how it is followed from one to the other and back.

use std::time::{Duration, Instant};

pub use tower_flasher::dfu::{DeviceInfo, Dfu, UsbTransport, list};
use tower_flasher::error::Error;

use crate::port::{self, ListError, NATIVE_USB_CONSOLE, OpenErrorKind, Port};

/// How to put a Core Module r1.x into its USB DFU bootloader by hand (nothing is erased).
pub const BUTTONS: &str = "hold BOOT, press and release RESET, release BOOT";

/// How long a Core Module r1 rebooted into its bootloader may take to enumerate as the DFU
/// device (the firmware waits ~30 ms after the line sequence, the ROM bootloader then starts USB).
const APPEAR: Duration = Duration::from_secs(5);
/// Poll period while waiting for it.
const POLL: Duration = Duration::from_millis(100);
/// Bootloader requests [`Console::enter`] makes before it gives up (a request is lost when the board
/// reboots on its own in the middle of it).
const ATTEMPTS: u32 = 3;
/// How long a console that is not there may take to come back: one that is rebooting, or that a flash just
/// started.
const CONSOLE_BACK: Duration = Duration::from_secs(5);

/// What [`Console::enter`] does, for a front end that shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The running firmware is asked to reboot into the bootloader.
    Asking,
    /// No bootloader came up (did the board reboot on its own in the middle of it?); asking again.
    AskingAgain { attempt: u32, of: u32 },
}

/// Why the board is not in its DFU bootloader.
#[derive(Debug, thiserror::Error)]
pub enum EnterError {
    #[error(
        "{port} did not come back as a USB DFU bootloader within {} s (is it running TOWER firmware built \
         with the `core-module-r1` feature?)",
        APPEAR.as_secs()
    )]
    NotThere { port: String },
    #[error(transparent)]
    List(#[from] ListError),
    /// The console did not open, or the USB devices cannot be listed.
    #[error(transparent)]
    Failed(#[from] Error),
}

/// A Core Module r1 that runs TOWER firmware, on its USB console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Console {
    port: String,
    location: String,
}

impl Console {
    /// The Core Module r1 whose console `port` is; `None` for any other port.
    pub fn on(port: &str) -> Result<Option<Self>, EnterError> {
        if !port::is_native_usb_console(port)? {
            return Ok(None);
        }
        let devices = tower_flasher::dfu::attached(NATIVE_USB_CONSOLE)?;
        Ok(Self::find(port, &port::enumerate()?, &devices))
    }

    /// The decision of [`on`](Self::on) (pure): `devices` are the consoles' USB serial numbers and where they
    /// are attached. Windows gives a port's number in lower case, the device's as the board has it.
    fn find(port: &str, ports: &[Port], devices: &[(String, String)]) -> Option<Self> {
        let listed = port::listed_name(port);
        let port = ports.iter().find(|p| p.name == listed && p.native_usb())?;
        let serial = port.usb_serial.as_deref()?;
        let (_, location) = devices.iter().find(|(s, _)| s.eq_ignore_ascii_case(serial))?;
        Some(Self {
            port: port.name.clone(),
            location: location.clone(),
        })
    }

    /// Where the board is attached: its bootloader's [`DeviceInfo::location`] too.
    pub fn location(&self) -> &str {
        &self.location
    }

    /// Reboot the board into its ROM DFU bootloader and return the DFU device it becomes. This erases the
    /// start of its application.
    pub fn enter(&self, step: &mut dyn FnMut(Step)) -> Result<DeviceInfo, EnterError> {
        step(Step::Asking);
        for attempt in 1..=ATTEMPTS {
            // A request is lost when the board reboots on its own in the middle of it (a crash-looping image
            // does every few seconds; seen with `console_panic`): then the console is waited for and asked
            // again.
            let asked = match self.ask() {
                // Another program has it open: it was not asked, and will not be within seconds.
                Err(Error::Open(e)) if e.kind == OpenErrorKind::Busy => return Err(Error::Open(e).into()),
                asked => asked,
            };
            match wait(APPEAR, || self.bootloader().transpose()) {
                Some(found) => return Ok(found?),
                // A port that did not open says more than that no bootloader came.
                None if attempt == ATTEMPTS => {
                    asked?;
                    return Err(EnterError::NotThere {
                        port: self.port.clone(),
                    });
                }
                None => step(Step::AskingAgain {
                    attempt: attempt + 1,
                    of: ATTEMPTS,
                }),
            }
        }
        unreachable!("the last attempt returns")
    }

    /// Play the reset-into-bootloader line sequence on the console. The firmware reboots ~30 ms after RESET
    /// is released, while the sequence still holds BOOT0, so the line writes after that fail on a port that
    /// is gone: whether it worked is whether the bootloader appears, and only a port that does not open is an
    /// error.
    fn ask(&self) -> Result<(), Error> {
        let there = || {
            let ports = port::usb_ports().ok()?;
            ports.iter().any(|p| p.name == self.port).then_some(())
        };
        // A console that is rebooting is back within about a second.
        if wait(CONSOLE_BACK, there).is_some() {
            let _ = tower_flasher::port::Port::open(&self.port)?.reset_into_bootloader();
        }
        Ok(())
    }

    fn bootloader(&self) -> Result<Option<DeviceInfo>, Error> {
        Ok(list()?.into_iter().find(|d| d.location() == self.location))
    }
}

/// The console port of the Core Module r1 attached at `location`, whose firmware a flash just started.
/// `None` when it does not come up, as with an image that has no USB console.
pub fn wait_for_console(location: &str) -> Option<String> {
    wait(CONSOLE_BACK, || {
        let devices = tower_flasher::dfu::attached(NATIVE_USB_CONSOLE).ok()?;
        let ports = port::enumerate().ok()?;
        let mut consoles = (ports.iter()).filter_map(|p| Console::find(&p.name, &ports, &devices));
        consoles.find(|c| c.location == location).map(|c| c.port)
    })
}

/// Ask `look` until it finds something, for up to `limit`.
fn wait<T>(limit: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        let found = look();
        if found.is_some() || Instant::now() >= deadline {
            return found;
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_r1_is_found_where_it_is_attached() {
        let port = |name: &str, serial: &str, usb_id| Port {
            name: name.into(),
            usb: true,
            usb_serial: Some(serial.into()),
            usb_id: Some(usb_id),
        };
        let bridge = (0x0403, 0x6015);
        let ports = [
            port("COM3", "hio-core-module-1", bridge),
            // As Windows lists it.
            port("COM4", "hio-core-module-r1-00ab", NATIVE_USB_CONSOLE),
            port("COM5", "hio-core-module-r1-00cd", NATIVE_USB_CONSOLE),
        ];
        let devices = [
            ("hio-core-module-r1-00CD".to_string(), "1-2".to_string()),
            ("hio-core-module-r1-00AB".to_string(), "1-3.1".to_string()),
        ];
        let find = |name| Console::find(name, &ports, &devices);
        assert_eq!(find("COM4").unwrap().location(), "1-3.1");
        assert_eq!(find("COM5").unwrap().location(), "1-2");
        assert_eq!(find("COM3"), None, "an r2 has a bridge");
        assert_eq!(find("COM9"), None);
        assert_eq!(Console::find("COM5", &ports, &devices[1..]), None);
    }

    #[test]
    fn waiting_looks_once_even_without_time() {
        assert_eq!(wait(Duration::ZERO, || Some(1)), Some(1));
        assert_eq!(wait(Duration::ZERO, || None::<u8>), None);
        let mut looks = 0;
        let third = || {
            looks += 1;
            (looks == 3).then_some(looks)
        };
        assert_eq!(wait(Duration::from_secs(2), third), Some(3));
    }
}
