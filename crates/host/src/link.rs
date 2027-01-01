//! A console link that survives its cable: the open port, and how the same board is found again when
//! it is lost. `tower logs`, `tower console` and the gateway's serial thread hold one each, so they
//! come back alike.
//!
//! A link follows the board, not the port's name: a name follows the USB socket (macOS names
//! `/dev/cu.usbserial-<location>`), so a board plugged back into another socket comes back under
//! another name, and another board can come back under the old one. A reopened port is the one that
//! has the board's USB serial number, and never another device.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use serialport::SerialPort;

use crate::port::{Console, OpenError, Port, enumerate, listed_name, open_console, pulse_reset_into_app};

/// The pause between two tries to reopen a lost port: a replugged board needs about a second, and a
/// list of ports asked for nonstop costs the system something.
pub const RETRY: Duration = Duration::from_millis(800);

/// What a try to reopen came to.
#[derive(Debug)]
pub enum Reopen {
    /// The link is up; `moved` when the board came back under another port name.
    Up { moved: bool },
    /// The board is not on USB, or not yet.
    Absent,
    /// Its port is there and did not open.
    Failed(OpenError),
}

/// An open console port, or the memory of one.
pub struct Link {
    port: String,
    /// The board's USB serial number, which a reopen looks for. `None` (a bridge without one): the
    /// name is opened again.
    usb_serial: Option<String>,
    read_timeout: Duration,
    /// `None` while the link is down. Let go the moment it fails: a handle kept through the retries
    /// keeps the device node claimed (on Linux a replug then renumbers, ttyUSB0 to ttyUSB1), and our
    /// own exclusive lock would refuse us the very same path.
    sp: Option<Console>,
    tried: Instant,
}

impl Link {
    /// Open `port` (with `reset`, reboot the board into its application on the way). A read returns
    /// after `read_timeout` when nothing came.
    pub fn open(port: &str, reset: bool, read_timeout: Duration) -> Result<Self, OpenError> {
        let sp = open_console(port, reset, read_timeout)?;
        let listed = listed_name(port);
        let usb_serial = enumerate()
            .unwrap_or_default()
            .into_iter()
            .find(|p| p.name == listed)
            .and_then(|p| p.usb_serial);
        Ok(Self {
            usb_serial,
            ..Self::over(port, sp, read_timeout)
        })
    }

    fn over(port: &str, sp: Console, read_timeout: Duration) -> Self {
        Self {
            port: port.to_string(),
            usb_serial: None,
            read_timeout,
            sp: Some(sp),
            tried: Instant::now(),
        }
    }

    /// A link over an in-memory port.
    #[cfg(any(test, feature = "test-util"))]
    pub fn mock(port: &str, mock: crate::mock::MockPort) -> Self {
        Self::over(port, Console::over(Box::new(mock)), Duration::ZERO)
    }

    /// The port it is open on, or was last.
    pub fn port(&self) -> &str {
        &self.port
    }

    pub fn is_up(&self) -> bool {
        self.sp.is_some()
    }

    /// Give the port up: what a failed read or write does by itself.
    pub fn close(&mut self) {
        self.sp = None;
        self.tried = Instant::now();
    }

    /// How long until the next try to reopen is due.
    pub fn retry_in(&self) -> Duration {
        RETRY.saturating_sub(self.tried.elapsed())
    }

    /// Try to open the board's port again, wherever it is now, without a reset: a board on a flaky
    /// cable would reboot with every reconnect.
    pub fn reopen(&mut self) -> Reopen {
        self.tried = Instant::now();
        let ports = match self.usb_serial {
            Some(_) => enumerate().unwrap_or_default(),
            None => Vec::new(),
        };
        let Some(at) = reopen_at(&self.port, self.usb_serial.as_deref(), &ports) else {
            return Reopen::Absent;
        };
        match open_console(&at, false, self.read_timeout) {
            Ok(sp) => {
                let moved = at != self.port && at != listed_name(&self.port);
                if moved {
                    self.port = at;
                }
                self.sp = Some(sp);
                Reopen::Up { moved }
            }
            Err(e) => Reopen::Failed(e),
        }
    }

    /// Reboot the board into its application (the reset pulse, as `tower reset` does). A Core Module
    /// r1 takes its port away with it, and the link finds it again like any lost one.
    pub fn reset(&mut self) -> io::Result<()> {
        let sp = self.sp.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        let pulsed = pulse_reset_into_app(&mut **sp);
        if pulsed.is_err() {
            self.close();
        }
        Ok(pulsed?)
    }

    fn on<T>(&mut self, io: impl FnOnce(&mut dyn SerialPort) -> io::Result<T>) -> io::Result<T> {
        let sp = self.sp.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        let result = io(&mut **sp);
        // The read timeout is the idle line, and a signal (a terminal resize) is nobody's fault;
        // anything else is a port that is gone.
        if let Err(e) = &result
            && !matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
        {
            self.close();
        }
        result
    }
}

