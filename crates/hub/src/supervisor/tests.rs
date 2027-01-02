//! The supervisor's decisions, and the rules of the chosen dongle through a whole service: on a
//! [`Bench`] of fake dongles that a test plugs in and out.

use std::sync::{Mutex, MutexGuard};

use serde_json::json;
use tower_host::mgmt::DeviceInfoOwned;
use tower_host::port::OpenError;
use tower_mqtt::bridge::Device;
use tower_mqtt::broker::BrokerError;
use tower_mqtt::config::ConfigError;
use tower_mqtt::engine::{Input, Leave};
use tower_mqtt::probe::Wanted;
use tower_mqtt::serial::Outbound;

use super::*;
use crate::console::Cable;
use crate::devices::{Described, DeviceError, LoadedImage, Role};
use crate::scenario::{Scenario, SimCmd};
use crate::simulate::{FakeDongle, SimRequest, device_info};
use crate::state::LinkState;
use crate::{Error, Paths, Request, Service, ServiceConfig, ServiceHandle, payload};

const A: &str = "bc-usb-dongle-a";
const B: &str = "bc-usb-dongle-b";

#[test]
fn the_settings_make_the_embedded_broker() {
    let mut settings = BrokerSettings::default();
    let broker = embedded(&settings);
    assert_eq!(broker.listen, Some("127.0.0.1:1883".parse().unwrap()));
    assert!(broker.identity.is_none());

    settings.bind = " 127.0.0.1:1999 ".into();
    settings.tls_identity = "/etc/tower/broker.p12".into();
    settings.tls_identity_password = "secret".into();
    let broker = embedded(&settings);
    assert_eq!(broker.listen, Some("127.0.0.1:1999".parse().unwrap()));
    let identity = broker.identity.unwrap();
    assert_eq!(identity.path, std::path::Path::new("/etc/tower/broker.p12"));
    assert_eq!(identity.password, "secret");
}

#[test]
fn a_refusal_says_what_to_do_in_the_app() {
    let node = Refusal::WrongFirmware {
        port: "/dev/a".into(),
        firmware: "radio_button".into(),
        wanted: Wanted::Gateway,
    };
    assert_eq!(
        refused_because(&node, A),
        (
            RefusedWhy::OtherFirmware,
            "/dev/a is a Radio Dongle running \"radio_button\", not the gateway firmware: flash \
             radio_gateway onto it"
                .to_string()
        )
    );
    // A board that may be a node is not one to flash.
    assert_eq!(
        refused_because(&node, "DO00DEFS"),
        (
            RefusedWhy::OtherBoard,
            "/dev/a runs \"radio_button\", not the gateway firmware".to_string()
        )
    );
    // The other refusals keep the bridge's words.
    let mute = Refusal::DeviceTimeout {
        port: "/dev/a".into(),
    };
    assert_eq!(refused_because(&mute, A), (RefusedWhy::Silent, mute.to_string()));
}

fn open_error(kind: OpenErrorKind) -> StartError {
    StartError::Port(OpenError {
        port: "/dev/a".into(),
        kind,
        reason: "why".into(),
    })
}

#[test]
fn every_failed_start_has_its_state_and_its_next_try() {
    let dongle = SeenDongle {
        port: "/dev/a".into(),
        usb_serial: A.into(),
    };
    let after = |why: StartError| not_started(why.into(), &dongle, Vec::new());

    let mute = Refusal::DeviceTimeout {
        port: "/dev/a".into(),
    };
    let (state, next) = after(StartError::Refused(mute));
    assert!(matches!(state, GatewayState::Refused { .. }), "{state:?}");
    assert_eq!(next, Next::PortsChange(Vec::new()));

    let (state, next) = after(open_error(OpenErrorKind::Busy));
    assert!(matches!(state, GatewayState::Busy { .. }), "{state:?}");
    assert_eq!(next, Next::After(BUSY_EVERY));

    let lost = |state: &GatewayState| match state {
        GatewayState::Lost { why, .. } => *why,
        other => panic!("{other:?}"),
    };
    let (state, next) = after(StartError::Config(ConfigError::Prefix("a bad prefix".into())));
    assert_eq!(lost(&state), LostWhy::Settings);
    assert_eq!(next, Next::Settings);

    // The broker's port in use is not the dongle's.
    let taken = BrokerError::Bind {
        listen: "127.0.0.1:1883".parse().unwrap(),
        error: std::io::ErrorKind::AddrInUse.into(),
    };
    let (state, next) = after(StartError::Broker(taken));
    assert_eq!(lost(&state), LostWhy::Broker);
    assert_eq!(next, Next::After(BROKER_EVERY));

    let (state, next) = after(open_error(OpenErrorKind::NotFound));
    assert_eq!(lost(&state), LostWhy::Other);
    assert_eq!(next, Next::After(LOST_EVERY));
}

