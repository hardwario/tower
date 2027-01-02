//! What the app does to a board on USB, on a real one (ignored, each by its name):
//!
//!     TOWER_R1=/dev/cu.usbmodem11201 TOWER_IMAGE=radio_motion-r1 \
//!         cargo test -p tower-hub --test boards r1 -- --ignored --nocapture
//!     TOWER_DONGLE=DO00DEFS cargo test -p tower-hub --test boards band -- --ignored --nocapture
//!
//! `TOWER_R1` is the port of a Core Module r1, its bootloader's (`dfu:...`) too, `TOWER_IMAGE` an image of
//! the set `just gui firmware` builds; `TOWER_DONGLE` is the USB serial number of a Radio Dongle with the
//! gateway's firmware. The first test flashes its board. The second moves the gateway to the other band for
//! some seconds, where its nodes do not hear it, and back.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tower_hub::console::{ConsoleLink, Said};
use tower_hub::devices::{BoardKind, Described, FlashStep, load_image};
use tower_hub::state::GatewayState;
use tower_hub::{Band, Paths, Service, ServiceConfig, Silent};

/// The app's service on a data folder of its own.
fn service(dir: &Path, firmware_dir: Option<PathBuf>) -> Service {
    Service::start(ServiceConfig {
        paths: Paths::at(dir),
        simulated: None,
        program: "tower-hub-test".into(),
        version: "test".into(),
        firmware_dir,
        flows: None,
        observer: Arc::new(Silent),
    })
    .unwrap()
}

#[test]
#[ignore = "flashes a Core Module r1: TOWER_R1, TOWER_IMAGE"]
fn a_core_module_r1_is_flashed_in_its_bootloader_and_while_it_runs() {
    let first = std::env::var("TOWER_R1").expect("TOWER_R1: the board's port");
    let name = std::env::var("TOWER_IMAGE").expect("TOWER_IMAGE: an image of the set");
    let set = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gui/src-tauri/firmware");
    let image = load_image(&set, &name).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Some(set));
    let hub = service.handle();
    let listed = |port: &str| hub.list_devices().unwrap().into_iter().find(|d| d.port == port);

    // As it is, and then once more while it runs what the first flash wrote.
    let mut port = first;
    for running in [false, true] {
        let board = listed(&port).unwrap_or_else(|| panic!("no board on {port}"));
        assert_eq!(board.board, BoardKind::CoreModuleR1);
        if running {
            assert!(!board.bootloader);
        }
        let began = Instant::now();
        let mut steps: Vec<FlashStep> = Vec::new();
        let now = hub
            .flash_device(&port, &image, &mut |step| {
                if steps.last().map(std::mem::discriminant) != Some(std::mem::discriminant(&step)) {
                    println!("{:>5.1} s  {step:?}", began.elapsed().as_secs_f32());
                    // Also in its bootloader it is the board on this port, and the only one.
                    let others = hub.list_devices().unwrap();
                    assert!(
                        others.iter().all(|d| d.port == port || !d.bootloader),
                        "{others:?}"
                    );
                }
                steps.push(step);
            })
            .unwrap();
        println!("{:>5.1} s  {port} runs on {now}", began.elapsed().as_secs_f32());
        assert_eq!(steps.first() == Some(&FlashStep::Rebooting), !board.bootloader);
        if !board.bootloader {
            assert_eq!(now, port);
        }
        let board = listed(&now).unwrap();
        assert!(!board.bootloader, "{board:?}");
        match hub.describe_device(&now).unwrap() {
            Described::Tower { firmware, .. } => assert!(name.starts_with(&firmware), "{firmware}"),
            other => panic!("{other:?}"),
        }
        port = now;
    }
}

#[test]
#[ignore = "moves a gateway to the other radio band and back: TOWER_DONGLE"]
fn a_gateway_changes_its_band() {
    let dongle = std::env::var("TOWER_DONGLE").expect("TOWER_DONGLE: its USB serial number");
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), None);
    let hub = service.handle();
    let until = |what: &str, is: &dyn Fn() -> bool| {
        let begun = Instant::now();
        while !is() {
            assert!(begun.elapsed() < Duration::from_secs(30), "no {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    hub.choose_dongle(&dongle).unwrap();
    until("gateway", &|| hub.gateway_network().is_ok());
    let GatewayState::Running { port, .. } = hub.state().gateway() else {
        panic!("{:?}", hub.state().gateway())
    };
    // Somebody looks at its console meanwhile, which stays open.
    hub.open_console(&port).unwrap();
    let link = || hub.state().snapshot().console.map(|c| c.link);
    until("console", &|| link() == Some(ConsoleLink::Gateway));

    let before = hub.gateway_network().unwrap();
    let home = before.band().unwrap();
    let away = match home {
        Band::Eu868 => Band::Us915,
        Band::Us915 => Band::Eu868,
    };
    for band in [away, home] {
        let began = Instant::now();
        let network = hub.set_gateway_band(band).unwrap();
        println!("{:>5.1} s  {network:?}", began.elapsed().as_secs_f32());
        assert_eq!(network.band(), Some(band));
    }
    assert_eq!(hub.gateway_network().unwrap(), before);
    assert_eq!(link(), Some(ConsoleLink::Gateway));
    let lines = hub.state().console_lines(None);
    assert!(
        !lines.iter().any(|l| matches!(l.said, Said::Shell(_))),
        "{lines:?}"
    );
}