/// Reads and writes as the port does; one that fails takes the link down. Read it with
/// [`session::read_some`](crate::session::read_some), to which an idle line is nothing, not an error.
impl Read for Link {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.on(|sp| sp.read(buf))
    }
}

impl Write for Link {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.on(|sp| sp.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.on(|sp| sp.flush())
    }
}

/// Where to reopen the board (pure): the port that has its USB serial number now, wherever it
/// was plugged back in; `None` while none has it, even when the old name exists again (another
/// device swapped into the socket would be driven as this one: a gateway's with the other's
/// registry and keys), and while several have it (which one is ours is not guessed). A board whose
/// USB bridge reports no serial number is reopened by its name.
fn reopen_at(old: &str, usb_serial: Option<&str>, ports: &[Port]) -> Option<String> {
    match usb_serial {
        None => Some(old.to_string()),
        Some(serial) => {
            let mut ours = ports.iter().filter(|p| p.usb_serial.as_deref() == Some(serial));
            match (ours.next(), ours.next()) {
                (Some(only), None) => Some(only.name.clone()),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockPort;
    use crate::session::read_some;

    fn port(name: &str, usb_serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: usb_serial.map(Into::into),
            usb_id: None,
        }
    }

    #[test]
    fn a_reopen_follows_the_board_not_its_port_name() {
        let ours = Some("bc-usb-dongle-r1.0-0e4951c19b97");
        let other = Some("bc-usb-dongle-r1.0-8cf56936bcb1");
        let old = "/dev/cu.usbserial-14310";
        // Back in the same socket, or in another one: wherever it is.
        let same = [port(old, ours)];
        assert_eq!(reopen_at(old, ours, &same).as_deref(), Some(old));
        let moved = [
            port("/dev/cu.usbserial-14130", Some("hio-core-module-1")),
            port("/dev/cu.usbserial-14320", ours),
        ];
        assert_eq!(
            reopen_at(old, ours, &moved).as_deref(),
            Some("/dev/cu.usbserial-14320")
        );
        // Another dongle under the old name is not ours, and neither is nothing.
        assert_eq!(reopen_at(old, ours, &[port(old, other)]), None);
        assert_eq!(reopen_at(old, ours, &[]), None);
        // Two with its number: neither.
        let twins = [port(old, ours), port("/dev/cu.usbserial-14320", ours)];
        assert_eq!(reopen_at(old, ours, &twins), None);
        // A bridge without a serial number: by its name, as before.
        assert_eq!(reopen_at(old, None, &[]).as_deref(), Some(old));
    }

    /// An idle line and a signal leave the link up (B3: a terminal resize took a gateway's link
    /// down); a port that fails takes it down, and everything after it fails without touching one.
    #[test]
    fn only_a_failing_port_takes_the_link_down() {
        let mut buf = [0u8; 8];
        let mut link = Link::mock("/dev/mock", MockPort::new(b"ab"));
        assert_eq!(read_some(&mut link, &mut buf).unwrap(), 2);
        assert_eq!(read_some(&mut link, &mut buf).unwrap(), 0, "idle");
        let interrupted = MockPort::new(b"c").failing(io::ErrorKind::Interrupted);
        let mut link = Link::mock("/dev/mock", interrupted);
        assert_eq!(read_some(&mut link, &mut buf).unwrap(), 0);
        assert_eq!(read_some(&mut link, &mut buf).unwrap(), 1);
        assert!(link.is_up());

        let mut link = Link::mock(
            "/dev/mock",
            MockPort::new(b"c").failing(io::ErrorKind::BrokenPipe),
        );
        assert!(read_some(&mut link, &mut buf).is_err());
        assert!(!link.is_up());
        let gone = link.write_all(b"x").unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotConnected);
        assert!(link.reset().is_err());
        assert!(link.retry_in() > Duration::ZERO);
    }

    /// RTS alone is the RESET pulse: it goes off first, or the board would reboot at every close.
    #[test]
    fn closing_leaves_the_board_running() {
        let port = MockPort::new(b"");
        let lines = port.lines();
        Link::mock("/dev/mock", port).close();
        assert_eq!(*lines.lock().unwrap(), [('R', false), ('D', false)]);
    }

    /// The reset pulse goes out on the link's own port, and one that fails takes the link down.
    #[test]
    fn a_reset_is_the_pulse_on_the_open_port() {
        let port = MockPort::new(b"old");
        let lines = port.lines();
        let mut link = Link::mock("/dev/mock", port);
        link.reset().unwrap();
        assert_eq!(*lines.lock().unwrap(), [('R', true), ('D', false), ('R', false)]);
        assert_eq!(
            read_some(&mut link, &mut [0; 8]).unwrap(),
            0,
            "the input is cleared"
        );
    }
}