/// What a fake dongle does when it is opened.
#[derive(Clone, Copy, PartialEq)]
enum Runs {
    Gateway,
    OtherFirmware,
    /// It answers a check as a gateway, but its port is then taken by another program.
    TakenAfterCheck,
}

struct Dongle {
    port: &'static str,
    usb_serial: &'static str,
    plugged: bool,
    runs: Runs,
    /// The bridge starts on it so far, refused ones too.
    starts: usize,
    /// The running bridge's ends: its simulation commands and its engine.
    sim: Option<Sender<SimRequest>>,
    engine: Option<Sender<Input>>,
}

/// Fake USB ports with the dongles a test lists. Each has one node, named after its serial number.
struct Bench(Mutex<Vec<Dongle>>);

impl Bench {
    fn new(dongles: &[(&'static str, &'static str)]) -> Arc<Self> {
        let dongles = dongles.iter().map(|&(port, usb_serial)| Dongle {
            port,
            usb_serial,
            plugged: true,
            runs: Runs::Gateway,
            starts: 0,
            sim: None,
            engine: None,
        });
        Arc::new(Self(Mutex::new(dongles.collect())))
    }

    fn dongles(&self) -> MutexGuard<'_, Vec<Dongle>> {
        self.0.lock().unwrap()
    }

    fn with<T>(&self, usb_serial: &str, act: impl FnOnce(&mut Dongle) -> T) -> T {
        let mut dongles = self.dongles();
        act(dongles.iter_mut().find(|d| d.usb_serial == usb_serial).unwrap())
    }

    fn starts(&self, usb_serial: &str) -> usize {
        self.with(usb_serial, |d| d.starts)
    }

    fn runs(&self, usb_serial: &str, runs: Runs) {
        self.with(usb_serial, |d| d.runs = runs);
    }

    fn unplug(&self, usb_serial: &str) {
        self.with(usb_serial, |d| {
            d.plugged = false;
            d.command(SimCmd::Disconnect { for_s: None });
        });
    }

    /// Plug the dongle into the socket `port`.
    fn plug(&self, usb_serial: &str, port: &'static str) {
        self.with(usb_serial, |d| {
            d.plugged = true;
            d.port = port;
            if let Some(engine) = &d.engine {
                let _ = engine.send(Input::SerialMoved { port: port.into() });
            }
            d.command(SimCmd::Reconnect);
        });
    }

    /// End the running bridge's engine as a crash would: nobody asked for it.
    fn crash(&self, usb_serial: &str) {
        self.with(usb_serial, |d| {
            let stop = Input::Stop(Leave::Everything);
            d.engine.as_ref().unwrap().send(stop).unwrap();
        });
    }
}

impl Dongle {
    fn command(&self, cmd: SimCmd) {
        if let Some(sim) = &self.sim {
            let _ = sim.send((cmd, mpsc::channel().0));
        }
    }

    fn scenario(&self) -> Scenario {
        let node = json!({"kind": "climate", "name": self.usb_serial});
        let mut scenario: Scenario =
            serde_json::from_value(json!({"pace": "fast", "nodes": [node]})).unwrap();
        // A pairing window stays open until it is cancelled.
        scenario.pace.join_after = Duration::from_secs(3600);
        scenario
    }
}

/// A fake dongle that hands its bridge's engine to the bench.
struct OnBench {
    fake: FakeDongle,
    engine: Sender<Sender<Input>>,
}

impl Device for OnBench {
    fn run(self: Box<Self>, input: Sender<Input>, frames: Receiver<Outbound>) {
        let _ = self.engine.send(input.clone());
        Box::new(self.fake).run(input, frames);
    }
}

impl Usb for Bench {
    fn ports(&self) -> Result<Vec<Port>, String> {
        let dongles = self.dongles();
        let plugged = dongles.iter().filter(|d| d.plugged);
        Ok(plugged
            .map(|d| Port {
                name: d.port.into(),
                usb: true,
                usb_serial: Some(d.usb_serial.into()),
                usb_id: Some((0x0403, 0x6015)),
            })
            .collect())
    }

