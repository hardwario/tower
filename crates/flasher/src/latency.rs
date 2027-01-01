//! The latency timer of an FTDI USB-UART bridge (the FT231X of the Core Module r2 and the Radio
//! Dongle), shortened while flashing.
//!
//! The bridge hands received bytes to the host when it has a full USB packet (62 bytes) or when
//! this timer runs out, 16 ms by default. The bootloader's acknowledgements are single bytes, three
//! for every 256 bytes written and three for every 256 read back, so with the default most of a
//! flash is spent waiting for this timer: 147 KB take 95 s, and 48 s with it at 2 ms. The speed on the
//! wire is the same (115200 baud, the most ST documents for the bootloader); the answers only reach
//! the host sooner.
//!
//! Best effort: a port without this setting (another bridge, a denied call) flashes as fast as it
//! always did, and nothing is reported.
//!
//! - **macOS:** `IOSSDATALAT` on the open port, 2 ms ([`QUICK_MS`]), the shortest FTDI documents
//!   (`FT_SetLatencyTimer`: 2 to 255 ms). `<IOKit/serial/ioss.h>` calls the value microseconds, but
//!   Apple's FTDI driver takes it as milliseconds and keeps its low byte: 1000 became 232 ms
//!   (measured). A driver that does mean microseconds is as quick with 2, and stays quick with the
//!   16 of [`restore`](LatencyTimer::restore), which harms nothing. Only sent to FTDI's vendor id,
//!   the one whose driver was measured.
//! - **Linux:** the kernel's low-latency flag (`TIOCSSERIAL`), which `ftdi_sio` turns into 1 ms. It
//!   is the one way open to a user without root (`latency_timer` in sysfs belongs to root), and it
//!   has no other value.
//! - **Windows:** nothing. The timer is a setting of FTDI's driver there (Device Manager, the port's
//!   Advanced settings), which only an administrator can change.
//!
//! The setting belongs to the bridge, not to the open port: it outlives the program, until it is set
//! again or the board is unplugged. So [`LatencyTimer`] puts it back when the flash is over, however
//! it ended, and once more when it is dropped. Only a killed program (Ctrl-C) leaves it short, which
//! costs a little USB traffic and nothing else. On macOS the next flash puts it back; on Linux that one
//! finds it short, takes it for the user's choice, and leaves it.

use std::io;

/// The short setting on macOS, in milliseconds: the shortest FTDI documents. 1 ms works too and
/// saves 3 s more of a 48 s flash, not worth leaving the documented range for.
#[cfg(target_os = "macos")]
const QUICK_MS: u64 = 2;

/// FTDI's default, in milliseconds, which macOS cannot tell us (`IOSSDATALAT` only writes).
#[cfg(target_os = "macos")]
const DEFAULT_MS: u64 = 16;

/// The system's side of the timer.
pub(crate) trait Setting: Send {
    /// Make the timer short.
    fn shorten(&mut self) -> io::Result<()>;
    /// Give it back the value it had before [`shorten`](Self::shorten).
    fn restore(&mut self) -> io::Result<()>;
}

/// The timer of one open port, put back when dropped. It uses the port's file descriptor without
/// owning it, so it must be dropped before the port is closed ([`Port`](crate::port::Port) declares
/// it first).
pub(crate) struct LatencyTimer {
    setting: Box<dyn Setting>,
    short: bool,
}

impl LatencyTimer {
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    pub(crate) fn new(setting: Box<dyn Setting>) -> Self {
        LatencyTimer {
            setting,
            short: false,
        }
    }

    /// Make the timer short until [`restore`](Self::restore).
    pub(crate) fn shorten(&mut self) {
        if !self.short {
            self.short = self.setting.shorten().is_ok();
        }
    }

    /// Put the timer back, if [`shorten`](Self::shorten) changed it.
    pub(crate) fn restore(&mut self) {
        if std::mem::take(&mut self.short) {
            let _ = self.setting.restore();
        }
    }
}

impl Drop for LatencyTimer {
    fn drop(&mut self) {
        self.restore();
    }
}

/// The timer of the port opened as `path`.
#[cfg(target_os = "macos")]
pub(crate) fn of(port: &serialport::TTYPort, path: &str) -> LatencyTimer {
    use std::os::fd::AsRawFd;
    LatencyTimer::new(Box::new(macos::DataLatency {
        fd: port.as_raw_fd(),
        path: path.to_string(),
    }))
}

/// The timer of the port opened as `path`.
#[cfg(target_os = "linux")]
pub(crate) fn of(port: &serialport::TTYPort, _path: &str) -> LatencyTimer {
    use std::os::fd::AsRawFd;
    LatencyTimer::new(Box::new(linux::LowLatency {
        fd: port.as_raw_fd(),
        already: false,
    }))
}

#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "the setting is an ioctl")]
mod macos {
    use std::io;
    use std::os::fd::RawFd;

    use serialport::SerialPortType;

    use super::{DEFAULT_MS, QUICK_MS, Setting};

    /// `IOSSDATALAT` of `<IOKit/serial/ioss.h>`: `_IOW('T', 0, unsigned long)`.
    const IOSSDATALAT: libc::c_ulong = 0x8008_5400;

    /// The USB vendor id of FTDI's bridges.
    const FTDI: u16 = 0x0403;

    pub(super) struct DataLatency {
        pub(super) fd: RawFd,
        /// The port's path, to look its USB vendor up by.
        pub(super) path: String,
    }

    impl DataLatency {
        fn is_ftdi(&self) -> bool {
            serialport::available_ports().is_ok_and(|ports| {
                ports.iter().any(|p| {
                    p.port_name == self.path
                        && matches!(&p.port_type, SerialPortType::UsbPort(usb) if usb.vid == FTDI)
                })
            })
        }

