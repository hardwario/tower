//! Serial port wrapper: opens the bootloader UART (8-E-1) and drives RESET and
//! BOOT0 (through the bridge's RTS/DTR lines) to enter the bootloader or run the
//! application. Home of the one reset pulse of the host side ([`pulse_reset_into_app`],
//! [`set_run_state`]): the console (`tower_host::port`) and the bench harness drive their own
//! handles through it. And of the one reading of why a port did not open ([`OpenError`]).
//!
//! On the HARDWARIO TOWER Radio Dongle the FT231X drives NRST and BOOT0 through
//! transistors, with a 1 µF cap on NRST so reset releases slowly. In raw
//! modem-line terms (`true` = line asserted) the verified behaviour is:
//!   (T,F) holds RESET asserted;
//!   (T,F) -> (F,T) raises BOOT0 while NRST ramps up (cap), so the chip latches
//!          BOOT0 high and boots system memory;
//!   (T,T) / (F,F) run the application.

use std::io::{self, Read, Write};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

use crate::error::{Error, Result};
use crate::latency::LatencyTimer;
use crate::target;

// Reset/BOOT0 timings for the HARDWARIO TOWER Radio Dongle (FT231X driving
// NRST/BOOT0 through transistors, 1 µF cap on NRST). The (rts, dtr) values in
// the sequences below are raw modem-line levels (true = line asserted); their
// order matters because the cap slows the NRST edge.

/// Run-baseline settle before asserting RESET in the bootloader-entry sequence.
pub const BOOT_PRIME: Duration = Duration::from_millis(10);
/// How long RESET is held asserted before BOOT0 is raised.
pub const BOOT_RESET_HOLD: Duration = Duration::from_millis(50);
/// Settle after raising BOOT0 + releasing RESET (lets the NRST cap ramp up). This is the hold of
/// the first bootloader-entry attempt; `flash::connect` doubles it on each retry, up to
/// [`BOOT_RELEASE_HOLD_MAX`].
pub const BOOT_RELEASE_HOLD: Duration = Duration::from_millis(50);
/// Cap on the BOOT0 hold of a bootloader-entry retry. 50 ms is an estimate against the RC ramp
/// of NRST (1 µF cap); a board whose ramp is slower (component tolerance, another bridge) would
/// miss the latch on every identical retry. Holding BOOT0 longer is harmless: once the ROM
/// bootloader runs, BOOT0 is not sampled again until the next reset.
pub const BOOT_RELEASE_HOLD_MAX: Duration = Duration::from_millis(400);
/// Settle after dropping BOOT0, before the `0x7F` init byte.
pub const BOOT_PRE_INIT: Duration = Duration::from_millis(50);
/// RESET pulse width for a reset into the application.
pub const RESET_PULSE: Duration = Duration::from_millis(100);
/// Post-reset settle so the application has booted before we talk to it.
pub const APP_BOOT: Duration = Duration::from_millis(150);
/// Settle after driving the run-state lines on open.
pub const RUN_SETTLE: Duration = Duration::from_millis(50);
/// Default read timeout for the bootloader protocol.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1000);

/// Why a serial port did not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenErrorKind {
    /// Another program holds it.
    Busy,
    /// It is not there (unplugged, or a name that never was).
    NotFound,
    /// The user may not open it (on Linux, usually not in the group `dialout`).
    Denied,
    /// Anything else, as the system words it.
    Other,
}

/// A serial port that did not open. Its text is the whole story (the port and the system's
/// reason), so that no caller loses the reason by printing only the outermost error.
#[derive(Debug, Clone, thiserror::Error)]
#[error("opening {port}: {reason}")]
pub struct OpenError {
    pub port: String,
    pub kind: OpenErrorKind,
    pub reason: String,
}

impl OpenError {
    /// What `serialport` says of a failed open of `port`, sorted.
    pub fn new(port: &str, error: &serialport::Error) -> Self {
        use serialport::ErrorKind as K;
        let kind = match error.kind() {
            // On Unix this kind is a held port alone: EBUSY from an exclusive open, or the advisory lock
            // (flock) of a program that takes only that one (its text has no "busy" in it).
            K::NoDevice if cfg!(unix) => OpenErrorKind::Busy,
            // On Windows it is a held port ("Access is denied", in the system's language) and a missing
            // one alike: the list of ports tells them apart.
            K::NoDevice if is_listed(port) => OpenErrorKind::Busy,
            K::NoDevice => OpenErrorKind::NotFound,
            K::Io(io::ErrorKind::NotFound) => OpenErrorKind::NotFound,
            K::Io(io::ErrorKind::PermissionDenied) => OpenErrorKind::Denied,
            _ => OpenErrorKind::Other,
        };
        Self {
            port: port.to_string(),
            kind,
            reason: error.to_string(),
        }
    }
}