    fn describe(&self, port: &str) -> Result<Described, DeviceError> {
        let dongles = self.dongles();
        let dongle = dongles.iter().find(|d| d.plugged && d.port == port).unwrap();
        let (role, firmware) = match dongle.runs {
            Runs::Gateway | Runs::TakenAfterCheck => (Role::Gateway, "radio_gateway"),
            Runs::OtherFirmware => (Role::Node, "radio_button"),
        };
        Ok(Described::Tower {
            role,
            firmware: firmware.into(),
            version: "test".into(),
            addr: "0x00000001".into(),
            provisioned: true,
            paired_to: None,
        })
    }

    fn console(&self, _port: &str) -> Result<Box<dyn Cable>, OpenError> {
        unreachable!("no test here opens one")
    }

    fn start(&self, port: &str, config: BridgeConfig, _hub: &Sender<HubMsg>) -> Result<Bridge, StartError> {
        let mut dongles = self.dongles();
        let dongle = dongles.iter_mut().find(|d| d.plugged && d.port == port).unwrap();
        dongle.starts += 1;
        match dongle.runs {
            Runs::Gateway => {}
            Runs::OtherFirmware => {
                return Err(StartError::Refused(Refusal::WrongFirmware {
                    port: port.into(),
                    firmware: "radio_button".into(),
                    wanted: Wanted::Gateway,
                }));
            }
            Runs::TakenAfterCheck => {
                return Err(open_error(OpenErrorKind::Busy));
            }
        }
        let scenario = dongle.scenario();
        let info: DeviceInfoOwned = device_info(&scenario);
        let (sim, commands) = mpsc::channel();
        let (engine, engine_of) = mpsc::channel();
        let device = OnBench {
            fake: FakeDongle::new(&scenario, commands, Arc::default()),
            engine,
        };
        let bridge = Bridge::start_on(&config, port.into(), Box::new(device), info)?;
        dongle.sim = Some(sim);
        dongle.engine = engine_of.recv().ok();
        Ok(bridge)
    }
}

/// A service on a bench, with a data folder and a broker port of its own.
struct Rig {
    hub: ServiceHandle,
    service: Service,
    paths: Paths,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new(bench: &Arc<Bench>, chosen: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut settings = Settings::default();
        settings.broker.bind = free.local_addr().unwrap().to_string();
        drop(free);
        settings.gateway.dongle = chosen.map(String::from);
        settings.save(&paths.settings()).unwrap();
        let config = ServiceConfig::test(paths.clone());
        let service = Service::start_with(config, bench.clone()).unwrap();
        Self {
            hub: service.handle(),
            service,
            paths,
            _dir: dir,
        }
    }

    fn wait(&self, what: &str, done: impl Fn(&GatewayState) -> bool) {
        self.wait_state(what, |s| done(&s.gateway()));
    }

