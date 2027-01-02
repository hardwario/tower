//! The boards on USB (docs/gui/design.md, *Devices*; T43): the TOWER boards among the serial
//! ports and the bootloaders of Core Modules r1, what a free one runs (`Describe`), a reset, flashing an
//! image with progress (`tower-flasher`: the UART bootloader, or USB DFU on an r1), and the images of the
//! matched firmware set.
//!
//! Only the boards: nothing here knows the service or its state. The service's handle claims the
//! port an action works on (`ports`), and pairs a node by its cable (`tower_mqtt::pair`).

use std::io::ErrorKind;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use tower_flasher::flash::{FlashOptions, Progress};
use tower_host::dfu::{self, DeviceInfo, Dfu, EnterError};
use tower_host::mgmt::{BOOT_ANSWER, DescribeOutcome, describe_within};
use tower_host::port::{Board, OpenError, OpenErrorKind, Port, READ_TIMEOUT, open_console};
use tower_host::term::sanitize_line;
use tower_mqtt::pair::PairError;
use tower_mqtt::probe::Refusal;
use tower_mqtt::topics;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::DeviceRole;

use crate::usb::Bootloader;

/// A TOWER board on USB.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    CoreModule,
    /// A Core Module r1.x: its firmware's own USB console (no USB-UART bridge), and its chip's USB
    /// bootloader, which it is flashed over.
    CoreModuleR1,
    RadioDongle,
}

impl BoardKind {
    /// The board in a sentence: "a Radio Dongle".
    fn a(&self) -> &'static str {
        match self {
            Self::CoreModule => "a Core Module",
            Self::CoreModuleR1 => "a Core Module r1",
            Self::RadioDongle => "a Radio Dongle",
        }
    }
}

/// One TOWER board among the serial ports (nothing is opened to list it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Device {
    /// The serial port, or `dfu:<where it is attached>` of a bootloader.
    pub port: String,
    pub board: BoardKind,
    /// It is in its bootloader and waits for a program: a Core Module r1 that has none, or whose buttons
    /// were held. (An r2 in its bootloader looks like any other: its USB bridge is there all the same.)
    pub bootloader: bool,
    /// The USB bridge's serial number (`hio-core-module-...`, `bc-usb-dongle-...`).
    pub usb_serial: Option<String>,
    /// The local gateway runs on this board, or starts on it.
    pub gateway: bool,
}

/// What a free port runs, by its answer to `Describe`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Described {
    /// TOWER firmware of this build's schema.
    Tower {
        role: Role,
        firmware: String,
        version: String,
        /// The board's radio address, `0x%08x`.
        addr: String,
        /// A node with a gateway and a key (a gateway always is).
        provisioned: bool,
        /// The gateway a provisioned node belongs to.
        paired_to: Option<String>,
    },
    /// TOWER firmware built from another checkout: its frames carry another schema tag.
    Mismatch { what: String },
    /// No answer: other firmware, no firmware, or a board stuck in its bootloader.
    Silent,
    /// A Core Module r1 in its bootloader: there is nothing to ask.
    Bootloader,
    /// It answered, but refused the probe.
    Refused { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Node,
    Gateway,
}

/// A step of a flash, for the window's progress bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum FlashStep {
    /// A Core Module r1 reboots into its bootloader.
    Rebooting,
    Connecting {
        attempt: u32,
        of: u32,
    },
    Identified {
        chip: u16,
    },
    Erase {
        done: usize,
        total: usize,
    },
    Write {
        done: usize,
        total: usize,
    },
    Verify {
        done: usize,
        total: usize,
    },
    Starting,
}

impl FlashStep {
    /// The window's step for a flasher event (the diagnostics have none).
    pub fn of(progress: &Progress) -> Option<Self> {
        Some(match *progress {
            Progress::Connecting { attempt, of } => Self::Connecting { attempt, of },
            Progress::ChipIdentified { id } => Self::Identified { chip: id },
            Progress::Erase {
                pages_done,
                pages_total,
            } => Self::Erase {
                done: pages_done,
                total: pages_total,
            },
            Progress::Write {
                bytes_done,
                bytes_total,
            } => Self::Write {
                done: bytes_done,
                total: bytes_total,
            },
            Progress::Verify {
                bytes_done,
                bytes_total,
            } => Self::Verify {
                done: bytes_done,
                total: bytes_total,
            },
            Progress::Starting => Self::Starting,
            Progress::ConnectError { .. }
            | Progress::DfuLayout { .. }
            | Progress::ReadoutProbed { .. }
            | Progress::ReadoutChanging { .. } => return None,
        })
    }
}

