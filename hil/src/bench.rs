//! The bench's boards (`hil.toml`): which port holds which, checked against the live ports before
//! anything is flashed, and the flashing.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tower_host::port::{Board as BoardKind, Port, enumerate, listed_name};

use crate::firmware::build_image;

/// The bench roster, loaded from `hil.toml`. Serial names re-enumerate between sessions, so the
/// fixture is only the *starting* guess; [`Bench::resolve`] re-checks the live roster, verifies
/// each slot holds the right KIND of board, and fails fast with a human-readable message if a
/// board is missing, swapped, or not a TOWER board.
#[derive(Debug, Clone, Deserialize)]
pub struct Bench {
    pub core: Board,
    pub dongle: Board,
    /// Optional: a third board that attacks the other two (`tests/rogue.rs`).
    #[serde(default)]
    pub rogue: Option<Board>,
    pub ppk2: Ppk2Config,
}

/// One board's fixture entry.
#[derive(Debug, Clone, Deserialize)]
pub struct Board {
    /// FTDI serial device path, e.g. `/dev/cu.usbserial-2120`. After [`Bench::resolve`] this is the
    /// board's LIVE path (re-derived from `usb_serial` when that is pinned).
    pub serial: String,
    /// Optional: the board's USB serial number (the FTDI's iSerial, e.g. `hio-core-module-2416969388`
    /// as shown per port in the roster message). Stable across re-enumeration, so when set it is the
    /// key and `serial` is only a fallback/hint. Also the only way to vouch for a board on a
    /// third-party adapter whose serial number carries no TOWER board-type tag.
    #[serde(default)]
    pub usb_serial: Option<String>,
    /// `[dongle]` only: a second Core Module stands in for the Radio Dongle (a bench without one).
    /// The two boards carry the same MCU and radio, so every radio peer test runs on it. Needs
    /// `usb_serial`: with two Core Modules on the bench the board-type tag no longer tells the
    /// slots apart, only the exact serial number does.
    #[serde(default)]
    pub core_module: bool,
    /// `[core]` only: the modules on the board. A test of a module runs where it is, and is skipped
    /// (with a note) where it is not.
    #[serde(default)]
    pub modules: Vec<Module>,
    /// `[rogue]` only: cargo features its firmware needs (`core-module-r1` for a Core Module r1.x).
    #[serde(default)]
    pub features: String,
}

impl Board {
    /// Whether all of `modules` are on the board; says which is missing when not.
    pub fn carries(&self, modules: &[Module]) -> bool {
        let missing: Vec<_> = modules.iter().filter(|m| !self.modules.contains(m)).collect();
        if !missing.is_empty() {
            println!("skipped: not among the [core] board's `modules` in hil.toml: {missing:?}");
        }
        missing.is_empty()
    }
}

/// A module that plugs onto a Core Module, as `hil.toml` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Module {
    Climate,
    Co2,
    Relay,
}

/// PPK2 supply/measure configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct Ppk2Config {
    /// Source-measure voltage (mV). The bench standardises on **1800 mV** (the rail the documented
    /// STOP floor (5.1 µA, bench/lowpower.rs) was measured at; 3.0 V reads ~1 µA higher from
    /// ordinary CMOS leakage, honest at both rails). Pinning one rail keeps runs comparable.
    pub supply_mv: u32,
}

/// Which bench slot a board fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The TOWER Core Module slot (`[core]`).
    Core,
    /// The TOWER Radio Dongle slot (`[dongle]`).
    Dongle,
}

impl Role {
    /// The fixture section name (`core` / `dongle`).
    pub fn name(self) -> &'static str {
        match self {
            Role::Core => "core",
            Role::Dongle => "dongle",
        }
    }

    /// The kind of board that belongs here. The USB serial number HARDWARIO programs into each
    /// board's bridge tells it (`hio-core-module-<id>`, `bc-usb-dongle-r1.0-<id>`), and the OS
    /// reports that from the cached USB descriptor (no port is opened), so the board's TYPE is known
    /// before anything is flashed.
    fn kind(self) -> BoardKind {
        match self {
            Role::Core => BoardKind::CoreModule,
            Role::Dongle => BoardKind::RadioDongle,
        }
    }

    fn board_name(self) -> String {
        format!("TOWER {}", self.kind().name())
    }

    fn other(self) -> Role {
        match self {
            Role::Core => Role::Dongle,
            Role::Dongle => Role::Core,
        }
    }
}