    fn wait_state(&self, what: &str, done: impl Fn(&ServiceState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self.hub.state()) {
            let state = self.hub.state().snapshot();
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {state:#?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until the gateway runs on the dongle, online, and its node is the only one shown.
    fn wait_running(&self, usb_serial: &str) {
        self.wait_state(&format!("the network of {usb_serial}"), |s| {
            let online = (s.snapshot().status).is_some_and(|st| st.state == payload::GatewayState::Online);
            let nodes: Vec<String> = s.nodes().into_iter().map(|n| n.node.name).collect();
            runs_on(&s.gateway(), usb_serial) && online && nodes == [usb_serial]
        });
    }

    /// Wait until the user is asked, with these dongles to choose from.
    fn wait_asking(&self, usb_serials: &[&str]) {
        self.wait(&format!("the question with {usb_serials:?}"), |g| {
            matches!(g, GatewayState::Asking { dongles }
                if dongles.iter().map(|d| d.usb_serial.as_str()).eq(usb_serials.iter().copied()))
        });
    }

    /// Wait until the app reads its broker and knows that no gateway runs on it.
    fn wait_no_gateway(&self) {
        self.wait_state("the broker without a gateway", |s| {
            matches!(s.link(), LinkState::Connected { .. })
                && self.hub.ask_gateway(Request::Describe) == Err(Error::NoGateway)
        });
    }

    fn saved(&self) -> Option<String> {
        Settings::load(&self.paths.settings()).settings.gateway.dongle
    }

    fn end(self) {
        assert!(self.service.shutdown(Duration::from_secs(5)));
    }
}

fn runs_on(gateway: &GatewayState, usb_serial: &str) -> bool {
    matches!(gateway, GatewayState::Running { usb_serial: on, .. } if on == usb_serial)
}

/// Long enough for the supervisor to look at the ports again, more than once.
fn some_rounds() {
    std::thread::sleep(PORTS_EVERY + SEARCH_EVERY);
}

#[test]
fn the_gateway_stays_on_the_dongle_chosen_last() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);

    // A goes: its nodes stay in sight and B is offered, never taken.
    bench.unplug(A);
    rig.wait_asking(&[B]);
    some_rounds();
    rig.wait_asking(&[B]);
    assert_eq!(rig.hub.state().nodes().len(), 1);
    assert_eq!(bench.starts(B), 0);

    rig.hub.choose_dongle(B).unwrap();
    rig.wait_running(B);
    assert_eq!(rig.saved().as_deref(), Some(B));

    // A comes back, and changes nothing.
    bench.plug(A, "/dev/a");
    some_rounds();
    rig.wait_running(B);
    assert_eq!((bench.starts(A), bench.starts(B)), (1, 1));

    // Both plugged in, the gateway running: A again, by a choice.
    rig.hub.choose_dongle(A).unwrap();
    rig.wait_running(A);
    assert_eq!(rig.saved().as_deref(), Some(A));
    rig.end();
}

#[test]
fn a_gateway_nobody_chose_a_dongle_for_asks() {
    let bench = Bench::new(&[("/dev/a", A)]);
    let rig = Rig::new(&bench, None);
    // A single dongle is offered too, not taken.
    rig.wait_asking(&[A]);
    some_rounds();
    rig.wait_asking(&[A]);
    assert_eq!(bench.starts(A), 0);

    // Unplugged meanwhile: nothing to offer, and nothing to choose.
    bench.unplug(A);
    rig.wait_asking(&[]);
    let gone = rig.hub.choose_dongle(A).unwrap_err();
    assert_eq!(gone.code(), "unplugged", "{gone}");
    assert_eq!(rig.saved(), None);

    bench.plug(A, "/dev/a");
    rig.hub.choose_dongle(A).unwrap();
    rig.wait_running(A);
    rig.end();
}

#[test]
fn the_chosen_dongle_starts_and_resumes_in_any_socket() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B)]);
    bench.unplug(A);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_asking(&[B]);
    bench.plug(A, "/dev/elsewhere");
    rig.wait_running(A);

    // Out and in another socket: the same bridge resumes there.
    bench.unplug(A);
    rig.wait_asking(&[B]);
    bench.plug(A, "/dev/a");
    // The gateway's from the first moment: the Devices page does not open its port before it.
    assert_eq!(
        rig.hub.describe_device("/dev/a").err(),
        Some(Error::Device(DeviceError::HeldByGateway))
    );
    rig.wait(
        "A running on its new port",
        |g| matches!(g, GatewayState::Running { port, .. } if port == "/dev/a"),
    );
    rig.wait_running(A);
    assert_eq!((bench.starts(A), bench.starts(B)), (1, 0));
    let marked: Vec<(String, bool)> = (rig.hub.list_devices().unwrap().into_iter())
        .map(|d| (d.port, d.gateway))
        .collect();
    assert_eq!(marked, [("/dev/a".into(), true), ("/dev/b".into(), false)]);
    rig.end();
}

#[test]
fn a_refused_choice_changes_nothing() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B)]);
    bench.runs(B, Runs::OtherFirmware);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);

    let refused = rig.hub.choose_dongle(B).unwrap_err();
    assert_eq!(refused.code(), "not_a_gateway", "{refused}");
    assert!(refused.to_string().contains("radio_button"), "{refused}");
    // The settings' own way in (an assistant) is checked the same.
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.gateway.dongle = Some(B.into());
    let refused = rig.hub.save_settings(settings).unwrap_err();
    assert_eq!(refused.code(), "not_a_gateway", "{refused}");

    // B answers now, but the app is flashing it.
    bench.runs(B, Runs::Gateway);
    let flash = Action::Flash("radio_gateway".into());
    let flashing = rig.hub.state().ports.claim("/dev/b", flash).unwrap();
    let refused = rig.hub.choose_dongle(B).unwrap_err();
    assert!(
        refused.to_string().contains("flashing radio_gateway"),
        "{refused}"
    );
    drop(flashing);

    rig.wait_running(A);
    assert_eq!(rig.saved().as_deref(), Some(A));
    assert_eq!((bench.starts(A), bench.starts(B)), (1, 0));
    rig.end();
}