        fn set(&self, value: u64) -> io::Result<()> {
            let value: libc::c_ulong = value;
            // SAFETY: the request reads one `unsigned long` through the pointer, which is valid for
            // the call; `fd` is the port's (see `LatencyTimer`), and a closed one is only an error.
            if unsafe { libc::ioctl(self.fd, IOSSDATALAT, &raw const value) } == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Setting for DataLatency {
        fn shorten(&mut self) -> io::Result<()> {
            if !self.is_ftdi() {
                return Err(io::ErrorKind::Unsupported.into());
            }
            self.set(QUICK_MS)
        }

        fn restore(&mut self) -> io::Result<()> {
            self.set(DEFAULT_MS)
        }
    }
}

#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "the setting is an ioctl")]
mod linux {
    use std::io;
    use std::os::fd::RawFd;

    use super::Setting;

    /// `ASYNC_LOW_LATENCY` of `<linux/tty_flags.h>`.
    const ASYNC_LOW_LATENCY: libc::c_int = 1 << 13;

    /// `struct serial_struct` of `<linux/serial.h>`, which libc has no type for.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SerialStruct {
        kind: libc::c_int,
        line: libc::c_int,
        port: libc::c_uint,
        irq: libc::c_int,
        flags: libc::c_int,
        xmit_fifo_size: libc::c_int,
        custom_divisor: libc::c_int,
        baud_base: libc::c_int,
        close_delay: libc::c_ushort,
        io_type: libc::c_char,
        reserved: [libc::c_char; 1],
        hub6: libc::c_int,
        closing_wait: libc::c_ushort,
        closing_wait2: libc::c_ushort,
        iomem_base: *mut libc::c_uchar,
        iomem_reg_shift: libc::c_ushort,
        port_high: libc::c_uint,
        iomap_base: libc::c_ulong,
    }

    // The kernel writes this many bytes through the pointer of TIOCGSERIAL.
    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(size_of::<SerialStruct>() == 72);
    #[cfg(target_pointer_width = "32")]
    const _: () = assert!(size_of::<SerialStruct>() == 60);

    pub(super) struct LowLatency {
        pub(super) fd: RawFd,
        /// Whether the flag was set before us, so it is not ours to clear.
        pub(super) already: bool,
    }

    impl LowLatency {
        /// Set or clear the flag, leaving every other field as the driver has it. Returns
        /// whether it was set.
        fn set(&self, on: bool) -> io::Result<bool> {
            // SAFETY: every field is an integer or a raw pointer, for which zero is a value.
            let mut serial: SerialStruct = unsafe { std::mem::zeroed() };
            // SAFETY: the kernel fills one `serial_struct` (its size is checked above) through the
            // pointer, which is valid for the call; `fd` is the port's (see `LatencyTimer`), and a
            // closed one is only an error.
            if unsafe { libc::ioctl(self.fd, libc::TIOCGSERIAL, &raw mut serial) } == -1 {
                return Err(io::Error::last_os_error());
            }
            let was = serial.flags & ASYNC_LOW_LATENCY != 0;
            if was == on {
                return Ok(was);
            }
            serial.flags ^= ASYNC_LOW_LATENCY;
            // SAFETY: as above; the kernel only reads it.
            if unsafe { libc::ioctl(self.fd, libc::TIOCSSERIAL, &raw const serial) } == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(was)
        }
    }

    impl Setting for LowLatency {
        fn shorten(&mut self) -> io::Result<()> {
            self.already = self.set(true)?;
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            if !self.already {
                self.set(false)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What a [`LatencyTimer`] did to its setting, in order.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Call {
        Shorten,
        Restore,
    }

    struct Recorded {
        calls: Arc<Mutex<Vec<Call>>>,
        refuse: bool,
    }

    impl Setting for Recorded {
        fn shorten(&mut self) -> io::Result<()> {
            self.calls.lock().unwrap().push(Call::Shorten);
            if self.refuse {
                return Err(io::ErrorKind::Unsupported.into());
            }
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            self.calls.lock().unwrap().push(Call::Restore);
            Ok(())
        }
    }

    /// A timer over a recorded setting; `refuse` makes it one that cannot be set.
    pub(crate) fn recorded(refuse: bool) -> (LatencyTimer, Arc<Mutex<Vec<Call>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let timer = LatencyTimer::new(Box::new(Recorded {
            calls: calls.clone(),
            refuse,
        }));
        (timer, calls)
    }

    #[test]
    fn the_timer_is_put_back_once() {
        let (mut timer, calls) = recorded(false);
        timer.shorten();
        timer.shorten();
        timer.restore();
        timer.restore();
        drop(timer);
        assert_eq!(*calls.lock().unwrap(), [Call::Shorten, Call::Restore]);
    }

    #[test]
    fn a_dropped_timer_is_put_back() {
        let (mut timer, calls) = recorded(false);
        timer.shorten();
        drop(timer);
        assert_eq!(*calls.lock().unwrap(), [Call::Shorten, Call::Restore]);
    }

    /// Nothing was changed, so nothing is put back (an unknown bridge never gets a value).
    #[test]
    fn a_refused_or_untouched_timer_is_left_alone() {
        let (mut timer, calls) = recorded(true);
        timer.shorten();
        timer.restore();
        drop(timer);
        assert_eq!(*calls.lock().unwrap(), [Call::Shorten]);

        let (timer, calls) = recorded(false);
        drop(timer);
        assert!(calls.lock().unwrap().is_empty());
    }
}
