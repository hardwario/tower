//! The boards on USB (docs/gui/design.md, *Devices*; T43): the TOWER boards among the serial
//! ports, what a free one runs (`Describe`), a reset, flashing an image with progress (the UART
//! bootloader, `tower-flasher`), and cable pairing, the CLI's `tower nodes add --port` with the
//! gateway's side through the service's RPC.
//!
//! A port the app is working on is **claimed** for the time of the action, so the supervisor
//! does not probe it meanwhile (a dongle being flashed would read as a mute device); the port
//! the gateway holds is never touched (its engine cannot let it go yet, T43). After a flash the
//! supervisor is **nudged**: a dongle it refused (other firmware, another schema) waits for the
//! USB ports to change, and a re-flashed dongle does not change them.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use serde::Serialize;
use tower_flasher::flash::{self, FlashOptions, Progress};
use tower_host::mgmt::{DescribeOutcome, MgmtOutcome, describe, mgmt_roundtrip};
use tower_host::port::{Board, enumerate, open_console};
use tower_mqtt::topics;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::{DeviceRole, MAX_CHANNEL, MGMT_OK, MgmtOp, Provision};

use crate::service::{ANSWER_WITHIN, GatewayOp, RpcError, ServiceHandle};
use crate::state::GatewayState;

/// How long a free port has to answer `Describe` (a TOWER app answers within milliseconds; a
/// board in the middle of its boot takes up to a second or two).
const DESCRIBE_WITHIN: Duration = Duration::from_secs(2);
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
            Self::NotANode(_) => "not_a_node",
            Self::NoAnswer => "no_answer",
            Self::Mismatch(_) => "mismatch",
            Self::Gateway(_) => "gateway",
            Self::Unsupported => "unsupported",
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
            Self::NotANode(e) | Self::Mismatch(e) | Self::Gateway(e) | Self::Failed(e) => f.write_str(e),
            Self::NoAnswer => write!(f, "the board does not answer; does it run TOWER firmware?"),
            Self::Unsupported => write!(f, "a Core Module r1 is flashed over USB DFU (`tower flash`)"),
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

/// The ports the app is working on, and the supervisor's nudge.
#[derive(Default)]
pub(crate) struct Ports {
    claimed: Mutex<HashSet<String>>,
    nudge: AtomicBool,
}

impl Ports {
    /// Claim `port` for one action; `None` while another holds it.
    fn claim(&self, port: &str) -> Option<Claim<'_>> {
        let mut claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
        claimed.insert(port.to_string()).then(|| Claim {
            ports: self,
            port: port.to_string(),
        })
    }

    pub(crate) fn is_claimed(&self, port: &str) -> bool {
        self.claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(port)
    }

    /// Ask the supervisor to try again now (a dongle it refused was flashed).
    pub(crate) fn nudge(&self) {
        self.nudge.store(true, Ordering::Relaxed);
    }

    /// Whether a nudge came (taken).
    pub(crate) fn take_nudge(&self) -> bool {
        self.nudge.swap(false, Ordering::Relaxed)
    }
}

/// A port claimed until dropped.
struct Claim<'a> {
    ports: &'a Ports,
    port: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.ports
            .claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.port);
    }
}

/// The TOWER boards among the serial ports, `gateway_port` marked.
pub fn list(gateway_port: Option<&str>) -> Result<Vec<Device>, DeviceError> {
    let ports = enumerate("listing serial ports").map_err(|e| DeviceError::Failed(format!("{e:#}")))?;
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
                board: if name == "radio_gateway" {
                    BoardKind::RadioDongle
                } else {
                    BoardKind::CoreModule
                },
                size: e.metadata().ok()?.len(),
                modified_ms: modified_ms(&path),
                name,
            })
        })
        .collect();
    images.sort_by(|a, b| a.name.cmp(&b.name));
    images
}

/// An image name is a plain file name: letters, digits and `_` (never a path).
fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The bytes of image `name` in `dir`, checked as a raw image.
pub fn load_image(dir: &Path, name: &str) -> Result<Vec<u8>, DeviceError> {
    if !valid_name(name) {
        return Err(DeviceError::BadImage(format!("no image named {name:?}")));
    }
    let path = dir.join(format!("{name}.bin"));
    let data = std::fs::read(&path)
        .map_err(|e| DeviceError::BadImage(format!("reading {}: {e}", path.display())))?;
    tower_flasher::firmware::validate(&data).map_err(|e| DeviceError::BadImage(e.to_string()))?;
    Ok(data)
}

impl ServiceHandle {
    /// The port the local gateway holds (starting or running).
    fn gateway_port(&self) -> Option<String> {
        match &self.state().snapshot().gateway {
            GatewayState::Starting { port } | GatewayState::Running { port, .. } => Some(port.clone()),
            _ => None,
        }
    }