#[test]
fn the_gateway_steps_aside_for_the_flash_of_its_dongle() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);
    // A stack at the end of the RAM, and the program right behind its two vectors.
    let program = [0x2000_5000u32, 0x0800_0009, 0].map(u32::to_le_bytes).concat();
    let image = LoadedImage::own("mine.bin".into(), program).unwrap();
    let mut steps = Vec::new();

    // There is no board behind the port, so the flash fails there; by then the gateway was off it.
    let failed = (rig.hub.flash_device("/dev/a", &image, &mut |step| {
        steps.push((step, rig.hub.state().gateway()));
    }))
    .unwrap_err();
    assert_ne!(failed.code(), "held_by_gateway", "{failed}");
    for (_, gateway) in &steps {
        assert!(matches!(gateway, GatewayState::Flashing { port, .. } if port == "/dev/a"));
    }
    assert!(!rig.hub.is_flashing());
    rig.wait_running(A);
    assert_eq!((bench.starts(A), bench.starts(B)), (2, 0));
    rig.end();
}

#[test]
fn a_choice_while_a_node_is_paired_is_refused() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);

    // By cable, on a port of its own.
    let cable = rig
        .hub
        .state()
        .ports
        .claim("/dev/core", Action::PairByCable)
        .unwrap();
    assert_eq!(rig.hub.choose_dongle(B), Err(Error::Pairing));
    drop(cable);

    // Over the air: a window is open.
    let theirs = rig.hub.clone();
    let window = std::thread::spawn(move || theirs.ask_gateway(Request::PairingOpen { window: Some(60) }));
    rig.wait_state("the window open", |s| {
        s.snapshot().pairing.is_some_and(|p| p.is_open())
    });
    assert_eq!(rig.hub.choose_dongle(B), Err(Error::Pairing));
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.prefix = "other/".into();
    assert_eq!(rig.hub.save_settings(settings), Err(Error::Pairing));
    assert_eq!(rig.saved().as_deref(), Some(A));
    // What leaves the gateway alone is saved.
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.retention_days += 1;
    assert_eq!(rig.hub.save_settings(settings), Ok(()));

    rig.hub.ask_gateway(Request::PairingCancel).unwrap();
    window.join().unwrap().unwrap();
    rig.wait_state("the window closed", |s| {
        s.snapshot().pairing.is_none_or(|p| !p.is_open())
    });
    rig.hub.choose_dongle(B).unwrap();
    rig.wait_running(B);
    rig.end();
}

#[test]
fn two_dongles_with_one_number_are_refused_until_one_goes() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B), ("/dev/b2", B)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);
    assert_eq!(
        rig.hub.choose_dongle(B),
        Err(Error::Device(DeviceError::SameNumber))
    );
    assert_eq!(rig.saved().as_deref(), Some(A));
    rig.end();

    let rig = Rig::new(&bench, Some(B));
    rig.wait("the refusal", |g| {
        matches!(g, GatewayState::Refused { port: None, .. })
    });
    bench.unplug(B);
    rig.wait_running(B);
    rig.end();
}

