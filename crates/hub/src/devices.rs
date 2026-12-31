//! The boards on USB (docs/gui/design.md, *Devices*; T43): the TOWER boards among the serial
//! ports, what a free one runs (`Describe`), a reset, flashing an image with progress (the UART
//! bootloader, `tower-flasher`), the node's half of a cable pairing (the CLI's `tower nodes add
//! --port`: probe the node, install its credentials), and the images of the matched firmware set.
//!
//! Only the boards: nothing here knows the service or its state. The service's handle claims the
//! port an action works on (`ports`) and asks the gateway for its half of a cable pairing.

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use serde::Serialize;
use tower_flasher::flash::{FlashOptions, Progress};
use tower_host::mgmt::{BOOT_ANSWER, DescribeOutcome, MgmtOutcome, describe_within, mgmt_roundtrip};
use tower_host::port::{Board, Port, open_console};
use tower_host::session::Transport;
use tower_host::term::sanitize_line;
use tower_mqtt::topics;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::{DeviceRole, MAX_CHANNEL, MGMT_OK, MgmtOp, Provision};

/// The node's acknowledgement of `Provision` (it writes its EEPROM, then reboots).
const PROVISION_WITHIN: Duration = Duration::from_secs(4);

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
    /// It answered, but refused the probe (result code).
    Refused { code: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Node,
    Gateway,
    Other,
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
            Self::NotAGateway(_) => "not_a_gateway",
            Self::SameNumber => "same_number",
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
            | Self::NotAGateway(e)
            | Self::Mismatch(e)
            | Self::Gateway(e)
            | Self::Failed(e) => f.write_str(e),
            Self::SameNumber => write!(
                f,
                "two Radio Dongles have the same USB serial number, so the chosen one cannot be told: \
                 unplug one of them"
            ),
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
            E::Disconnected { .. } => Self::Unplugged(text),
            E::Io(_) | E::Serial(_) if is_busy(&text) => Self::Busy(text),
            E::Io(_) | E::Serial(_) => Self::Unplugged(text),
            _ => Self::Failed(text),
        }
    }
}

/// Whether an open error means another program holds the port (EBUSY on Linux and macOS,
/// "Access is denied" on Windows), as the supervisor reads it.
fn is_busy(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("busy") || error.contains("in use") || error.contains("access is denied")
}

/// The TOWER boards among `ports`; the gateway's is marked by its USB serial number, `gateway`. A
/// front end lists them through the service's handle, which knows it.
pub(crate) fn boards(ports: Vec<Port>, gateway: Option<&str>) -> Vec<Device> {
    ports
        .into_iter()
        .filter_map(|p| {
            let board = match p.board()? {
                Board::RadioDongle => BoardKind::RadioDongle,
                Board::CoreModule if p.native_usb() => BoardKind::CoreModuleR1,
                Board::CoreModule => BoardKind::CoreModule,
            };
            Some(Device {
                gateway: gateway.is_some() && gateway == p.usb_serial.as_deref(),
                port: p.name,
                board,
                usb_serial: p.usb_serial,
            })
        })
        .collect()
}

/// Whether a Radio Dongle that answered `described` can run the gateway: with this build's gateway
/// firmware.
pub(crate) fn check_gateway(described: Described) -> Result<(), DeviceError> {
    let not = |what: String| {
        Err(DeviceError::NotAGateway(format!(
            "the Radio Dongle {what}, not the gateway firmware: flash radio_gateway onto it"
        )))
    };
    match described {
        Described::Tower {
            role: Role::Gateway, ..
        } => Ok(()),
        Described::Tower {
            role: Role::Node | Role::Other,
            firmware,
            ..
        } => not(format!("runs \"{}\"", sanitize_line(&firmware))),
        Described::Mismatch { what } => Err(DeviceError::Mismatch(what)),
        Described::Silent => not("does not answer, so it runs other firmware or none".into()),
        Described::Refused { code } => not(format!(
            "refused the probe (code {code}), so it runs other firmware"
        )),
    }
}

/// What `Describe` answered, as the window shows it.
fn described(outcome: DescribeOutcome) -> Result<Described, DeviceError> {
    Ok(match outcome {
        DescribeOutcome::Info(info) => Described::Tower {
            role: match info.role {
                DeviceRole::Node => Role::Node,
                DeviceRole::Gateway => Role::Gateway,
                DeviceRole::Other => Role::Other,
            },
            firmware: info.firmware_name,
            version: info.firmware_version,
            addr: topics::node_hex(info.addr),
            provisioned: info.provisioned,
            paired_to: (info.role == DeviceRole::Node && info.provisioned && info.gw_addr != 0)
                .then(|| topics::node_hex(info.gw_addr)),
        },
        DescribeOutcome::Refused(code) => Described::Refused { code },
        DescribeOutcome::Mismatch(m) => Described::Mismatch { what: m.what() },
        DescribeOutcome::Timeout => Described::Silent,
        DescribeOutcome::Failed(e) => return Err(DeviceError::Unplugged(e.to_string())),
    })
}

fn open_error(e: impl std::fmt::Display) -> DeviceError {
    let text = e.to_string();
    if is_busy(&text) {
        DeviceError::Busy(text)
    } else {
        DeviceError::Unplugged(text)
    }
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
    let mut sp = open_console(port, false).map_err(|e| open_error(format!("{e:#}")))?;
    described(describe_within(
        &mut *sp,
        &mut FrameDecoder::new(),
        0x7200,
        BOOT_ANSWER,
    ))
}

