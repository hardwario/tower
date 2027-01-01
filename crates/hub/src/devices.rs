//! The boards on USB (docs/gui/design.md, *Devices*; T43): the TOWER boards among the serial
//! ports, what a free one runs (`Describe`), a reset, flashing an image with progress (the UART
//! bootloader, `tower-flasher`), and the images of the matched firmware set.
//!
//! Only the boards: nothing here knows the service or its state. The service's handle claims the
//! port an action works on (`ports`), and pairs a node by its cable (`tower_mqtt::pair`).

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use serde::Serialize;
use tower_flasher::flash::{FlashOptions, Progress};
use tower_host::mgmt::DescribeOutcome;
use tower_host::port::{Board, OpenError, OpenErrorKind, READ_TIMEOUT, enumerate, open_console};
use tower_host::term::sanitize_line;
use tower_mqtt::pair::PairError;
use tower_mqtt::probe::Refusal;
use tower_mqtt::topics;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::DeviceRole;

/// How long a free port has to answer `Describe` (a TOWER app answers within milliseconds; a
/// board in the middle of its boot takes up to a second or two).
const DESCRIBE_WITHIN: Duration = Duration::from_secs(2);

/// A TOWER board on USB.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    CoreModule,
    /// A Core Module r1.x: its firmware's own USB console (no USB-UART bridge). Flashed over
    /// USB DFU, which the app does not do yet.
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
    pub port: String,
    pub board: BoardKind,
    /// The USB bridge's serial number (`hio-core-module-...`, `bc-usb-dongle-...`).
    pub usb_serial: Option<String>,
    /// The local gateway holds this port.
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
    Connecting { attempt: u32, of: u32 },
    Identified { chip: u16 },
    Erase { done: usize, total: usize },
    Write { done: usize, total: usize },
    Verify { done: usize, total: usize },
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
    /// The board does not answer (other firmware, or none).
    NoAnswer,
    /// The board was built from another checkout.
    Mismatch(String),
    /// Cable pairing: the gateway's side failed (offline, refused, timed out).
    Gateway(String),
    /// A Core Module r1 (USB DFU), which the app cannot flash yet.
    Unsupported,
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
            Self::NoAnswer => "no_answer",
            Self::Mismatch(_) => "mismatch",
            Self::Gateway(_) => "gateway",
            Self::Unsupported => "unsupported",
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
            | Self::Mismatch(e)
            | Self::Gateway(e)
            | Self::Failed(e) => f.write_str(e),
            Self::NoAnswer => write!(f, "the board does not answer; does it run TOWER firmware?"),
            Self::Unsupported => write!(f, "a Core Module r1 is flashed over USB DFU (`tower flash`)"),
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
            _ => Self::Failed(text),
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

/// The TOWER boards among the serial ports, `gateway_port` marked (nothing is opened to list
/// them). A front end lists them through the service's handle, which knows the gateway's port.
pub(crate) fn list(gateway_port: Option<&str>) -> Result<Vec<Device>, DeviceError> {
    let ports = enumerate().map_err(|e| DeviceError::Failed(e.to_string()))?;
    Ok(ports
        .into_iter()
        .filter_map(|p| {
            let board = match p.board()? {
                Board::RadioDongle => BoardKind::RadioDongle,
                Board::CoreModule if p.native_usb() => BoardKind::CoreModuleR1,
                Board::CoreModule => BoardKind::CoreModule,
            };
            Some(Device {
                gateway: gateway_port == Some(p.name.as_str()),
                port: p.name,
                board,
                usb_serial: p.usb_serial,
            })
        })
        .collect())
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
    /// The file name without `.bin`: `radio_climate`, `radio_gateway`, `blinky`.
    pub name: String,
    pub size: u64,
    pub modified_ms: Option<u64>,
    /// The board it is for: `radio_dongle` for the gateway, `core_module` for the rest.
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
            Some(Image {
                board: board_for(&name),
                size: e.metadata().ok()?.len(),
                modified_ms: modified_ms(&path),
                name,
            })
        })
        .collect();
    images.sort_by(|a, b| a.name.cmp(&b.name));
    images
}

/// The board an image of the set is for: the gateway's runs on a Radio Dongle, every other on a
/// Core Module.
fn board_for(image: &str) -> BoardKind {
    if image == "radio_gateway" {
        BoardKind::RadioDongle
    } else {
        BoardKind::CoreModule
    }
}

/// Whether `image` may be flashed onto `port`, whose board is `on_port` (`None`: not a TOWER
/// board by its USB bridge, so nothing to hold it against). A Core Module r1 is flashed over USB
/// DFU, which the app does not do; any other board takes only the images made for it.
pub(crate) fn check_board(
    image: &LoadedImage,
    port: &str,
    on_port: Option<&BoardKind>,
) -> Result<(), DeviceError> {
    match on_port {
        Some(BoardKind::CoreModuleR1) => Err(DeviceError::Unsupported),
        Some(board) if *board != image.board => Err(DeviceError::WrongBoard(format!(
            "{} is for {}; {port} is {}",
            image.name,
            image.board.a(),
            board.a()
        ))),
        _ => Ok(()),
    }
}