#[test]
fn a_chosen_dongle_that_fails_stays_chosen() {
    let bench = Bench::new(&[("/dev/a", A), ("/dev/b", B)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);

    // It passed the check, and another program took its port before the start.
    bench.runs(B, Runs::TakenAfterCheck);
    rig.hub.choose_dongle(B).unwrap();
    rig.wait("the busy port", |g| matches!(g, GatewayState::Busy { .. }));
    // No network is shown that nobody serves.
    assert!(rig.hub.state().nodes().is_empty());
    rig.wait_no_gateway();
    assert_eq!(rig.saved().as_deref(), Some(B));
    bench.runs(B, Runs::Gateway);
    rig.wait_running(B);
    assert_eq!(bench.starts(A), 1);
    rig.end();
}

#[test]
fn a_refused_dongle_is_tried_again_once_something_changed() {
    let bench = Bench::new(&[("/dev/a", A)]);
    bench.runs(A, Runs::OtherFirmware);
    let rig = Rig::new(&bench, Some(A));
    let refused = |g: &GatewayState| matches!(g, GatewayState::Refused { .. });
    rig.wait("the refusal", refused);
    assert!(
        rig.hub.describe_device("/dev/a").is_ok(),
        "the page shows what it runs"
    );
    // Not opened again and again: that resets some boards.
    some_rounds();
    assert_eq!(bench.starts(A), 1);

    // Another dongle in the same socket: the port's name stays, its number does not.
    bench.with(A, |d| d.usb_serial = B);
    rig.wait_asking(&[B]);
    bench.with(B, |d| d.usb_serial = A);
    rig.wait("the refusal again", refused);
    assert_eq!(bench.starts(A), 2);

    // Flashed from the app: at once.
    bench.runs(A, Runs::Gateway);
    rig.hub.state().ports.nudge();
    rig.wait_running(A);
    rig.end();
}

#[test]
fn a_crashed_engine_starts_again() {
    let bench = Bench::new(&[("/dev/a", A)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);
    bench.crash(A);
    rig.wait("the crash", |g| matches!(g, GatewayState::Lost { .. }));
    rig.wait_running(A);
    assert_eq!(bench.starts(A), 2);
    rig.end();
}

/// What another program publishes on the app's broker reaches the app.
fn another_program_publishes(rig: &Rig, topic: &str) {
    let broker: std::net::SocketAddr = rig.hub.state().settings().broker.bind.parse().unwrap();
    let options = rumqttc::MqttOptions::new("bridge", broker.ip().to_string(), broker.port());
    let (client, mut connection) = rumqttc::Client::new(options, 4);
    // Kept by the broker: the app may subscribe after it.
    client
        .publish(topic, rumqttc::QoS::AtLeastOnce, true, "21.5")
        .unwrap();
    for event in connection.iter() {
        if let rumqttc::Event::Incoming(rumqttc::Incoming::PubAck(_)) = event.unwrap() {
            break;
        }
    }
    rig.wait_state(topic, |s| s.mqtt_log(None).iter().any(|m| m.topic == topic));
}

#[test]
fn the_broker_runs_without_a_dongle() {
    let bench = Bench::new(&[("/dev/a", A)]);
    bench.unplug(A);
    let rig = Rig::new(&bench, None);
    rig.wait_asking(&[]);
    another_program_publishes(&rig, "elsewhere/before");
    rig.wait_no_gateway();

    // Under another prefix, on the same broker.
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.prefix = "home".into();
    assert_eq!(rig.hub.save_settings(settings), Ok(()));
    another_program_publishes(&rig, "elsewhere/renamed");

    // The gateway comes onto the same broker, and leaves it again.
    bench.plug(A, "/dev/a");
    rig.hub.choose_dongle(A).unwrap();
    rig.wait_running(A);
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.gateway.dongle = None;
    assert_eq!(rig.hub.save_settings(settings), Ok(()));
    rig.wait_asking(&[A]);
    another_program_publishes(&rig, "elsewhere/after");
    rig.wait_no_gateway();
    assert!(rig.hub.state().nodes().is_empty());
    rig.end();
}

#[test]
fn a_broker_without_a_dongle_starts_once_its_port_is_free() {
    let bench = Bench::new(&[]);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let rig = Rig::new(&bench, None);
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.broker.bind = taken.local_addr().unwrap().to_string();
    assert_eq!(rig.hub.save_settings(settings), Ok(()));
    rig.wait_state("the broker's port to be taken", |s| {
        matches!(s.snapshot().broker, BrokerState::Error { .. })
    });
    rig.wait_asking(&[]);
    drop(taken);
    rig.wait_state("the broker", |s| {
        matches!(s.snapshot().broker, BrokerState::Listening { .. })
    });
    another_program_publishes(&rig, "elsewhere/free");
    rig.end();
}

#[test]
fn nothing_chosen_any_more_stops_the_gateway() {
    let bench = Bench::new(&[("/dev/a", A)]);
    let rig = Rig::new(&bench, Some(A));
    rig.wait_running(A);
    let mut settings = (*rig.hub.state().settings()).clone();
    settings.gateway.dongle = None;
    assert_eq!(rig.hub.save_settings(settings), Ok(()));
    rig.wait_asking(&[A]);
    assert!(rig.hub.state().nodes().is_empty());
    rig.end();
}