/// Why an action on a board failed. Each has a code the window explains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceError {
    /// The local gateway holds the port.
    HeldByGateway,
    /// Another program (or another action of the app) has the port open.
    Busy(String),
    /// The board is not on USB any more, or the port failed mid-way.
    Unplugged(String),
    /// The ROM bootloader did not answer the entry pulses.
    NoBootloader(String),
    /// Readout protection is on: the bootloader refuses to write.
    ReadoutProtected,
    /// A chip the flasher does not know.
    UnknownChip(u16),
    /// The image does not fit the chip, or is not a raw image.
    BadImage(String),
    /// The board is the wrong kind: an image made for another board (the gateway's firmware on a
    /// Core Module, a node's on a Radio Dongle), or a Radio Dongle to pair as a node.
    WrongBoard(String),
    /// Cable pairing: the board is not a node (the gateway, or another role).
    NotANode(String),
    /// The Radio Dongle to run the gateway on does not answer as one (other firmware, or none).
    NotAGateway(String),
    /// Two Radio Dongles with the chosen USB serial number are plugged in.
    SameNumber,
    /// The board does not answer (other firmware, or none).
    NoAnswer,
    /// The board was built from another checkout.
    Mismatch(String),
    /// Cable pairing: the gateway's side failed (offline, refused, timed out).
    Gateway(String),
    /// The system keeps the bootloader of a Core Module r1 from the app: on Linux a udev rule is missing, on
    /// Windows the WinUSB driver.
    UsbAccess(String),
    /// The simulated mode, which works without hardware: it leaves the boards on USB alone.
    Simulated,
    Failed(String),
}

impl DeviceError {
    /// The machine-readable code the window explains (`errors.<code>`).
    pub fn code(&self) -> &'static str {
        match self {
            Self::HeldByGateway => "held_by_gateway",
            Self::Busy(_) => "busy",
            Self::Unplugged(_) => "unplugged",
            Self::NoBootloader(_) => "no_bootloader",
            Self::ReadoutProtected => "readout_protected",
            Self::UnknownChip(_) => "unknown_chip",
            Self::BadImage(_) => "bad_image",
            Self::WrongBoard(_) => "wrong_board",
            Self::NotANode(_) => "not_a_node",
            Self::NotAGateway(_) => "not_a_gateway",
            Self::SameNumber => "same_number",
            Self::NoAnswer => "no_answer",
            Self::Mismatch(_) => "mismatch",
            Self::Gateway(_) => "gateway",
            Self::UsbAccess(_) => "usb_access",
            Self::Simulated => "simulated",
            Self::Failed(_) => "failed",
        }
    }
}

impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HeldByGateway => write!(f, "the gateway uses this port"),
            Self::Busy(e) | Self::Unplugged(e) | Self::NoBootloader(e) | Self::BadImage(e) => f.write_str(e),
            Self::ReadoutProtected => write!(f, "the chip is readout protected"),
            Self::UnknownChip(id) => write!(f, "unknown chip 0x{id:03x}"),
            Self::WrongBoard(e)
            | Self::NotANode(e)
            | Self::NotAGateway(e)
            | Self::Mismatch(e)
            | Self::Gateway(e)
            | Self::UsbAccess(e)
            | Self::Failed(e) => f.write_str(e),
            Self::SameNumber => write!(
                f,
                "two Radio Dongles have the same USB serial number, so the chosen one cannot be told: \
                 unplug one of them"
            ),
            Self::NoAnswer => write!(f, "the board does not answer; does it run TOWER firmware?"),
            Self::Simulated => write!(
                f,
                "the simulated mode works without hardware and leaves the boards on USB alone"
            ),
        }
    }
}

impl std::error::Error for DeviceError {}