    /// Claim a port for an action: refused while the gateway or another action holds it.
    fn claim(&self, port: &str) -> Result<Claim<'_>, DeviceError> {
        if self.gateway_port().as_deref() == Some(port) {
            return Err(DeviceError::HeldByGateway);
        }
        self.state()
            .ports
            .claim(port)
            .ok_or_else(|| DeviceError::Busy("the app is already working on this board".into()))
    }

    /// The TOWER boards on USB.
    pub fn devices(&self) -> Result<Vec<Device>, DeviceError> {
        list(self.gateway_port().as_deref())
    }

    /// What a free port runs (its answer to `Describe`; nothing is reset or written).
    pub fn describe_device(&self, port: &str) -> Result<Described, DeviceError> {
        let _claim = self.claim(port)?;
        let mut sp = open_console(port, false).map_err(|e| open_error(format!("{e:#}")))?;
        let mut dec = FrameDecoder::new();
        described(describe(&mut *sp, &mut dec, 0x7200, DESCRIBE_WITHIN))
    }

    /// Reset a board into its application (the NRST pulse).
    pub fn reset_device(&self, port: &str) -> Result<(), DeviceError> {
        let _claim = self.claim(port)?;
        open_console(port, true).map_err(|e| open_error(format!("{e:#}")))?;
        Ok(())
    }

    /// Flash `image` onto the board on `port` over its UART bootloader: erase the image's
    /// footprint, write, verify, start it. Blocks until done; `progress` sees every step.
    pub fn flash_device(
        &self,
        port: &str,
        image: &[u8],
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<(), DeviceError> {
        if list(None)?
            .iter()
            .any(|d| d.port == port && d.board == BoardKind::CoreModuleR1)
        {
            return Err(DeviceError::Unsupported);
        }
        let _claim = self.claim(port)?;
        let mut target = tower_flasher::port::Port::open(port)?;
        let result = flash::flash(&mut target, image, &FlashOptions::default(), &mut |p| {
            if let Some(step) = FlashStep::of(&p) {
                progress(step);
            }
        });
        drop(target);
        // A refused dongle may now run the gateway: the supervisor looks again.
        self.state().ports.nudge();
        result.map_err(DeviceError::from)
    }

    /// Pair the node on `port` to the gateway by its cable (the CLI's `tower nodes add --port`):
    /// probe it, learn the gateway's band and channel, mint the key here, register the node on
    /// the gateway (`node_add`), then install the credentials on the node (`Provision`, a typed
    /// frame, so the key never shows in a log); a node that does not take them is removed from
    /// the gateway again. Returns the node's address.
    pub fn pair_by_cable(&self, port: &str, name: &str) -> Result<String, DeviceError> {
        let _claim = self.claim(port)?;
        // 1. The node.
        let mut sp = open_console(port, false).map_err(|e| open_error(format!("{e:#}")))?;
        let mut dec = FrameDecoder::new();
        let info = match describe(&mut *sp, &mut dec, 0x7201, DESCRIBE_WITHIN) {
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
        let addr = topics::node_hex(info.addr);
        // 2. The gateway's network. `describe` and `node_add` are raw RPCs, not `GatewayOp`s:
        // steps of this pairing rather than a front end's request, and `node_add` carries the
        // key, which an op's `Debug` would print.
        let gw = self
            .rpc("describe", serde_json::Value::Null, ANSWER_WITHIN)
            .map_err(gateway_error)?;
        let (gw_addr, band, channel) = gateway_params(&gw)?;
        // 3. The key, minted on this computer.
        let key = tower_mqtt::client::mint_key().map_err(|e| DeviceError::Failed(format!("{e:#}")))?;
        // 4. The gateway first: a node provisioned toward a gateway that does not know it would
        // send into rejection. It waits as long as any request: a shorter wait could give up on a
        // `node_add` that still succeeds, leaving a node the gateway knows and the board does not.
        self.rpc(
            "node_add",
            serde_json::json!({
                "addr": addr,
                "key": tower_mqtt::client::key_hex(&key),
                "name": name.trim(),
                "sleeping": true,
            }),
            ANSWER_WITHIN,
        )
        .map_err(gateway_error)?;
        // 5. The node; it reboots into its new identity on success.
        let provision = MgmtOp::Provision(Provision {
            addr: None,
            gw_addr,
            key,
            band,
            channel,
        });
        let failure = match mgmt_roundtrip(&mut *sp, &mut dec, 0x7202, &provision, PROVISION_WITHIN) {
            MgmtOutcome::Reply(r) if r.result == MGMT_OK => {
                tracing::info!("node {addr} paired by cable on {port}");
                return Ok(addr);
            }
            MgmtOutcome::Reply(r) => DeviceError::Failed(format!(
                "the node refused the credentials ({})",
                tower_mqtt::payload::mgmt_error_str(r.result).unwrap_or("unknown")
            )),
            MgmtOutcome::Timeout { .. } => DeviceError::NoAnswer,
            MgmtOutcome::Failed(e) => DeviceError::Unplugged(e.to_string()),
        };
        // No phantom node on the gateway.
        let _ = self.gateway(GatewayOp::Remove { addr });
        Err(failure)
    }
}

fn gateway_error(e: RpcError) -> DeviceError {
    DeviceError::Gateway(e.to_string())
}

/// The gateway's address, band and channel from its `describe` answer, all required: a node
/// provisioned onto a guessed band or channel could never reach it (and a guessed EU868 band
/// would transmit out of band in the US).
fn gateway_params(gw: &serde_json::Value) -> Result<(u32, u8, u8), DeviceError> {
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
    fn a_port_is_claimed_once_and_freed() {
        let ports = Ports::default();
        let claim = ports.claim("/dev/a").unwrap();
        assert!(ports.is_claimed("/dev/a"));
        assert!(ports.claim("/dev/a").is_none());
        assert!(ports.claim("/dev/b").is_some());
        drop(claim);
        assert!(!ports.is_claimed("/dev/a"));
        assert!(!ports.take_nudge());
        ports.nudge();
        assert!(ports.take_nudge());
        assert!(!ports.take_nudge());
    }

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
        assert_eq!(load_image(dir.path(), "radio_climate").unwrap().len(), 64);
        assert_eq!(load_image(dir.path(), "../etc").unwrap_err().code(), "bad_image");
        assert_eq!(load_image(dir.path(), "missing").unwrap_err().code(), "bad_image");
        assert!(images(&dir.path().join("none")).is_empty());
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