/// Whether the board on `port` (`on_port`, as for [`check_board`]) can be paired by its cable: a
/// Radio Dongle never, even one that runs a node's firmware and would pass the probe.
pub(crate) fn check_node_board(port: &str, on_port: Option<&BoardKind>) -> Result<(), DeviceError> {
    match on_port {
        Some(BoardKind::RadioDongle) => Err(DeviceError::WrongBoard(format!(
            "{port} is a Radio Dongle; a node is a Core Module"
        ))),
        _ => Ok(()),
    }
}

/// An image name is a plain file name: letters, digits and `_` (never a path).
fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// An image read from the matched set and checked as a raw image: what a flash takes
/// ([`load_image`] gives one). It keeps its name for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedImage {
    name: String,
    board: BoardKind,
    data: Vec<u8>,
}

impl LoadedImage {
    /// The image's name in its set: `radio_climate`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The board it is for.
    pub fn board(&self) -> &BoardKind {
        &self.board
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
        DeviceError::BadImage(if e.kind() == std::io::ErrorKind::NotFound {
            let names: Vec<String> = images(dir).into_iter().map(|i| i.name).collect();
            match names.as_slice() {
                [] => format!("no image named {name:?}: the firmware set is empty"),
                names => format!("no image named {name:?}; the set has {}", names.join(", ")),
            }
        } else {
            format!("reading {}: {e}", path.display())
        })
    })?;
    tower_flasher::firmware::validate(&data).map_err(|e| DeviceError::BadImage(e.to_string()))?;
    Ok(LoadedImage {
        name: name.to_string(),
        board: board_for(name),
        data,
    })
}

/// What a free port runs (its answer to `Describe`; nothing is reset or written).
pub(crate) fn describe(port: &str) -> Result<Described, DeviceError> {
    let mut sp = open_console(port, false, READ_TIMEOUT)?;
    let mut dec = FrameDecoder::new();
    described(tower_host::mgmt::describe(
        &mut *sp,
        &mut dec,
        0x7200,
        DESCRIBE_WITHIN,
    ))
}

/// Reset a board into its application (the NRST pulse).
pub(crate) fn reset(port: &str) -> Result<(), DeviceError> {
    open_console(port, true, READ_TIMEOUT)?;
    Ok(())
}

/// A board's port, open for a flash: between [`open_for_flash`] and [`flash`](Self::flash).
pub(crate) struct FlashTarget(tower_flasher::port::Port);

/// Open `port` for a flash over the board's UART bootloader; nothing is written yet.
pub(crate) fn open_for_flash(port: &str) -> Result<FlashTarget, DeviceError> {
    Ok(FlashTarget(tower_flasher::port::Port::open(port)?))
}

impl FlashTarget {
    /// Flash `image` onto the board: erase the image's footprint, write, verify, start it.
    /// Blocks until done; `progress` sees every step. The port is closed when it returns.
    pub(crate) fn flash(
        mut self,
        image: &[u8],
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<(), DeviceError> {
        let result = tower_flasher::flash::flash(&mut self.0, image, &FlashOptions::default(), &mut |p| {
            if let Some(step) = FlashStep::of(&p) {
                progress(step);
            }
        });
        result.map_err(DeviceError::from)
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
            "notes.txt",
            "bad name.bin",
        ] {
            std::fs::write(dir.path().join(name), &image).unwrap();
        }
        let found = images(dir.path());
        let names: Vec<_> = found.iter().map(|i| (i.name.as_str(), i.board.clone())).collect();
        assert_eq!(
            names,
            [
                ("radio_climate", BoardKind::CoreModule),
                ("radio_gateway", BoardKind::RadioDongle)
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
                "no image named \"missing\"; the set has radio_climate, radio_gateway".into()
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
        assert_eq!(gateway.board(), &BoardKind::RadioDongle);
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
        assert_eq!(
            check_board(&loaded, port, Some(&BoardKind::CoreModuleR1)),
            Err(DeviceError::Unsupported)
        );
        assert_eq!(check_board(&loaded, port, Some(&BoardKind::CoreModule)), Ok(()));
        assert_eq!(check_board(&gateway, port, Some(&BoardKind::RadioDongle)), Ok(()));
        assert_eq!(
            check_board(&gateway, port, None),
            Ok(()),
            "not a TOWER board by its USB bridge"
        );
    }

    #[test]
    fn a_radio_dongle_is_never_paired_as_a_node() {
        let port = "/dev/cu.usbserial-14120";
        let refused = check_node_board(port, Some(&BoardKind::RadioDongle)).unwrap_err();
        assert_eq!(refused.code(), "wrong_board");
        assert_eq!(
            refused.to_string(),
            "/dev/cu.usbserial-14120 is a Radio Dongle; a node is a Core Module"
        );
        assert_eq!(check_node_board(port, Some(&BoardKind::CoreModule)), Ok(()));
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