impl From<tower_flasher::error::Error> for DeviceError {
    fn from(e: tower_flasher::error::Error) -> Self {
        use tower_flasher::error::Error as E;
        let text = e.to_string();
        match e {
            E::BootloaderInit { .. } => Self::NoBootloader(text),
            E::ReadoutProtected { .. } => Self::ReadoutProtected,
            E::UnknownChip { id, .. } => Self::UnknownChip(id),
            E::FirmwareTooLarge { .. } | E::FirmwareFormat { .. } | E::FirmwareEmpty { .. } => {
                Self::BadImage(text)
            }
            E::Open(e) => e.into(),
            E::Io(_) | E::Serial(_) => Self::Unplugged(text),
            E::Usb { source, .. } => match source.kind() {
                // How `nusb` says that another driver than WinUSB has the device.
                ErrorKind::PermissionDenied | ErrorKind::Unsupported => Self::UsbAccess(text),
                ErrorKind::NotConnected | ErrorKind::NotFound => Self::Unplugged(text),
                _ => Self::Failed(text),
            },
            _ => Self::Failed(text),
        }
    }
}

impl From<EnterError> for DeviceError {
    fn from(e: EnterError) -> Self {
        match e {
            EnterError::NotThere { .. } => Self::NoBootloader(e.to_string()),
            EnterError::List(_) => Self::Failed(e.to_string()),
            EnterError::Failed(e) => e.into(),
        }
    }
}

impl From<OpenError> for DeviceError {
    fn from(e: OpenError) -> Self {
        let text = e.to_string();
        match e.kind {
            OpenErrorKind::Busy => Self::Busy(text),
            OpenErrorKind::NotFound => Self::Unplugged(text),
            OpenErrorKind::Denied | OpenErrorKind::Other => Self::Failed(text),
        }
    }
}

/// Why a cable pairing failed. (A service that stopped in the middle of it is told apart before:
/// `ServiceHandle::pair_by_cable`.)
impl From<PairError> for DeviceError {
    fn from(e: PairError) -> Self {
        let text = e.to_string();
        match e {
            PairError::Port(e) => e.into(),
            PairError::Refused(Refusal::WrongFirmware { firmware, .. }) => Self::NotANode(format!(
                "the board runs {}, which is not a node",
                sanitize_line(&firmware)
            )),
            PairError::Refused(Refusal::ProtocolMismatch { mismatch, .. }) => Self::Mismatch(mismatch.what()),
            PairError::Refused(Refusal::DeviceTimeout { .. }) => Self::NoAnswer,
            PairError::Refused(Refusal::LinkFailed { .. }) => Self::Unplugged(text),
            PairError::Refused(Refusal::ProbeRefused { .. } | Refusal::ProbeUnreadable { .. }) => {
                Self::Failed(text)
            }
            PairError::Network(_) | PairError::Gateway { .. } => Self::Gateway(text),
            PairError::Key(_) | PairError::NotProvisioned { .. } => Self::Failed(text),
        }
    }
}

/// The port of the bootloader attached at `location`, as `tower` writes it too.
pub(crate) fn bootloader_port(location: &str) -> String {
    format!("{BOOTLOADER}{location}")
}

const BOOTLOADER: &str = "dfu:";

/// The board in the bootloader `found`. Any STM32 with the same ROM looks like this one; the flash itself
/// checks its memory.
pub(crate) fn in_bootloader(found: Bootloader) -> Device {
    Device {
        port: bootloader_port(&found.location),
        board: BoardKind::CoreModuleR1,
        bootloader: true,
        usb_serial: found.usb_serial,
        gateway: false,
    }
}

/// The TOWER boards among `ports`; the gateway's is marked by its USB serial number, `gateway`, and is a
/// Radio Dongle also when that number does not say so (`usb::find_dongle`). A front end lists them
/// through the service's handle, which knows it.
pub(crate) fn boards(ports: Vec<Port>, gateway: Option<&str>) -> Vec<Device> {
    ports
        .into_iter()
        .filter_map(|p| {
            let is_gateway = gateway.is_some() && gateway == p.usb_serial.as_deref();
            let board = match p.board() {
                Some(Board::RadioDongle) => BoardKind::RadioDongle,
                Some(Board::CoreModule) if p.native_usb() => BoardKind::CoreModuleR1,
                Some(Board::CoreModule) => BoardKind::CoreModule,
                None if is_gateway => BoardKind::RadioDongle,
                None => return None,
            };
            Some(Device {
                gateway: is_gateway,
                port: p.name,
                board,
                bootloader: false,
                usb_serial: p.usb_serial,
            })
        })
        .collect()
}