fn is_listed(port: &str) -> bool {
    let name = port.trim_start_matches(r"\\.\");
    serialport::available_ports()
        .is_ok_and(|ports| ports.iter().any(|p| p.port_name.eq_ignore_ascii_case(name)))
}

/// Drive RTS and DTR to the run state (both asserted) and let them settle: merely opening a port must
/// not leave the chip held in reset by whatever level the bridge came up with.
///
/// DTR goes first: Windows opens a port with both lines off, and RTS alone is the RESET pulse. The
/// board would reboot at every open and miss what it is asked first. DTR alone only raises BOOT0,
/// which the chip reads at a reset.
pub fn set_run_state(port: &mut dyn SerialPort) -> serialport::Result<()> {
    port.write_data_terminal_ready(true)?;
    port.write_request_to_send(true)?;
    sleep(RUN_SETTLE);
    Ok(())
}

/// Pulse RESET with BOOT0 low, so that the chip starts the application in its main flash. Returns as
/// soon as RESET is released: the first byte of the boot is the caller's to read.
///
/// The input buffer is cleared while the chip is held in reset: what it sent before must not pass for
/// the new boot's output, and cleared after the release, the first bytes of the boot would go with it.
///
/// A line write that fails with RESET still asserted does not leave the board in reset: the run state
/// is restored (best effort) before the error is returned.
pub fn pulse_reset_into_app(port: &mut dyn SerialPort) -> serialport::Result<()> {
    let pulse = |port: &mut dyn SerialPort| {
        port.write_request_to_send(true)?;
        port.write_data_terminal_ready(false)?; // RESET asserted, BOOT0 low
        sleep(RESET_PULSE);
        let _ = port.clear(ClearBuffer::Input);
        port.write_request_to_send(false) // RESET released -> boot main flash
    };
    pulse(port).inspect_err(|_| {
        let _ = port.write_request_to_send(true);
        let _ = port.write_data_terminal_ready(true);
    })
}

pub struct Port {
    /// The bridge's latency timer, if this `Port` opened its handle itself and the system lets a
    /// program set it. Declared before `inner`: fields drop in this order, and the timer is put back
    /// through the handle, which must still be open.
    latency: Option<LatencyTimer>,
    inner: Box<dyn SerialPort>,
    /// Read timeout to restore on [`reset_timeout`](Port::reset_timeout).
    /// Captured the first time [`set_timeout`](Port::set_timeout) overrides the
    /// handle's timeout, so the engine's per-command overrides (e.g. the long
    /// erase timeout) are rolled back to whatever the handle actually had.
    saved_timeout: Option<Duration>,
}

impl Port {
    /// Open the port at the bootloader baud, 8 data bits, even parity, 1 stop
    /// bit, no flow control. RTS/DTR are immediately driven to the run state
    /// because USB-UART bridges assert both lines on open.
    pub fn open(path: &str) -> Result<Self> {
        let builder = serialport::new(path, target::BAUD)
            .data_bits(DataBits::Eight)
            .parity(Parity::Even)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(DEFAULT_TIMEOUT);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let (inner, latency) = {
            let port = builder.open_native().map_err(|e| OpenError::new(path, &e))?;
            let latency = crate::latency::of(&port, path);
            (Box::new(port), Some(latency))
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let (inner, latency) = (builder.open().map_err(|e| OpenError::new(path, &e))?, None);
        let mut port = Port {
            latency,
            inner,
            saved_timeout: None,
        };
        set_run_state(&mut *port.inner)?;
        Ok(port)
    }

    /// A handle that is open already, as it is.
    #[cfg(test)]
    pub(crate) fn from_handle(inner: Box<dyn SerialPort>) -> Self {
        Port {
            latency: None,
            inner,
            saved_timeout: None,
        }
    }

    /// Override the read timeout, remembering the handle's current timeout the
    /// first time so [`reset_timeout`](Self::reset_timeout) can restore it.
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<()> {
        if self.saved_timeout.is_none() {
            self.saved_timeout = Some(self.inner.timeout());
        }
        self.inner.set_timeout(timeout)?;
        Ok(())
    }

    /// Restore the read timeout that was in effect before the last
    /// [`set_timeout`](Self::set_timeout) override (falling back to
    /// [`DEFAULT_TIMEOUT`] if none was captured).
    pub fn reset_timeout(&mut self) -> Result<()> {
        let restore = self.saved_timeout.take().unwrap_or(DEFAULT_TIMEOUT);
        self.inner.set_timeout(restore)?;
        Ok(())
    }

    /// Have the USB bridge hand over short answers sooner, or as usual again (the `latency` module):
    /// for a run of many short exchanges, like a flash. Best effort: without the setting (another
    /// bridge) nothing changes.
    pub(crate) fn set_quick_answers(&mut self, quick: bool) {
        if let Some(timer) = &mut self.latency {
            if quick {
                timer.shorten();
            } else {
                timer.restore();
            }
        }
    }

    /// Set the RTS line (`true` = asserted).
    fn set_rts(&mut self, level: bool) -> Result<()> {
        self.inner.write_request_to_send(level)?;
        Ok(())
    }

    /// Set the DTR line (`true` = asserted).
    fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.inner.write_data_terminal_ready(level)?;
        Ok(())
    }

    /// Drive RTS/DTR together (RTS first).
    pub fn set_lines(&mut self, rts: bool, dtr: bool) -> Result<()> {
        self.set_rts(rts)?;
        self.set_dtr(dtr)?;
        Ok(())
    }

    /// Drive the chip into the system bootloader. The per-line write order is
    /// deliberate: with the 1 µF cap on NRST the transient ordering of each
    /// (rts,dtr) change matters.
    ///
    /// (T,F) asserts RESET; switching to (F,T) raises BOOT0 while RESET releases;
    /// the cap delays the NRST rise so BOOT0 is high when the chip latches it,
    /// selecting system memory. (F,F) then drops BOOT0 (harmless once latched).
    pub fn reset_into_bootloader(&mut self) -> Result<()> {
        self.reset_into_bootloader_with_hold(BOOT_RELEASE_HOLD)
    }

    /// [`reset_into_bootloader`](Self::reset_into_bootloader) holding BOOT0 high for
    /// `release_hold` after RESET is released, instead of [`BOOT_RELEASE_HOLD`]. The same line
    /// sequence; `flash::connect` lengthens the hold on each retry (see
    /// [`BOOT_RELEASE_HOLD_MAX`]).
    pub fn reset_into_bootloader_with_hold(&mut self, release_hold: Duration) -> Result<()> {
        self.clear_buffers()?;
        self.set_rts(true)?;
        self.set_dtr(true)?; // run baseline
        sleep(BOOT_PRIME);
        // From here NRST is driven low (RESET asserted). If a modem-line write
        // fails mid-sequence, don't leave the device held in reset: best-effort
        // restore the run state before surfacing the original error.
        self.drive_into_bootloader(release_hold).inspect_err(|_| {
            let _ = self.set_lines(true, true);
        })
    }

    /// The RESET-asserted tail of [`reset_into_bootloader`](Self::reset_into_bootloader).
    /// Split out so its caller can restore the run state if any line write fails
    /// while NRST is held low.
    fn drive_into_bootloader(&mut self, release_hold: Duration) -> Result<()> {
        self.set_rts(true)?;
        self.set_dtr(false)?; // RESET asserted
        sleep(BOOT_RESET_HOLD);
        self.set_dtr(true)?;
        self.set_rts(false)?; // BOOT0 high + RESET released (cap ramp)
        sleep(release_hold);
        self.set_dtr(false)?; // BOOT0 low (already in bootloader)
        sleep(BOOT_PRE_INIT);
        self.clear_input()?;
        Ok(())
    }

    /// Pulse RESET with BOOT0 low so the chip boots the main flash application,
    /// then wait [`APP_BOOT`] for it to come up before returning.
    pub fn reset_into_app(&mut self) -> Result<()> {
        pulse_reset_into_app(&mut *self.inner)?;
        sleep(APP_BOOT);
        Ok(())
    }

    pub fn clear_input(&mut self) -> Result<()> {
        self.inner.clear(ClearBuffer::Input)?;
        Ok(())
    }

    fn clear_buffers(&mut self) -> Result<()> {
        self.inner.clear(ClearBuffer::Input)?;
        self.inner.clear(ClearBuffer::Output)?;
        Ok(())
    }

    pub fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        self.inner.write_all(buf)?;
        self.inner.flush()?;
        Ok(())
    }

    /// Read exactly `buf.len()` bytes, honouring the configured read timeout.
    ///
    /// The serialport timeout is *per-`read`*, so it restarts on every call that
    /// returns data; a byte-at-a-time trickle would otherwise stretch an
    /// N-byte read without any wall-clock bound. So this also enforces an
    /// overall deadline scaled to the request size (one per-read timeout budget
    /// per byte, with the per-read timeout as a floor) and returns
    /// [`Error::Timeout`] once it is exceeded, regardless of trickle.
    pub fn read_exact_buf(&mut self, buf: &mut [u8], context: &str) -> Result<()> {
        let per_read = self.inner.timeout();
        let budget = per_read.saturating_mul(buf.len().max(1) as u32);
        let deadline = Instant::now() + budget;
        let mut filled = 0;
        while filled < buf.len() {
            if Instant::now() >= deadline {
                return Err(Error::Timeout {
                    context: context.to_string(),
                });
            }
            match self.inner.read(&mut buf[filled..]) {
                Ok(0) => {
                    return Err(Error::Timeout {
                        context: context.to_string(),
                    });
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    return Err(Error::Timeout {
                        context: context.to_string(),
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    pub fn read_byte(&mut self, context: &str) -> Result<u8> {
        let mut b = [0u8; 1];
        self.read_exact_buf(&mut b, context)?;
        Ok(b[0])
    }
}

impl crate::bootloader::Transport for Port {
    fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        Port::write_all(self, buf)
    }

    fn read_exact_buf(&mut self, buf: &mut [u8], context: &str) -> Result<()> {
        Port::read_exact_buf(self, buf, context)
    }

    fn clear_input(&mut self) -> Result<()> {
        Port::clear_input(self)
    }

    fn set_timeout(&mut self, timeout: Duration) -> Result<()> {
        Port::set_timeout(self, timeout)
    }

    fn reset_timeout(&mut self) -> Result<()> {
        Port::reset_timeout(self)
    }

    fn read_byte(&mut self, context: &str) -> Result<u8> {
        Port::read_byte(self, context)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fake_stm32::FakeStm32;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// Shared, inspectable state for [`FakePort`]; the test keeps a clone of
    /// the `Arc` to observe what the `Port` did to a moved-in handle. Also used
    /// by the flash-engine tests (`flash.rs`) to drive `flash()` end to end.
    #[derive(Default)]
    pub(crate) struct FakeState {
        pub(crate) timeout: Duration,
        /// Recorded modem-line writes as `('R'|'D', level)`, in order. The
        /// failing write (see `fail_line_write_at`) is not recorded.
        pub(crate) lines: Vec<(char, bool)>,
        /// Count of modem-line writes attempted so far.
        pub(crate) line_writes: usize,
        /// 1-based index of the modem-line write that should return an error
        /// (to simulate a mid-sequence line-write failure), or `None`.
        pub(crate) fail_line_write_at: Option<usize>,
        /// Scripted reply bytes, served one per `read` before falling back to
        /// `FakePort::read_fill`.
        pub(crate) replies: VecDeque<u8>,
        /// Every byte written to the port, in order.
        pub(crate) written: Vec<u8>,
        /// A simulated chip behind the port ([`FakeStm32`]). When set, it receives every byte
        /// written and every modem-line write, its replies are what `read` returns (`replies`
        /// and `read_fill` are unused), and a read with no reply pending times out, like a real
        /// port in front of a silent device.
        pub(crate) device: Option<FakeStm32>,
        /// What the next `read`s return before anything above: an error of a kind, or (`None`) the
        /// zero bytes of an unplugged device.
        pub(crate) read_faults: VecDeque<Option<io::ErrorKind>>,
        /// Which buffers were cleared, in order.
        pub(crate) cleared: Vec<ClearBuffer>,
    }

    /// A scriptable in-memory [`SerialPort`] for exercising `Port`'s timeout
    /// bookkeeping, reset-line recovery, and read deadline without hardware.
    pub(crate) struct FakePort {
        state: Arc<Mutex<FakeState>>,
        /// Sleep before each `read` returns a byte (models a slow trickle).
        read_delay: Duration,
        /// Byte value each `read` yields.
        read_fill: u8,
    }

    impl FakePort {
        pub(crate) fn new(state: Arc<Mutex<FakeState>>) -> Self {
            FakePort {
                state,
                read_delay: Duration::ZERO,
                read_fill: 0,
            }
        }

        fn record_line(&mut self, which: char, level: bool) -> serialport::Result<()> {
            let mut s = self.state.lock().unwrap();
            s.line_writes += 1;
            if Some(s.line_writes) == s.fail_line_write_at {
                return Err(serialport::Error::new(
                    serialport::ErrorKind::Io(io::ErrorKind::Other),
                    "simulated modem-line write failure",
                ));
            }
            s.lines.push((which, level));
            if let Some(device) = s.device.as_mut() {
                device.set_line(which, level);
            }
            Ok(())
        }
    }

    impl Read for FakePort {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.read_delay.is_zero() {
                sleep(self.read_delay);
            }
            if buf.is_empty() {
                return Ok(0);
            }
            let mut s = self.state.lock().unwrap();
            match s.read_faults.pop_front() {
                Some(Some(kind)) => return Err(kind.into()),
                Some(None) => return Ok(0),
                None => {}
            }
            if let Some(device) = s.device.as_mut() {
                buf[0] = device
                    .reply()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
                return Ok(1);
            }
            buf[0] = s.replies.pop_front().unwrap_or(self.read_fill);
            Ok(1)
        }
    }

    impl Write for FakePort {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut s = self.state.lock().unwrap();
            s.written.extend_from_slice(buf);
            if let Some(device) = s.device.as_mut() {
                device.receive(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SerialPort for FakePort {
        fn name(&self) -> Option<String> {
            None
        }
        fn baud_rate(&self) -> serialport::Result<u32> {
            Ok(target::BAUD)
        }
        fn data_bits(&self) -> serialport::Result<DataBits> {
            Ok(DataBits::Eight)
        }
        fn flow_control(&self) -> serialport::Result<FlowControl> {
            Ok(FlowControl::None)
        }
        fn parity(&self) -> serialport::Result<Parity> {
            Ok(Parity::Even)
        }
        fn stop_bits(&self) -> serialport::Result<StopBits> {
            Ok(StopBits::One)
        }
        fn timeout(&self) -> Duration {
            self.state.lock().unwrap().timeout
        }
        fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
            Ok(())
        }
        fn set_data_bits(&mut self, _: DataBits) -> serialport::Result<()> {
            Ok(())
        }
        fn set_flow_control(&mut self, _: FlowControl) -> serialport::Result<()> {
            Ok(())
        }
        fn set_parity(&mut self, _: Parity) -> serialport::Result<()> {
            Ok(())
        }
        fn set_stop_bits(&mut self, _: StopBits) -> serialport::Result<()> {
            Ok(())
        }
        fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()> {
            self.state.lock().unwrap().timeout = timeout;
            Ok(())
        }
        fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()> {
            self.record_line('R', level)
        }
        fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()> {
            self.record_line('D', level)
        }
        fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
            Ok(false)
        }
        fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
            Ok(false)
        }
        fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
            Ok(false)
        }
        fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
            Ok(false)
        }
        fn bytes_to_read(&self) -> serialport::Result<u32> {
            Ok(0)
        }
        fn bytes_to_write(&self) -> serialport::Result<u32> {
            Ok(0)
        }
        fn clear(&self, buffer: ClearBuffer) -> serialport::Result<()> {
            let mut s = self.state.lock().unwrap();
            s.cleared.push(buffer);
            if matches!(buffer, ClearBuffer::Input | ClearBuffer::All)
                && let Some(device) = s.device.as_mut()
            {
                device.clear_replies();
            }
            Ok(())
        }
        fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
            Err(serialport::Error::new(
                serialport::ErrorKind::Unknown,
                "try_clone unsupported in tests",
            ))
        }
        fn set_break(&self) -> serialport::Result<()> {
            Ok(())
        }
        fn clear_break(&self) -> serialport::Result<()> {
            Ok(())
        }
    }

    fn port_with(state: Arc<Mutex<FakeState>>) -> Port {
        Port::from_handle(Box::new(FakePort::new(state)))
    }

    /// A port whose next `read` meets `fault` (see [`FakeState::read_faults`]), then answers 0x79.
    fn faulty_port(fault: Option<io::ErrorKind>) -> Port {
        let (port, state) = fake_port(&[0x79]);
        state.lock().unwrap().read_faults.push_back(fault);
        port
    }

    /// A port that did not open says so whole, and why in a form the callers can act on.
    #[test]
    fn a_failed_open_is_sorted_by_its_reason() {
        use serialport::ErrorKind as K;
        let kind = |kind, text: &str| OpenError::new("/dev/gone", &serialport::Error::new(kind, text)).kind;
        let busy = if cfg!(unix) {
            OpenErrorKind::Busy
        } else {
            OpenErrorKind::NotFound
        };
        assert_eq!(kind(K::NoDevice, "Device or resource busy"), busy);
        assert_eq!(
            kind(K::NoDevice, "Unable to acquire exclusive lock on serial port"),
            busy
        );
        assert_eq!(
            kind(K::Io(io::ErrorKind::NotFound), "No such file or directory"),
            OpenErrorKind::NotFound
        );
        assert_eq!(
            kind(K::Io(io::ErrorKind::PermissionDenied), "Permission denied"),
            OpenErrorKind::Denied
        );
        assert_eq!(kind(K::Unknown, "Device not configured"), OpenErrorKind::Other);
        let e = OpenError::new(
            "/dev/x",
            &serialport::Error::new(K::NoDevice, "Device or resource busy"),
        );
        assert_eq!(e.to_string(), "opening /dev/x: Device or resource busy");
    }

    /// An exact read goes on after a signal, and says what it waited for when nothing came.
    #[test]
    fn an_exact_read_survives_a_signal_and_no_other_fault() {
        use io::ErrorKind::*;
        assert_eq!(
            faulty_port(Some(Interrupted)).read_byte("the reply").unwrap(),
            0x79
        );
        for silent in [None, Some(TimedOut)] {
            let err = faulty_port(silent).read_byte("the reply").unwrap_err();
            assert!(
                matches!(&err, Error::Timeout { context } if context == "the reply"),
                "{err:?}"
            );
        }
        assert!(matches!(
            faulty_port(Some(BrokenPipe)).read_byte("the reply"),
            Err(Error::Io(_))
        ));
    }

    /// What the bootloader engine does to its transport reaches the port itself.
    #[test]
    fn the_engine_s_transport_is_the_port() {
        use crate::bootloader::Transport;
        let (mut port, state) = fake_port(&[]);
        Transport::clear_input(&mut port).unwrap();
        assert_eq!(state.lock().unwrap().cleared, [ClearBuffer::Input]);
        port.clear_buffers().unwrap();
        assert_eq!(
            state.lock().unwrap().cleared[1..],
            [ClearBuffer::Input, ClearBuffer::Output]
        );
        Transport::set_timeout(&mut port, Duration::from_secs(9)).unwrap();
        assert_eq!(state.lock().unwrap().timeout, Duration::from_secs(9));
        Transport::reset_timeout(&mut port).unwrap();
        assert_eq!(state.lock().unwrap().timeout, DEFAULT_TIMEOUT);
    }

    /// A `Port` over the in-memory `FakePort` with `replies` scripted as the device's answers
    /// (anything past them reads as 0x00, i.e. a protocol error), plus the shared state to
    /// inspect afterwards (the bytes written, the modem-line history). The engine tests in
    /// `flash`, `chip` and `rdp` drive their entry points end to end through it.
    pub(crate) fn fake_port(replies: &[u8]) -> (Port, Arc<Mutex<FakeState>>) {
        let state = Arc::new(Mutex::new(FakeState {
            timeout: DEFAULT_TIMEOUT,
            replies: replies.iter().copied().collect(),
            ..Default::default()
        }));
        (port_with(state.clone()), state)
    }

    /// A `Port` over the in-memory `FakePort` with the simulated chip `device` behind it (see
    /// [`FakeStm32`]): the engine tests drive `flash`, `erase` and `rdp` end to end against it,
    /// then inspect the wire (`written`, `lines`) and the chip (`device`: its flash, its op log).
    pub(crate) fn device_port(device: FakeStm32) -> (Port, Arc<Mutex<FakeState>>) {
        let state = Arc::new(Mutex::new(FakeState {
            timeout: DEFAULT_TIMEOUT,
            device: Some(device),
            ..Default::default()
        }));
        (port_with(state.clone()), state)
    }

    /// Give `port` a latency timer whose settings are recorded.
    pub(crate) fn record_latency(port: &mut Port) -> Arc<Mutex<Vec<crate::latency::tests::Call>>> {
        let (timer, calls) = crate::latency::tests::recorded(false);
        port.latency = Some(timer);
        calls
    }

    /// The raw modem-line writes of `Port::reset_into_bootloader`, pinned: the run baseline
    /// (T,T), RESET asserted (T,F), the transient (T,T) while DTR rises before RTS falls, BOOT0
    /// high with RESET released (F,T), then BOOT0 low (F,F). Tuned for the 1 µF cap on NRST; a
    /// reordering is a hardware change and must fail here first.
    pub(crate) const BOOTLOADER_ENTRY_LINES: [(char, bool); 7] = [
        ('R', true),
        ('D', true),
        ('R', true),
        ('D', false),
        ('D', true),
        ('R', false),
        ('D', false),
    ];

    /// The line states `(rts, dtr)` after each write of [`BOOTLOADER_ENTRY_LINES`], from the run
    /// state: (T,T) -> (T,F) -> (T,T) -> (F,T) -> (F,F).
    #[test]
    fn reset_into_bootloader_line_sequence_is_pinned() {
        let (mut port, state) = device_port(FakeStm32::new(0x447, 192));
        port.reset_into_bootloader().unwrap();
        let st = state.lock().unwrap();
        assert_eq!(st.lines, BOOTLOADER_ENTRY_LINES);
        let (mut rts, mut dtr) = (true, true);
        let mut states = vec![(rts, dtr)];
        for &(which, level) in &st.lines {
            match which {
                'R' => rts = level,
                _ => dtr = level,
            }
            if states.last() != Some(&(rts, dtr)) {
                states.push((rts, dtr));
            }
        }
        assert_eq!(
            states,
            [
                (true, true),
                (true, false),
                (true, true),
                (false, true),
                (false, false)
            ]
        );
        // The simulated circuit latched BOOT0 high: the ROM bootloader awaits 0x7F.
        assert!(st.device.as_ref().unwrap().in_bootloader());

        // A retry's longer BOOT0 hold drives exactly the same lines.
        drop(st);
        port.reset_into_bootloader_with_hold(BOOT_RELEASE_HOLD_MAX)
            .unwrap();
        let st = state.lock().unwrap();
        assert_eq!(st.lines[BOOTLOADER_ENTRY_LINES.len()..], BOOTLOADER_ENTRY_LINES);
    }

    /// The reset into the application: RESET asserted with BOOT0 low, then released; the
    /// simulated chip boots its application.
    #[test]
    fn reset_into_app_line_sequence_is_pinned() {
        let (mut port, state) = device_port(FakeStm32::new(0x447, 192));
        port.reset_into_bootloader().unwrap();
        port.reset_into_app().unwrap();
        let st = state.lock().unwrap();
        assert_eq!(
            st.lines[BOOTLOADER_ENTRY_LINES.len()..],
            [('R', true), ('D', false), ('R', false)]
        );
        // What the chip sent before the reset is gone.
        assert_eq!(st.cleared.last(), Some(&ClearBuffer::Input));
        assert!(st.device.as_ref().unwrap().running_app());
    }

    /// C2: the handle's own timeout survives the engine's per-command
    /// override: `reset_timeout` restores what `set_timeout` stashed, not the
    /// global `DEFAULT_TIMEOUT`.
    #[test]
    fn reset_timeout_restores_the_handles_own_timeout() {
        let caller_timeout = Duration::from_secs(7);
        let state = Arc::new(Mutex::new(FakeState {
            timeout: caller_timeout,
            ..Default::default()
        }));
        let mut port = port_with(state.clone());

        // Engine overrides the timeout for a slow command …
        port.set_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(state.lock().unwrap().timeout, Duration::from_secs(30));

        // … then rolls it back to the handle's own timeout, not DEFAULT_TIMEOUT.
        port.reset_timeout().unwrap();
        assert_eq!(state.lock().unwrap().timeout, caller_timeout);
        assert_ne!(caller_timeout, DEFAULT_TIMEOUT, "test would be vacuous");
    }

    /// Without a prior `set_timeout`, `reset_timeout` falls back to the global
    /// default (nothing was stashed to restore).
    #[test]
    fn reset_timeout_falls_back_to_default_when_nothing_stashed() {
        let state = Arc::new(Mutex::new(FakeState {
            timeout: Duration::from_secs(7),
            ..Default::default()
        }));
        let mut port = port_with(state.clone());
        port.reset_timeout().unwrap();
        assert_eq!(state.lock().unwrap().timeout, DEFAULT_TIMEOUT);
    }

    /// C3: if a modem-line write fails after RESET is asserted, the device is
    /// not left held in reset: the run state `(T,T)` is restored best-effort
    /// before the original error propagates.
    #[test]
    fn reset_into_bootloader_recovers_run_state_on_line_failure() {
        // Fail the 5th line write: set_rts(t), set_dtr(t) [run baseline],
        // set_rts(t), set_dtr(f) [RESET asserted], set_dtr(t) <- fails here.
        let state = Arc::new(Mutex::new(FakeState {
            timeout: DEFAULT_TIMEOUT,
            fail_line_write_at: Some(5),
            ..Default::default()
        }));
        let mut port = port_with(state.clone());
        let err = port.reset_into_bootloader().unwrap_err();
        assert!(matches!(err, Error::Serial(_)), "got {err:?}");

        let lines = &state.lock().unwrap().lines;
        assert_eq!(
            &lines[lines.len() - 2..],
            &[('R', true), ('D', true)],
            "run state restored after the failed write"
        );
    }

    /// C3: same guarantee for the reset-into-app pulse.
    #[test]
    fn reset_into_app_recovers_run_state_on_line_failure() {
        // Pulse writes: set_rts(t), set_dtr(f) [RESET asserted], set_rts(f)
        // [release] <- fail the 3rd, leaving the part held in reset.
        let state = Arc::new(Mutex::new(FakeState {
            timeout: DEFAULT_TIMEOUT,
            fail_line_write_at: Some(3),
            ..Default::default()
        }));
        let mut port = port_with(state.clone());
        let err = port.reset_into_app().unwrap_err();
        assert!(matches!(err, Error::Serial(_)), "got {err:?}");

        let lines = &state.lock().unwrap().lines;
        assert_eq!(
            &lines[lines.len() - 2..],
            &[('R', true), ('D', true)],
            "run state restored after the failed write"
        );
    }

    /// C4: a slow trickle (each `read` returns a byte within the per-read
    /// timeout) cannot make an N-byte read run past the overall wall-clock
    /// deadline; it returns `Timeout` instead of blocking indefinitely.
    #[test]
    fn read_exact_buf_enforces_overall_deadline_under_trickle() {
        let state = Arc::new(Mutex::new(FakeState::default()));
        let mut fake = FakePort::new(state.clone());
        fake.read_delay = Duration::from_millis(10); // > the per-byte budget
        let mut port = Port::from_handle(Box::new(fake));

        // per-read timeout 1 ms, 4 bytes -> overall budget ~4 ms. Each 10 ms
        // read makes progress but blows the deadline after the first byte.
        port.set_timeout(Duration::from_millis(1)).unwrap();
        let mut buf = [0u8; 4];
        let err = port.read_exact_buf(&mut buf, "trickle").unwrap_err();
        assert!(matches!(err, Error::Timeout { .. }), "got {err:?}");
    }

    /// A read that comfortably fits the budget still succeeds and fills the buf.
    #[test]
    fn read_exact_buf_succeeds_within_budget() {
        let state = Arc::new(Mutex::new(FakeState::default()));
        let mut fake = FakePort::new(state.clone());
        fake.read_fill = 0x79;
        let mut port = Port::from_handle(Box::new(fake));
        port.set_timeout(Duration::from_secs(1)).unwrap();
        let mut buf = [0u8; 4];
        port.read_exact_buf(&mut buf, "fast").unwrap();
        assert_eq!(buf, [0x79; 4]);
    }
}