/// Reset a board into its application (the NRST pulse).
pub(crate) fn reset(port: &str) -> Result<(), DeviceError> {
    open_console(port, true).map_err(|e| open_error(format!("{e:#}")))?;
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

/// A node on its cable, probed, its port still open: between the two serial halves of a cable
/// pairing, [`probe_node`] and [`install`](Self::install).
pub(crate) struct CabledNode {
    /// The node's radio address, `0x%08x`.
    pub(crate) addr: String,
    sp: Box<dyn Transport>,
    dec: FrameDecoder,
}

/// Cable pairing's first serial half: open `port` and probe the board, which has to be a node.
pub(crate) fn probe_node(port: &str) -> Result<CabledNode, DeviceError> {
    let mut sp = open_console(port, false).map_err(|e| open_error(format!("{e:#}")))?;
    let mut dec = FrameDecoder::new();
    let info = match describe_within(&mut *sp, &mut dec, 0x7201, BOOT_ANSWER) {
        DescribeOutcome::Info(info) => info,
        DescribeOutcome::Mismatch(m) => return Err(DeviceError::Mismatch(m.what())),
        DescribeOutcome::Timeout => return Err(DeviceError::NoAnswer),
        DescribeOutcome::Refused(code) => {
            return Err(DeviceError::Failed(format!(
                "the board refused the probe (code {code})"
            )));
        }
        DescribeOutcome::Failed(e) => return Err(DeviceError::Unplugged(e.to_string())),
    };
    if info.role != DeviceRole::Node {
        return Err(DeviceError::NotANode(format!(
            "the board runs {}, which is not a node",
            info.firmware_name
        )));
    }
    Ok(CabledNode {
        addr: topics::node_hex(info.addr),
        sp: Box::new(sp),
        dec,
    })
}

impl CabledNode {
    /// Cable pairing's second serial half: install the credentials on the node (`Provision`, a
    /// typed frame, so the key never shows in a log); it reboots into its new identity on
    /// success.
    pub(crate) fn install(
        mut self,
        gw_addr: u32,
        band: u8,
        channel: u8,
        key: [u8; 16],
    ) -> Result<(), DeviceError> {
        let provision = MgmtOp::Provision(Provision {
            addr: None,
            gw_addr,
            key,
            band,
            channel,
        });
        match mgmt_roundtrip(&mut *self.sp, &mut self.dec, 0x7202, &provision, PROVISION_WITHIN) {
            MgmtOutcome::Reply(r) if r.result == MGMT_OK => Ok(()),
            MgmtOutcome::Reply(r) => Err(DeviceError::Failed(format!(
                "the node refused the credentials ({})",
                tower_mqtt::payload::mgmt_error_str(r.result).unwrap_or("unknown")
            ))),
            MgmtOutcome::Timeout { .. } => Err(DeviceError::NoAnswer),
            MgmtOutcome::Failed(e) => Err(DeviceError::Unplugged(e.to_string())),
        }
    }
}

/// The gateway's address, band and channel from its `describe` answer, all required: a node
/// provisioned onto a guessed band or channel could never reach it (and a guessed EU868 band
/// would transmit out of band in the US).
pub(crate) fn gateway_params(gw: &serde_json::Value) -> Result<(u32, u8, u8), DeviceError> {
    let bad = |what: &str| DeviceError::Gateway(format!("the gateway's describe has no valid {what}"));
    let addr = gw
        .get("gateway")
        .and_then(|v| v.as_str())
        .and_then(topics::parse_node_hex)
        .ok_or_else(|| bad("address"))?;
    let field = |k: &str| {
        gw.get(k)
            .and_then(|v| v.as_u64())
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| bad(k))
    };
    let band = field("band")?;
    let channel = field("channel")?;
    if channel > MAX_CHANNEL {
        return Err(bad("channel"));
    }
    Ok((addr, band, channel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateway_params_are_required() {
        let ok = serde_json::json!({ "gateway": "0x0000ab12", "band": 1, "channel": 2 });
        assert_eq!(gateway_params(&ok).unwrap(), (0xab12, 1, 2));
        for bad in [
            serde_json::json!({ "gateway": "0x0000ab12" }),
            serde_json::json!({ "gateway": "0x0000ab12", "band": 0 }),
            serde_json::json!({ "gateway": "0x0000ab12", "band": 300, "channel": 0 }),
            serde_json::json!({ "gateway": "0x0000ab12", "band": 0, "channel": 104 }),
            serde_json::json!({ "band": 0, "channel": 1 }),
        ] {
            assert_eq!(gateway_params(&bad).unwrap_err().code(), "gateway", "{bad}");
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
    fn only_this_builds_gateway_firmware_can_be_the_gateway() {
        let tower = |role| Described::Tower {
            role,
            firmware: "radio_button".into(),
            version: "v1".into(),
            addr: "0x00000001".into(),
            provisioned: true,
            paired_to: None,
        };
        assert_eq!(check_gateway(tower(Role::Gateway)), Ok(()));
        let code = |described| check_gateway(described).unwrap_err().code();
        assert_eq!(code(tower(Role::Node)), "not_a_gateway");
        assert_eq!(code(tower(Role::Other)), "not_a_gateway");
        assert_eq!(code(Described::Silent), "not_a_gateway");
        assert_eq!(code(Described::Refused { code: 1 }), "not_a_gateway");
        assert_eq!(code(Described::Mismatch { what: "old".into() }), "mismatch");
        assert_eq!(
            check_gateway(tower(Role::Node)).unwrap_err().to_string(),
            "the Radio Dongle runs \"radio_button\", not the gateway firmware: flash radio_gateway onto it"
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