/// Whether the board that answered `described`, with this USB serial number, can run the gateway: with
/// this build's gateway firmware. Only a board known for a Radio Dongle is one to flash: on another, the
/// gateway's firmware could overwrite a node.
pub(crate) fn check_gateway(usb_serial: &str, described: Described) -> Result<(), DeviceError> {
    let known = Board::from_usb_serial(usb_serial) == Some(Board::RadioDongle);
    let not = |what: String| {
        Err(if known {
            DeviceError::NotAGateway(format!(
                "the Radio Dongle {what}, not the gateway firmware: flash radio_gateway onto it"
            ))
        } else {
            DeviceError::Failed(format!("the board {usb_serial} {what}, not the gateway firmware"))
        })
    };
    match described {
        Described::Tower {
            role: Role::Gateway, ..
        } => Ok(()),
        Described::Tower {
            role: Role::Node,
            firmware,
            ..
        } => not(format!("runs \"{}\"", sanitize_line(&firmware))),
        Described::Mismatch { what } => Err(DeviceError::Mismatch(what)),
        Described::Silent | Described::Bootloader => {
            not("does not answer, so it runs other firmware or none".into())
        }
        Described::Refused { reason } => {
            not(format!("refused the probe ({reason}), so it runs other firmware"))
        }
    }
}

/// What `Describe` answered, as the window shows it.
fn described(outcome: DescribeOutcome) -> Result<Described, DeviceError> {
    Ok(match outcome {
        DescribeOutcome::Info(info) => Described::Tower {
            firmware: info.firmware_name,
            version: info.firmware_version,
            addr: topics::node_hex(info.addr),
            // A gateway is set up as soon as it runs; a node is once it is paired.
            provisioned: !matches!(info.role, DeviceRole::Node { gw_addr: None }),
            paired_to: match info.role {
                DeviceRole::Node { gw_addr } => gw_addr.map(topics::node_hex),
                DeviceRole::Gateway { .. } => None,
            },
            role: match info.role {
                DeviceRole::Node { .. } => Role::Node,
                DeviceRole::Gateway { .. } => Role::Gateway,
            },
        },
        DescribeOutcome::Refused(result) => Described::Refused {
            reason: result.to_string(),
        },
        DescribeOutcome::Unreadable(e) => return Err(DeviceError::Failed(e.to_string())),
        DescribeOutcome::Mismatch(m) => Described::Mismatch { what: m.what() },
        DescribeOutcome::Timeout => Described::Silent,
        DescribeOutcome::Failed(e) => return Err(DeviceError::Unplugged(e.to_string())),
    })
}

/// An image's timestamp in ms since the epoch (when it was built, for a development set).
fn modified_ms(path: &Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// One image of the matched firmware set (the release's `tower-firmware-v<version>` folder, or
/// a development build's `just gui firmware`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Image {
    /// The file name without `.bin`: `radio_climate`, `radio_climate-r1`, `radio_gateway`, `blinky`.
    pub name: String,
    /// The program in it, as the board tells it: `radio_climate` in both of the above.
    pub firmware: String,
    pub size: u64,
    pub modified_ms: Option<u64>,
    /// The board it is for: `radio_dongle` for the gateway, `core_module_r1` for a name that ends with
    /// `-r1`, `core_module` for the rest.
    pub board: BoardKind,
}

/// The images in `dir` (`<name>.bin`), sorted by name; none when the folder is missing.
pub fn images(dir: &Path) -> Vec<Image> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut images: Vec<Image> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.strip_suffix(".bin")?.to_string();
            if !valid_name(&name) {
                return None;
            }
            let (firmware, board) = made_for(&name);
            Some(Image {
                firmware: firmware.to_string(),
                board,
                size: e.metadata().ok()?.len(),
                modified_ms: modified_ms(&path),
                name,
            })
        })
        .collect();
    images.sort_by(|a, b| a.name.cmp(&b.name));
    images
}