/// The live serial-port roster with USB identity (the very list `tower devices` prints, plus each port's
/// USB serial number). Enumeration reads cached USB descriptors; it never opens a port. An enumeration
/// failure yields an empty roster, which [`Bench::resolve`] then reports as "none present": the right
/// fail-fast.
fn live_ports() -> Vec<Port> {
    enumerate().unwrap_or_default()
}

/// Whether two names are one device: macOS gives every port two (`/dev/cu.X`, `/dev/tty.X`), Linux its
/// links.
fn same_device(a: &str, b: &str) -> bool {
    listed_name(a) == listed_name(b)
}

/// Resolve one fixture slot against the live roster: returns the board's live path, or a one-line
/// problem. Identity, strongest first:
///
/// 1. `usb_serial` pinned → the port with exactly that USB serial number (path is only a hint); a
///    serial with the other role's tag is refused, except a Core Module that `core_module` lets
///    stand in for the Dongle;
/// 2. otherwise the fixture path must be present, and the port's USB serial number must name THIS
///    role's kind of board ([`Role::kind`]): the other role's kind means the cables/slots are
///    swapped, none means some other FTDI sits at the path; either way `tower flash` would
///    erase the wrong device, so refuse. A USB port that reports no serial number can't be checked
///    and is accepted with a warning; a non-USB port (Bluetooth, PCI) is never a TOWER board.
fn resolve_board(role: Role, board: &Board, live: &[Port]) -> Result<String, String> {
    let r = role.name();
    if board.core_module && (role != Role::Dongle || board.usb_serial.is_none()) {
        return Err(format!(
            "{r}: core_module = true lets a second Core Module stand in for the Radio Dongle: it goes \
             under [dongle], with that board's exact usb_serial"
        ));
    }
    if let Some(sn) = &board.usb_serial {
        if BoardKind::from_usb_serial(sn) == Some(role.other().kind()) && !board.core_module {
            return Err(format!(
                "{r}: pinned usb_serial {sn} is a {}; it belongs in [{}]{}",
                role.other().board_name(),
                role.other().name(),
                match role {
                    Role::Core => "",
                    Role::Dongle => " (a second Core Module as the radio peer needs core_module = true)",
                }
            ));
        }
        return resolve_pinned(r, sn, &board.serial, live);
    }
    let Some(port) = live.iter().find(|p| same_device(&p.name, &board.serial)) else {
        return Err(format!("{r}: fixture serial {} not present", board.serial));
    };
    if !port.usb {
        return Err(format!(
            "{r}: {} is not a USB serial port, so not a TOWER board",
            port.name
        ));
    }
    match &port.usb_serial {
        Some(_) if port.board() == Some(role.kind()) => Ok(board.serial.clone()),
        Some(sn) if port.board() == Some(role.other().kind()) => Err(format!(
            "{r}: {} is a {} (USB serial {sn}), not a {}: cables or hil.toml slots swapped?",
            board.serial,
            role.other().board_name(),
            role.board_name()
        )),
        Some(sn) => Err(format!(
            "{r}: {} (USB serial {sn}) is not a {}: refusing to flash an unknown device. If it IS \
             the board (e.g. on a third-party adapter), pin it: usb_serial = \"{sn}\" under [{r}]",
            board.serial,
            role.board_name()
        )),
        None => {
            eprintln!(
                "HIL: warning: {r} port {} reports no USB serial number; its board type can't be \
                 verified; trusting the fixture path",
                board.serial
            );
            Ok(board.serial.clone())
        }
    }
}

