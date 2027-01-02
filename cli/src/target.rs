//! Where the bootloader commands (`tower flash` / `erase` / `chip` / `reset`) reach the STM32 ROM
//! bootloader: through a serial port (the UART bootloader behind the board's USB-UART bridge,
//! entered by the bridge's RTS/DTR: a Core Module r2, a Radio Dongle) or through USB DFU (a Core
//! Module r1.x, which has no bridge; tower-flasher's `dfu`).
//!
//! A running Core Module r1.x is rebooted into it over its console (`tower_host::dfu`), which erases the
//! start of its application: only for the commands that rewrite the flash anyway ([`Entry::Erasing`]).

use anyhow::{Context, Result, bail};
use tower_host::dfu::{self, BUTTONS, DeviceInfo, EnterError, Step};
use tower_host::port::PickError;

/// The hint for a user with neither a serial port nor a DFU device, or a board that did not come
/// back as one.
pub(crate) const MANUAL_DFU_HINT: &str = "a Core Module r1.x without TOWER firmware enters its USB DFU \
     bootloader by hand: hold BOOT, press and release RESET, release BOOT";

/// The ROM bootloader a command talks to.
pub(crate) enum Target {
    /// The UART bootloader through this serial port.
    Serial(String),
    /// A USB DFU bootloader (boxed: what Windows tells of a device is large).
    Dfu { device: Box<DeviceInfo> },
}

impl Target {
    /// `dfu:<location>` or the serial port, for messages.
    pub(crate) fn label(&self) -> String {
        match self {
            Target::Serial(p) => p.clone(),
            Target::Dfu { device, .. } => format!("dfu:{}", device.location()),
        }
    }
}

/// What a command may do to get a Core Module r1 running TOWER firmware into its DFU bootloader.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Reboot it into DFU over its console, erasing the start of its application: for the
    /// commands that rewrite the flash (`flash`, `erase`).
    Erasing,
    /// Never: a read-only command (`chip`) asks for the buttons instead.
    Refuse,
    /// Leave the console as the target (`reset`: it emulates the reset lines itself).
    Console,
}

/// Pick the bootloader for a command. `-d dfu` takes the sole DFU device, `-d dfu:<location>`
/// one by its location (as `tower devices` lists it), `-d <port>` that serial port. Without `-d`
/// a sole DFU device wins (a board someone put in DFU is the one to flash), else the serial
/// auto-detect decides. A serial port that is a Core Module r1 USB console is handled as `entry`
/// says.
pub(crate) fn pick(explicit: Option<String>, entry: Entry) -> Result<Target> {
    if let Some(spec) = explicit.as_deref().and_then(dfu_spec) {
        return Ok(Target::Dfu {
            device: Box::new(select_dfu(spec)?),
        });
    }
    let path = match explicit {
        Some(p) => p,
        None => {
            let found = list_or_warn();
            match found.as_slice() {
                [only] => {
                    eprintln!(
                        "[tower] using the STM32 DFU bootloader at dfu:{} (pass -d/--device to pick a serial port)",
                        only.location()
                    );
                    return Ok(Target::Dfu {
                        device: Box::new(only.clone()),
                    });
                }
                [] => serial_port()?,
                several => bail!(
                    "several STM32 DFU bootloaders; pass -d/--device (one of: {})",
                    locations(several)
                ),
            }
        }
    };
    if entry != Entry::Console
        && let Some(console) = dfu::Console::on(&path)?
    {
        if entry == Entry::Refuse {
            bail!(
                "{path} is a Core Module r1 running TOWER firmware: from the application its DFU bootloader is \
                 reached only by erasing the start of the application, which a read-only command won't do; \
                 put it into DFU by hand ({BUTTONS}; nothing is erased), then run it again"
            );
        }
        eprintln!("[tower] {path} is a Core Module r1, flashed over USB DFU");
        return Ok(Target::Dfu {
            device: Box::new(enter_dfu(&console)?),
        });
    }
    Ok(Target::Serial(path))
}

/// The serial port to flash over. With none there, a Core Module r1 may only wait to be put in DFU.
fn serial_port() -> Result<String> {
    crate::devices::pick_port(None).map_err(|e| match e.downcast_ref() {
        Some(PickError::None) => e.context(MANUAL_DFU_HINT),
        _ => e,
    })
}

/// The DFU bootloaders attached, or none when USB cannot be enumerated (a container that was
/// handed only a serial port): the serial path must keep working there, so that is a warning.
pub(crate) fn list_or_warn() -> Vec<DeviceInfo> {
    dfu::list().unwrap_or_else(|e| {
        eprintln!("[tower] warning: cannot list USB DFU devices ({e}); looking at serial ports only");
        Vec::new()
    })
}

/// `Some(location)` for `dfu:<location>`, `Some("")` for a bare `dfu`.
fn dfu_spec(device: &str) -> Option<&str> {
    if device == "dfu" {
        Some("")
    } else {
        device.strip_prefix("dfu:")
    }
}

fn locations(devices: &[DeviceInfo]) -> String {
    devices
        .iter()
        .map(|d| format!("dfu:{}", d.location()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The DFU device at `location`, or the sole one for an empty `location`.
fn select_dfu(location: &str) -> Result<DeviceInfo> {
    let found = dfu::list().context("listing USB DFU devices")?;
    if location.is_empty() {
        return match found.as_slice() {
            [only] => Ok(only.clone()),
            [] => bail!("no STM32 DFU bootloader found; {MANUAL_DFU_HINT}"),
            several => bail!(
                "several STM32 DFU bootloaders; pass -d dfu:<location> (one of: {})",
                locations(several)
            ),
        };
    }
    found
        .iter()
        .find(|d| d.location() == location)
        .cloned()
        .with_context(|| {
            format!(
                "no STM32 DFU bootloader at dfu:{location} (`tower devices` lists them{})",
                if found.is_empty() {
                    "; none is attached"
                } else {
                    ""
                }
            )
        })
}

/// Reboot a running Core Module r1 into its ROM DFU bootloader and return the DFU device it becomes.
pub(crate) fn enter_dfu(console: &dfu::Console) -> Result<DeviceInfo> {
    let entered = console.enter(&mut |step| match step {
        Step::Asking => eprintln!(
            "[tower] rebooting it into its bootloader (this erases the start of its application, until it is \
             flashed)"
        ),
        Step::AskingAgain { attempt, of } => eprintln!(
            "[tower] no DFU bootloader came up (did the board reboot on its own?); asking again ({attempt} of {of})"
        ),
    });
    entered.map_err(|e| match e {
        EnterError::NotThere { .. } => anyhow::Error::new(e).context(MANUAL_DFU_HINT),
        e => e.into(),
    })
}

/// Open a DFU bootloader on its main-flash interface.
pub(crate) fn open_dfu(device: &DeviceInfo) -> Result<dfu::Dfu<dfu::UsbTransport>> {
    dfu::Dfu::open(device).with_context(|| {
        let mut what = format!("opening the STM32 DFU bootloader at dfu:{}", device.location());
        if cfg!(target_os = "windows") {
            what.push_str(" (Windows needs the WinUSB driver bound to it, e.g. with Zadig)");
        }
        what
    })
}

#[cfg(test)]
mod tests {
    use super::dfu_spec;

    #[test]
    fn dfu_device_specs() {
        assert_eq!(dfu_spec("dfu"), Some(""));
        assert_eq!(dfu_spec("dfu:1-2.3"), Some("1-2.3"));
        assert_eq!(dfu_spec("/dev/ttyACM0"), None);
        assert_eq!(dfu_spec("dfux"), None);
    }
}