/// The program in an image of the set, and the board it is for (firmware/tools/bundle.py names them).
fn made_for(image: &str) -> (&str, BoardKind) {
    match image.strip_suffix("-r1") {
        Some(firmware) => (firmware, BoardKind::CoreModuleR1),
        None if image == "radio_gateway" => (image, BoardKind::RadioDongle),
        None => (image, BoardKind::CoreModule),
    }
}

/// Whether `image` may be flashed onto `port`, whose board is `on_port` (`None`: not a TOWER
/// board by its USB bridge, so nothing to hold it against): a board takes only the images made for it.
pub(crate) fn check_board(
    image: &LoadedImage,
    port: &str,
    on_port: Option<&BoardKind>,
) -> Result<(), DeviceError> {
    match (&image.board, on_port) {
        (Some(made_for), Some(board)) if made_for != board => Err(DeviceError::WrongBoard(format!(
            "{} is for {}; {port} is {}",
            image.name,
            made_for.a(),
            board.a()
        ))),
        _ => Ok(()),
    }
}

/// Whether the board on `port` (`on_port`, as for [`check_board`]) can be paired by its cable: a
/// Radio Dongle never, even one that runs a node's firmware and would pass the probe, and no board that
/// runs nothing.
pub(crate) fn check_node_board(port: &str, on_port: Option<&Device>) -> Result<(), DeviceError> {
    match on_port {
        Some(device) if device.board == BoardKind::RadioDongle => Err(DeviceError::WrongBoard(format!(
            "{port} is a Radio Dongle; a node is a Core Module"
        ))),
        Some(device) if device.bootloader => Err(DeviceError::NoAnswer),
        _ => Ok(()),
    }
}

/// An image name is a plain file name: letters, digits, `_` and `-` (never a path).
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// An image checked as a raw image: what a flash takes. It is one of the matched set ([`load_image`]) or
/// the user's own file ([`LoadedImage::own`]), and keeps its name for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedImage {
    name: String,
    board: Option<BoardKind>,
    data: Vec<u8>,
}

impl LoadedImage {
    /// A file the user has built. Nothing in it says which board it is for, so it goes onto any.
    pub fn own(name: String, data: Vec<u8>) -> Result<Self, DeviceError> {
        Self::checked(name, None, data)
    }

    fn checked(name: String, board: Option<BoardKind>, data: Vec<u8>) -> Result<Self, DeviceError> {
        tower_flasher::firmware::validate(&data).map_err(|e| DeviceError::BadImage(e.to_string()))?;
        Ok(Self { name, board, data })
    }

    /// The image's name in its set, `radio_climate`, or the name of the user's file.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The board it is for, as far as that is known.
    pub fn board(&self) -> Option<&BoardKind> {
        self.board.as_ref()
    }