/// The port of the board with exactly the USB serial number `sn`, for the slot `r`; `hint` is the
/// fixture's path, for the message.
fn resolve_pinned(r: &str, sn: &str, hint: &str, live: &[Port]) -> Result<String, String> {
    let hits: Vec<&Port> = live
        .iter()
        .filter(|p| p.usb_serial.as_deref() == Some(sn))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.name.clone()),
        [] => Err(format!(
            "{r}: no port with USB serial {sn} (fixture path hint {hint})"
        )),
        many => Err(format!(
            "{r}: USB serial {sn} matches several devices ({}): ambiguous, refusing to guess",
            many.iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The `[rogue]` slot: any TOWER board, so its serial number has to say which, and it is neither of
/// the two under attack.
fn resolve_rogue(bench: &Bench, live: &[Port]) -> Result<String, String> {
    let Some(board) = &bench.rogue else {
        return Err("rogue: no [rogue] board in the fixture".to_string());
    };
    let Some(sn) = &board.usb_serial else {
        return Err("rogue: pin the board, usb_serial = \"...\" under [rogue]".to_string());
    };
    let path = resolve_pinned("rogue", sn, &board.serial, live)?;
    for (slot, other) in [("core", &bench.core), ("dongle", &bench.dongle)] {
        if same_device(&path, &other.serial) {
            return Err(format!(
                "rogue: {path} is the {slot} board; the rogue is a third one"
            ));
        }
    }
    Ok(path)
}

impl Bench {
    /// Load the fixture from a TOML file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("HIL: cannot read fixture {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("HIL: bad fixture {}: {e}", path.display()))
    }

    /// The bench's fixture: the file `TOWER_HIL_FIXTURE` names (another bench, without editing the
    /// committed one), else `hil.toml` next to this crate's `Cargo.toml`.
    pub fn load_default() -> Result<Self, String> {
        match std::env::var_os("TOWER_HIL_FIXTURE") {
            Some(path) => Self::load(path),
            None => Self::load(concat!(env!("CARGO_MANIFEST_DIR"), "/hil.toml")),
        }
    }

    /// The fixture entry for `role`.
    pub fn board(&self, role: Role) -> &Board {
        match role {
            Role::Core => &self.core,
            Role::Dongle => &self.dongle,
        }
    }

    /// Re-resolve both boards against the LIVE port roster, since FTDI names re-enumerate, and
    /// verify each slot's identity (`resolve_board`: pinned USB serial, else the board-type tag
    /// in the port's USB serial number) and that core ≠ dongle. On success the fixture paths are
    /// rewritten to the live ones. On any problem this returns a fail-fast message naming it plus
    /// every port present (with its USB serial), so the operator fixes `hil.toml` (or the cabling)
    /// immediately instead of watching a test hang on a dead port (or erase the wrong board).
    pub fn resolve(&mut self) -> Result<(), String> {
        self.resolve_against(&live_ports())
    }

    fn resolve_against(&mut self, live: &[Port]) -> Result<(), String> {
        let core = resolve_board(Role::Core, &self.core, live);
        let dongle = resolve_board(Role::Dongle, &self.dongle, live);
        let mut problems: Vec<String> = [&core, &dongle]
            .into_iter()
            .filter_map(|r| r.as_ref().err().cloned())
            .collect();
        if let (Ok(c), Ok(d)) = (&core, &dongle)
            && same_device(c, d)
        {
            problems.push(format!(
                "core and dongle both resolve to {c}; one board can't fill both slots"
            ));
        }
        if problems.is_empty() {
            self.core.serial = core.unwrap_or_default();
            self.dongle.serial = dongle.unwrap_or_default();
            return Ok(());
        }
        Err(format!(
            "HIL bench roster mismatch: re-resolve ports (they re-enumerate each session):\n{}\n\
             ports present now:\n{}\n\
             Fix hil.toml (serial paths, or pin usb_serial) or the cabling, then re-run.",
            problems
                .iter()
                .map(|p| format!("  {p}"))
                .collect::<Vec<_>>()
                .join("\n"),
            roster_listing(live)
        ))
    }

    /// Flash `bin` to the board in `role` over the UART bootloader (`tower flash`), re-verifying the
    /// slot's identity against the live roster IMMEDIATELY before the erase, since a build can take long
    /// enough for a cable to be moved. Sequential by design: concurrent FTDI flashing is unreliable
    /// (Write-Memory timeouts / re-enumeration, see docs/firmware/test-plan.md, section 3).
    pub fn flash(&self, role: Role, bin: &Path) -> Result<(), String> {
        let path = resolve_board(role, self.board(role), &live_ports())
            .map_err(|e| format!("HIL: refusing to flash: {e}"))?;
        Self::flash_port(&path, bin)
    }

    /// Build the hostile firmware (`bench/net_rogue.rs`) for the `[rogue]` board, flash it and
    /// return the board's port, looked up again: a Core Module r1.x comes back as a new device.
    pub fn flash_rogue(&self) -> Result<String, String> {
        let features = self.rogue.as_ref().map_or("", |b| b.features.as_str());
        let bin = build_image("example", "net_rogue", features)?;
        let path = resolve_rogue(self, &live_ports()).map_err(|e| format!("HIL: refusing to flash: {e}"))?;
        Self::flash_port(&path, &bin)?;
        let give_up = Instant::now() + Duration::from_secs(10);
        loop {
            match resolve_rogue(self, &live_ports()) {
                Err(_) if Instant::now() < give_up => std::thread::sleep(Duration::from_millis(200)),
                found => return found,
            }
        }
    }

    fn flash_port(path: &str, bin: &Path) -> Result<(), String> {
        let out = Command::new("tower")
            .args(["flash", "-d", path])
            .arg(bin)
            .output()
            .map_err(|e| format!("HIL: spawn `tower flash`: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "HIL: `tower flash -d {path} {}` failed:\n{}\n{}",
                bin.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    }
}

/// The roster as the operator needs to see it: each live port with its USB serial number.
fn roster_listing(live: &[Port]) -> String {
    if live.is_empty() {
        return "  (none; is any board plugged in?)".to_string();
    }
    live.iter()
        .map(|p| match (&p.usb_serial, p.usb) {
            (Some(sn), _) => format!("  {}  (USB serial {sn})", p.name),
            (None, true) => format!("  {}  (USB, no serial number)", p.name),
            (None, false) => format!("  {}  (not USB)", p.name),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Startup roster resolution: load the default fixture, then resolve + identity-check both boards.
/// Every integration test calls this first so a missing or mis-cabled board fails with the roster
/// message rather than a serial timeout ten seconds later (or a flash of the wrong device).
pub fn bench_or_fail() -> Bench {
    let mut bench = Bench::load_default().unwrap_or_else(|e| panic!("{e}"));
    if let Err(e) = bench.resolve() {
        panic!("{e}");
    }
    bench
}

/// Roster load for a group that needs the **Core Module alone** (its modules, no radio peer):
/// resolves and identity-checks the Core's port like [`bench_or_fail`], and leaves the Dongle's
/// slot alone, so the group runs on a bench without one.
pub fn bench_or_fail_core() -> Bench {
    let mut bench = Bench::load_default().unwrap_or_else(|e| panic!("{e}"));
    let live = live_ports();
    match resolve_board(Role::Core, &bench.core, &live) {
        Ok(path) => bench.core.serial = path,
        Err(e) => panic!(
            "HIL bench roster mismatch:\n  {e}\nports present now:\n{}\nFix hil.toml or the cabling, then re-run.",
            roster_listing(&live)
        ),
    }
    bench
}

/// Roster load for the **power** group: deliberately does NOT resolve or require any FTDI console
/// port. The power test flashes the Core over SWD (J-Link, found by probe-rs `--chip`) and
/// measures via the PPK2 (found by USB VID), so it needs no FTDI. The supported power topology is a
/// PPK2-powered Core whose FTDI adapter is **data-only** (no VBUS) and may stay plugged; a
/// VBUS-carrying USB back-feeds VDD through the LDO and is caught by the test's plausibility floor
/// (the PPK2 then reads ~0 µA), not by looking at the port roster.
pub fn bench_or_fail_power() -> Bench {
    Bench::load_default().unwrap_or_else(|e| panic!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_schema_parses() {
        // Parse a FIXED inline fixture: this smoke-tests the TOML schema without coupling to
        // whichever ports the current bench's committed hil.toml happens to name (they
        // re-enumerate per session and the operator edits them: a CP210x adapter, a Linux
        // /dev/ttyUSB0, or a Windows COM7 must not fail a plain `cargo test`). The live serials
        // are validated at resolve time against the live port roster, not here.
        let text = concat!(
            "[core]\nserial = \"/dev/ttyUSB0\"\n",
            "[dongle]\nserial = \"COM7\"\n",
            "[ppk2]\nsupply_mv = 1800\n",
        );
        let bench: Bench = toml::from_str(text).expect("fixture schema must parse");
        assert_eq!(bench.core.serial, "/dev/ttyUSB0");
        assert_eq!(bench.dongle.serial, "COM7");
        assert_eq!(bench.ppk2.supply_mv, 1800);
        assert!(!bench.core.carries(&[Module::Climate]), "none named");
    }

    /// The modules the fixture names are what the tests of modules go by; a misspelt one is refused.
    #[test]
    fn the_modules_on_the_board_are_the_fixtures() {
        let board = |modules: &str| toml::from_str::<Board>(&format!("serial = \"x\"\nmodules = {modules}"));
        let core = board("[\"climate\", \"co2\"]").expect("parses");
        assert!(core.carries(&[Module::Climate, Module::Co2]) && core.carries(&[]));
        assert!(!core.carries(&[Module::Climate, Module::Relay]));
        assert!(board("[\"climat\"]").is_err());
    }

    #[test]
    fn fixture_usb_serial_is_optional() {
        let text = concat!(
            "[core]\nserial = \"/dev/cu.usbserial-140\"\nusb_serial = \"hio-core-module-1\"\n",
            "[dongle]\nserial = \"/dev/cu.usbserial-120\"\n",
            "[ppk2]\nsupply_mv = 1800\n",
        );
        let bench: Bench = toml::from_str(text).expect("fixture with usb_serial parses");
        assert_eq!(bench.core.usb_serial.as_deref(), Some("hio-core-module-1"));
        assert_eq!(
            bench.dongle.usb_serial, None,
            "a path-only entry is a supported mode (identity from the FTDI's board-type tag)"
        );
    }

    // --- Roster identity (H5): pure, over a synthetic live roster ------------------------

    const CORE_SN: &str = "hio-core-module-2416969388";
    const DONGLE_SN: &str = "bc-usb-dongle-r1.0-6435252593b5";

    fn port(name: &str, sn: Option<&str>) -> Port {
        Port {
            name: name.to_string(),
            usb: true,
            usb_serial: sn.map(str::to_string),
            usb_id: None,
        }
    }

    fn mac_roster() -> Vec<Port> {
        vec![
            Port {
                name: "/dev/cu.Bluetooth-Incoming-Port".into(),
                usb: false,
                usb_serial: None,
                usb_id: None,
            },
            port("/dev/cu.usbserial-2110", Some(CORE_SN)),
            port("/dev/cu.usbserial-120", Some(DONGLE_SN)),
            port("/dev/cu.usbserial-999", Some("FT8X1234")), // some other FTDI
        ]
    }

    fn board(path: &str, sn: Option<&str>) -> Board {
        Board {
            serial: path.to_string(),
            usb_serial: sn.map(str::to_string),
            core_module: false,
            modules: Vec::new(),
            features: String::new(),
        }
    }

    #[test]
    fn resolve_board_by_tagged_path() {
        let live = mac_roster();
        assert_eq!(
            resolve_board(Role::Core, &board("/dev/cu.usbserial-2110", None), &live).unwrap(),
            "/dev/cu.usbserial-2110"
        );
        // The tty. twin names the same device.
        assert!(resolve_board(Role::Core, &board("/dev/tty.usbserial-2110", None), &live).is_ok());
        assert!(resolve_board(Role::Dongle, &board("/dev/cu.usbserial-120", None), &live).is_ok());
    }

    #[test]
    fn resolve_board_rejects_swapped_unknown_missing_and_non_usb() {
        let live = mac_roster();
        let swapped = resolve_board(Role::Core, &board("/dev/cu.usbserial-120", None), &live).unwrap_err();
        assert!(swapped.contains("swapped"), "{swapped}");
        let unknown = resolve_board(Role::Dongle, &board("/dev/cu.usbserial-999", None), &live).unwrap_err();
        assert!(
            unknown.contains("usb_serial = \"FT8X1234\""),
            "tells how to vouch: {unknown}"
        );
        let missing = resolve_board(Role::Core, &board("/dev/cu.usbserial-140", None), &live).unwrap_err();
        assert!(missing.contains("not present"), "{missing}");
        let bt =
            resolve_board(Role::Core, &board("/dev/cu.Bluetooth-Incoming-Port", None), &live).unwrap_err();
        assert!(bt.contains("not a USB"), "{bt}");
    }

    #[test]
    fn resolve_board_by_pinned_usb_serial() {
        let live = mac_roster();
        // A stale path hint is overridden by the pinned serial.
        assert_eq!(
            resolve_board(Role::Core, &board("/dev/cu.usbserial-140", Some(CORE_SN)), &live).unwrap(),
            "/dev/cu.usbserial-2110"
        );
        // Pinning vouches for an untagged third-party adapter.
        assert_eq!(
            resolve_board(Role::Dongle, &board("", Some("FT8X1234")), &live).unwrap(),
            "/dev/cu.usbserial-999"
        );
        // A pinned serial of the OTHER board type is a misconfiguration.
        assert!(resolve_board(Role::Core, &board("", Some(DONGLE_SN)), &live).is_err());
        // Absent → error; two distinct devices with one serial → ambiguous.
        assert!(resolve_board(Role::Core, &board("", Some("hio-core-module-0")), &live).is_err());
        let mut dup = live.clone();
        dup.push(port("/dev/cu.usbserial-3000", Some(CORE_SN)));
        let amb = resolve_board(Role::Core, &board("", Some(CORE_SN)), &dup).unwrap_err();
        assert!(amb.contains("ambiguous"), "{amb}");
    }

    /// A second Core Module fills the Dongle's slot only when the fixture says so and pins it.
    #[test]
    fn a_pinned_core_module_can_stand_in_for_the_dongle() {
        const PEER_SN: &str = "hio-core-module-2416968517";
        let mut live = mac_roster();
        live.push(port("/dev/cu.usbserial-2120", Some(PEER_SN)));
        let peer = |sn: Option<&str>| Board {
            core_module: true,
            ..board("/dev/cu.usbserial-2120", sn)
        };
        assert_eq!(
            resolve_board(Role::Dongle, &peer(Some(PEER_SN)), &live).unwrap(),
            "/dev/cu.usbserial-2120"
        );
        let refused = resolve_board(Role::Dongle, &board("", Some(PEER_SN)), &live).unwrap_err();
        assert!(refused.contains("core_module = true"), "{refused}");
        assert!(
            resolve_board(Role::Dongle, &peer(None), &live).is_err(),
            "not by path alone"
        );
        assert!(
            resolve_board(Role::Core, &peer(Some(PEER_SN)), &live).is_err(),
            "[dongle] only"
        );
        // The board under test can't be its own peer.
        let mut same = Bench {
            core: board("", Some(PEER_SN)),
            dongle: peer(Some(PEER_SN)),
            rogue: None,
            ppk2: Ppk2Config { supply_mv: 1800 },
        };
        assert!(same.resolve_against(&live).unwrap_err().contains("both resolve"));
    }

    #[test]
    fn bench_resolve_rewrites_paths_and_rejects_one_board_in_both_slots() {
        let live = mac_roster();
        let mut bench = Bench {
            core: board("/dev/cu.usbserial-140", Some(CORE_SN)),
            dongle: board("/dev/tty.usbserial-120", None),
            rogue: None,
            ppk2: Ppk2Config { supply_mv: 1800 },
        };
        bench.resolve_against(&live).expect("resolves");
        assert_eq!(
            bench.core.serial, "/dev/cu.usbserial-2110",
            "re-enumerated path picked up"
        );

        let mut same = Bench {
            core: board("", Some("FT8X1234")),
            dongle: board("", Some("FT8X1234")),
            rogue: None,
            ppk2: Ppk2Config { supply_mv: 1800 },
        };
        let err = same.resolve_against(&live).unwrap_err();
        assert!(err.contains("both resolve"), "{err}");
        assert!(err.contains(CORE_SN), "roster lists USB serials: {err}");
    }

    /// The hostile firmware goes only to the board the fixture names, and never to a board under test.
    #[test]
    fn the_rogue_is_a_pinned_third_board() {
        const ROGUE_SN: &str = "hio-core-module-r1-1147";
        let mut live = mac_roster();
        live.push(port("/dev/cu.usbmodem1201", Some(ROGUE_SN)));
        let bench = |rogue| Bench {
            core: board("/dev/cu.usbserial-2110", Some(CORE_SN)),
            dongle: board("/dev/cu.usbserial-120", None),
            rogue,
            ppk2: Ppk2Config { supply_mv: 1800 },
        };
        assert_eq!(
            resolve_rogue(&bench(Some(board("", Some(ROGUE_SN)))), &live).unwrap(),
            "/dev/cu.usbmodem1201"
        );
        for (rogue, why) in [
            (None, "no [rogue] board"),
            (Some(board("/dev/cu.usbmodem1201", None)), "pin the board"),
            (Some(board("", Some("hio-core-module-0"))), "no port with"),
            (Some(board("", Some(CORE_SN))), "is the core board"),
        ] {
            let err = resolve_rogue(&bench(rogue), &live).unwrap_err();
            assert!(err.contains(why), "{err}");
        }
    }

    #[test]
    fn committed_fixture_loads() {
        // The committed hil.toml must still be structurally valid + name both boards, but we do
        // NOT assert specific port strings or supply voltage (bench-local, operator-edited).
        let bench = Bench::load_default().expect("hil.toml must parse");
        assert!(!bench.core.serial.is_empty(), "core serial must be set");
        assert!(!bench.dongle.serial.is_empty(), "dongle serial must be set");
    }
}