    /// Its bytes, as they go into the flash.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// Image `name` of the set in `dir`, read and checked as a raw image.
pub fn load_image(dir: &Path, name: &str) -> Result<LoadedImage, DeviceError> {
    if !valid_name(name) {
        return Err(DeviceError::BadImage(format!("no image named {name:?}")));
    }
    let path = dir.join(format!("{name}.bin"));
    let data = std::fs::read(&path).map_err(|e| {
        DeviceError::BadImage(if e.kind() == ErrorKind::NotFound {
            let names: Vec<String> = images(dir).into_iter().map(|i| i.name).collect();
            match names.as_slice() {
                [] => format!("no image named {name:?}: the firmware set is empty"),
                names => format!("no image named {name:?}; the set has {}", names.join(", ")),
            }
        } else {
            format!("reading {}: {e}", path.display())
        })
    })?;
    LoadedImage::checked(name.to_string(), Some(made_for(name).1), data)
}

/// What a free port runs (its answer to `Describe`; nothing is reset or written).
pub(crate) fn describe(port: &str) -> Result<Described, DeviceError> {
    if port.starts_with(BOOTLOADER) {
        return find_bootloader(port).map(|_| Described::Bootloader);
    }
    let mut sp = open_console(port, false, READ_TIMEOUT)?;
    described(describe_within(
        &mut *sp,
        &mut FrameDecoder::new(),
        0x7200,
        BOOT_ANSWER,
    ))
}

/// Reset a board into its application (the NRST pulse; a bootloader is told to start it).
pub(crate) fn reset(port: &str) -> Result<(), DeviceError> {
    if port.starts_with(BOOTLOADER) {
        return Ok(Dfu::open(&find_bootloader(port)?)?.leave()?);
    }
    open_console(port, true, READ_TIMEOUT)?;
    Ok(())
}

fn find_bootloader(port: &str) -> Result<DeviceInfo, DeviceError> {
    let mut found = dfu::list()?.into_iter();
    found
        .find(|d| bootloader_port(&d.location()) == port)
        .ok_or_else(|| DeviceError::Unplugged(format!("no board in its bootloader at {port}")))
}

/// Flash `image` over the UART bootloader of the board on `port`: erase the image's footprint, write,
/// verify, start it. Blocks until done; `progress` sees every step.
pub(crate) fn flash(
    port: &str,
    image: &[u8],
    progress: &mut dyn FnMut(FlashStep),
) -> Result<(), DeviceError> {
    let mut port = tower_flasher::port::Port::open(port)?;
    let options = FlashOptions::default();
    Ok(tower_flasher::flash::flash(
        &mut port,
        image,
        &options,
        &mut steps(progress),
    )?)
}

/// Flash `image` onto a Core Module r1 over USB DFU, as [`flash`] does: the board in the bootloader `port`,
/// or `running`, which is rebooted into it first. Returns the port of its console, which the new firmware
/// brings up.
pub(crate) fn flash_r1(
    port: &str,
    running: Option<&dfu::Console>,
    image: &[u8],
    progress: &mut dyn FnMut(FlashStep),
) -> Result<String, DeviceError> {
    let bootloader = match running {
        Some(console) => {
            progress(FlashStep::Rebooting);
            console.enter(&mut |step| tracing::debug!("{port} into its bootloader: {step:?}"))?
        }
        None => find_bootloader(port)?,
    };
    let mut target = Dfu::open(&bootloader)?;
    let options = FlashOptions::default();
    tower_flasher::dfu::flash(&mut target, image, &options, &mut steps(progress))?;
    drop(target);
    dfu::wait_for_console(&bootloader.location())
        .ok_or_else(|| DeviceError::Unplugged("the board is flashed, but did not come back on USB".into()))
}

/// The flasher's events as the window's steps.
fn steps(progress: &mut dyn FnMut(FlashStep)) -> impl FnMut(Progress) {
    move |event| {
        if let Some(step) = FlashStep::of(&event) {
            progress(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the window explains is a code, so a port that is busy, gone or not ours to open is not one
    /// and the same.
    #[test]
    fn a_port_that_does_not_open_says_why() {
        for (kind, code) in [
            (OpenErrorKind::Busy, "busy"),
            (OpenErrorKind::NotFound, "unplugged"),
            (OpenErrorKind::Denied, "failed"),
        ] {
            let open = || OpenError {
                port: "/dev/ttyUSB0".into(),
                kind,
                reason: "why".into(),
            };
            for error in [
                DeviceError::from(open()),
                DeviceError::from(PairError::Port(open())),
                DeviceError::from(tower_flasher::error::Error::Open(open())),
            ] {
                assert_eq!(error.code(), code, "{error:?}");
                assert_eq!(error.to_string(), "opening /dev/ttyUSB0: why");
            }
        }
    }

    #[test]
    fn the_images_are_the_bin_files_with_plain_names() {
        let dir = tempfile::tempdir().unwrap();
        // A raw image: an initial stack pointer in RAM and a Thumb reset vector in flash.
        let mut image = vec![0u8; 64];
        image[..4].copy_from_slice(&0x2000_5000u32.to_le_bytes());
        image[4..8].copy_from_slice(&0x0800_0021u32.to_le_bytes());
        for name in [
            "radio_gateway.bin",
            "radio_climate.bin",
            "radio_climate-r1.bin",
            "notes.txt",
            "bad name.bin",
        ] {
            std::fs::write(dir.path().join(name), &image).unwrap();
        }
        let found = images(dir.path());
        let names: Vec<_> = found
            .iter()
            .map(|i| (i.name.as_str(), i.firmware.as_str(), i.board.clone()))
            .collect();
        assert_eq!(
            names,
            [
                ("radio_climate", "radio_climate", BoardKind::CoreModule),
                ("radio_climate-r1", "radio_climate", BoardKind::CoreModuleR1),
                ("radio_gateway", "radio_gateway", BoardKind::RadioDongle)
            ]
        );
        assert_eq!(found[0].size, 64);
        let loaded = load_image(dir.path(), "radio_climate").unwrap();
        assert_eq!((loaded.name(), loaded.data().len()), ("radio_climate", 64));
        assert_eq!(load_image(dir.path(), "../etc").unwrap_err().code(), "bad_image");
        // A missing image names the set's.
        assert_eq!(
            load_image(dir.path(), "missing").unwrap_err(),
            DeviceError::BadImage(
                "no image named \"missing\"; the set has radio_climate, radio_climate-r1, radio_gateway"
                    .into()
            )
        );
        assert_eq!(
            load_image(&dir.path().join("none"), "missing")
                .unwrap_err()
                .to_string(),
            "no image named \"missing\": the firmware set is empty"
        );
        assert!(images(&dir.path().join("none")).is_empty());

        // Each image goes only onto its board.
        let gateway = load_image(dir.path(), "radio_gateway").unwrap();
        assert_eq!(gateway.board(), Some(&BoardKind::RadioDongle));
        let port = "/dev/cu.usbserial-14130";
        assert_eq!(
            check_board(&gateway, port, Some(&BoardKind::CoreModule)).unwrap_err(),
            DeviceError::WrongBoard(
                "radio_gateway is for a Radio Dongle; /dev/cu.usbserial-14130 is a Core Module".into()
            )
        );
        assert_eq!(
            check_board(&loaded, port, Some(&BoardKind::RadioDongle))
                .unwrap_err()
                .code(),
            "wrong_board"
        );
        let r1 = load_image(dir.path(), "radio_climate-r1").unwrap();
        assert_eq!(check_board(&r1, port, Some(&BoardKind::CoreModuleR1)), Ok(()));
        for (image, board) in [(&loaded, BoardKind::CoreModuleR1), (&r1, BoardKind::CoreModule)] {
            assert_eq!(
                check_board(image, port, Some(&board)).unwrap_err().code(),
                "wrong_board"
            );
        }
        assert_eq!(check_board(&loaded, port, Some(&BoardKind::CoreModule)), Ok(()));
        assert_eq!(check_board(&gateway, port, Some(&BoardKind::RadioDongle)), Ok(()));
        assert_eq!(
            check_board(&gateway, port, None),
            Ok(()),
            "not a TOWER board by its USB bridge"
        );

        // The user's own file goes onto any board, if it is an image at all.
        let own = LoadedImage::own("mine.bin".into(), gateway.data().to_vec()).unwrap();
        for board in [
            BoardKind::RadioDongle,
            BoardKind::CoreModule,
            BoardKind::CoreModuleR1,
        ] {
            assert_eq!(check_board(&own, port, Some(&board)), Ok(()));
        }
        let text = LoadedImage::own("notes.bin".into(), b"not a firmware image".to_vec());
        assert_eq!(text.unwrap_err().code(), "bad_image");
    }

    #[test]
    fn only_this_builds_gateway_firmware_can_be_the_gateway() {
        let tower = |role| Described::Tower {
            role,
            firmware: "radio_button".into(),
            version: "v1".into(),
            addr: "0x00000001".into(),
            provisioned: true,
            paired_to: None,
        };
        let dongle = "bc-usb-dongle-1";
        assert_eq!(check_gateway(dongle, tower(Role::Gateway)), Ok(()));
        let code = |described| check_gateway(dongle, described).unwrap_err().code();
        assert_eq!(code(tower(Role::Node)), "not_a_gateway");
        assert_eq!(code(Described::Silent), "not_a_gateway");
        let reason = "not supported".into();
        assert_eq!(code(Described::Refused { reason }), "not_a_gateway");
        assert_eq!(code(Described::Mismatch { what: "old".into() }), "mismatch");
        assert_eq!(
            check_gateway(dongle, tower(Role::Node)).unwrap_err().to_string(),
            "the Radio Dongle runs \"radio_button\", not the gateway firmware: flash radio_gateway onto it"
        );
        // One that may be a node is not one to flash.
        assert_eq!(
            check_gateway("DO00DEFS", tower(Role::Node))
                .unwrap_err()
                .to_string(),
            "the board DO00DEFS runs \"radio_button\", not the gateway firmware"
        );
    }

    #[test]
    fn the_gateways_board_is_marked_by_its_number() {
        let port = |name: &str, serial: &str| Port {
            name: name.into(),
            usb: true,
            usb_serial: Some(serial.into()),
            usb_id: Some((0x0403, 0x6015)),
        };
        let ports = vec![
            port("COM3", "bc-usb-dongle-1"),
            port("COM4", "bc-usb-dongle-2"),
            port("COM5", "hio-core-module-1"),
            port("COM6", "A50285BI"),
        ];
        let marked = |gateway| -> Vec<(String, bool)> {
            boards(ports.clone(), gateway)
                .into_iter()
                .map(|d| (d.port, d.gateway))
                .collect()
        };
        let at = |b| vec![("COM3".into(), false), ("COM4".into(), b), ("COM5".into(), false)];
        assert_eq!(marked(Some("bc-usb-dongle-2")), at(true));
        assert_eq!(marked(None), at(false));
        // A dongle whose number says nothing shows once the gateway is on it.
        let mut with_unknown = at(false);
        with_unknown.push(("COM6".into(), true));
        assert_eq!(marked(Some("A50285BI")), with_unknown);
    }

    #[test]
    fn a_bootloader_the_system_keeps_says_so() {
        let usb = |kind: ErrorKind| tower_flasher::error::Error::Usb {
            context: "opening it",
            source: kind.into(),
        };
        for (kind, code) in [
            (ErrorKind::PermissionDenied, "usb_access"),
            (ErrorKind::Unsupported, "usb_access"),
            (ErrorKind::NotConnected, "unplugged"),
            (ErrorKind::Other, "failed"),
        ] {
            assert_eq!(DeviceError::from(usb(kind)).code(), code);
            assert_eq!(DeviceError::from(EnterError::Failed(usb(kind))).code(), code);
        }
        let port = "COM4".into();
        let none = DeviceError::from(EnterError::NotThere { port });
        assert_eq!(none.code(), "no_bootloader");
    }

    #[test]
    fn a_radio_dongle_is_never_paired_as_a_node() {
        let port = "/dev/cu.usbserial-14120";
        let device = |board, bootloader| Device {
            port: port.into(),
            board,
            bootloader,
            usb_serial: None,
            gateway: false,
        };
        let refused = check_node_board(port, Some(&device(BoardKind::RadioDongle, false))).unwrap_err();
        assert_eq!(refused.code(), "wrong_board");
        assert_eq!(
            refused.to_string(),
            "/dev/cu.usbserial-14120 is a Radio Dongle; a node is a Core Module"
        );
        let core = device(BoardKind::CoreModule, false);
        assert_eq!(check_node_board(port, Some(&core)), Ok(()));
        let bare = device(BoardKind::CoreModuleR1, true);
        assert_eq!(check_node_board(port, Some(&bare)), Err(DeviceError::NoAnswer));
        assert_eq!(check_node_board(port, None), Ok(()));
    }

    #[test]
    fn the_flash_steps_skip_the_diagnostics() {
        assert_eq!(
            FlashStep::of(&Progress::Write {
                bytes_done: 10,
                bytes_total: 20
            }),
            Some(FlashStep::Write { done: 10, total: 20 })
        );
        assert_eq!(
            FlashStep::of(&Progress::ReadoutProbed {
                readout_protected: false
            }),
            None
        );
        let json = serde_json::to_value(FlashStep::Erase { done: 1, total: 3 }).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "phase": "erase", "done": 1, "total": 3 })
        );
    }
}
