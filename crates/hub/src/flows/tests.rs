//! The keeper with a fake program whose ends the test decides, and the unpacking of a small archive. Node-RED
//! itself is tried by `tests/flows.rs` (`just gui flows-test`).

use std::sync::Mutex;

use super::*;

/// Short enough for a test, long enough for a busy computer.
const QUICK: Times = Times {
    again: Duration::from_millis(5),
    short_life: Duration::from_millis(1500),
    ready_within: Duration::from_millis(1500),
    silent_for: Duration::from_millis(1500),
};

/// What the fake program was started with, and what becomes of each start.
#[derive(Default)]
struct Script {
    unpacked: bool,
    refuse: bool,
    /// (run, url, safe) of each start.
    starts: Vec<(u64, String, bool)>,
    /// The lines each run was handed.
    told: Vec<String>,
    /// Ends the newest run.
    end: Option<String>,
    /// Runs that were dropped.
    dropped: u32,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Script>>);

impl Fake {
    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.0.lock().unwrap()
    }
}

impl Program for Fake {
    fn is_prepared(&self) -> bool {
        self.script().unpacked
    }

    fn prepare(&mut self) -> Result<(), Failure> {
        self.script().unpacked = true;
        Ok(())
    }

    fn start(&mut self, run: u64, wanted: &Wanted, safe: bool) -> Result<Box<dyn Running>, Failure> {
        let mut script = self.script();
        script.starts.push((run, wanted.mqtt.url.clone(), safe));
        if script.refuse {
            return Err(Failure::new(FlowsWhy::Start, "no such program"));
        }
        Ok(Box::new(Run(self.clone())))
    }
}

/// One run of the fake.
struct Run(Fake);

impl Running for Run {
    fn tell(&mut self, line: &str) -> std::io::Result<()> {
        self.0.script().told.push(line.into());
        Ok(())
    }

    fn ended(&mut self) -> Option<String> {
        self.0.script().end.take()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.0.script().dropped += 1;
    }
}

/// A keeper on its own thread, and what it tells the hub.
struct Rig {
    fake: Fake,
    orders: Sender<Order>,
    hub: Receiver<HubMsg>,
    stop: Arc<AtomicBool>,
    log: Vec<String>,
    /// The starts the test has seen.
    runs: usize,
}

impl Rig {
    fn new(script: Script) -> Self {
        let fake = Fake(Arc::new(Mutex::new(script)));
        let (orders, rx) = mpsc::channel();
        let (tx, hub) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let keeper = Keeper::new(Box::new(fake.clone()), tx, stop.clone(), QUICK);
        std::thread::spawn(move || keeper.run(rx));
        Self {
            fake,
            orders,
            hub,
            stop,
            log: Vec::new(),
            runs: 0,
        }
    }

    fn want(&self, url: &str) {
        let wanted = Wanted {
            mqtt: Mqtt {
                url: url.into(),
                ..Mqtt::default()
            },
            language: Language::En,
        };
        self.orders.send(Order::Want(Some(wanted))).unwrap();
    }

    /// The newest run says something.
    fn say(&self, said: &str) {
        let said = Heard::Said(serde_json::from_str(said).unwrap());
        self.orders.send(Order::Heard(self.runs as u64, said)).unwrap();
    }

    /// Wait for the next start.
    fn started(&mut self) {
        self.runs += 1;
        let waiting = Instant::now();
        while self.fake.script().starts.len() < self.runs {
            assert!(waiting.elapsed() < Duration::from_secs(10), "not started");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn end(&self, how: &str) {
        self.fake.script().end = Some(how.into());
    }

    /// The next state the hub hears; the log lines on the way are kept.
    fn state(&mut self) -> FlowsState {
        loop {
            match self.hub.recv_timeout(Duration::from_secs(10)).expect("a state") {
                HubMsg::Flows(state) => return state,
                HubMsg::FlowsLog(new) => self.log.extend(new.into_iter().map(|e| e.text)),
                _ => panic!("another message"),
            }
        }
    }

    fn ready(&mut self) {
        assert_eq!(self.state(), FlowsState::Starting);
        self.started();
        self.say(r#"{"ready":{"port":1881}}"#);
    }

    fn open(&self) -> Result<String, Error> {
        let (reply, answer) = mpsc::channel();
        self.orders.send(Order::Open(reply)).unwrap();
        answer.recv_timeout(Duration::from_secs(10)).expect("an answer")
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn running(safe: bool) -> FlowsState {
    FlowsState::Running { port: 1881, safe }
}

#[test]
fn it_runs_while_it_is_wanted_and_follows_the_broker() {
    let mut rig = Rig::new(Script::default());
    assert_eq!(rig.open(), Err(Error::FlowsNotRunning));
    rig.want("mqtt://127.0.0.1:1883");
    assert_eq!(rig.state(), FlowsState::Unpacking);
    rig.ready();
    assert_eq!(rig.state(), running(false));

    // The browser gets a code for one use, which the program hears first.
    let address = rig.open().unwrap();
    let code = address.strip_prefix("http://127.0.0.1:1881/open/").unwrap();
    assert!(rig.fake.script().told[0].contains(code));
    assert_ne!(rig.open().unwrap(), address);

    // The same broker again changes nothing; another one starts it again, unpacked as it is.
    rig.want("mqtt://127.0.0.1:1883");
    rig.want("mqtt://192.168.1.5:1883");
    rig.ready();
    assert_eq!(rig.state(), running(false));
    let starts = rig.fake.script().starts.clone();
    let urls: Vec<&str> = starts.iter().map(|(_, url, _)| url.as_str()).collect();
    assert_eq!(urls, ["mqtt://127.0.0.1:1883", "mqtt://192.168.1.5:1883"]);

    rig.orders.send(Order::Want(None)).unwrap();
    assert_eq!(rig.state(), FlowsState::Off);
    assert_eq!(rig.fake.script().dropped, 2, "both ended");
}

#[test]
fn flows_that_end_it_twice_are_shown_without_running() {
    let mut rig = Rig::new(Script {
        unpacked: true,
        ..Script::default()
    });
    rig.want("mqtt://127.0.0.1:1883");
    rig.ready();
    assert_eq!(rig.state(), running(false));
    for line in [
        "throw new Error('no')",
        "TypeError: cannot read x",
        "  at b",
        "Error: later",
    ] {
        rig.orders
            .send(Order::Heard(1, Heard::Error(line.into())))
            .unwrap();
    }
    rig.end("exit status: 1");
    rig.ready();
    assert_eq!(rig.state(), running(false));
    rig.end("exit status: 1");
    rig.ready();
    assert_eq!(rig.state(), running(true));
    // The user repaired them and deployed.
    rig.say(r#"{"flows":"started"}"#);
    assert_eq!(rig.state(), running(false));
    // Not repaired: it stays down, until the user wants it again.
    rig.end("exit status: 1");
    let failed = FlowsState::Failed {
        why: FlowsWhy::Ended,
        error: "exit status: 1".into(),
    };
    assert_eq!(rig.state(), failed);
    rig.orders.send(Order::Restart).unwrap();
    rig.ready();
    assert_eq!(rig.state(), running(false));
    let safe: Vec<bool> = rig.fake.script().starts.iter().map(|(.., safe)| *safe).collect();
    assert_eq!(safe, [false, false, true, false]);
    assert!(
        (rig.log.iter()).any(|l| l == "Node-RED ended: TypeError: cannot read x"),
        "the error it wrote, not its exit status: {:?}",
        rig.log
    );
}

#[test]
fn one_that_hangs_is_started_again() {
    let mut rig = Rig::new(Script {
        unpacked: true,
        ..Script::default()
    });
    rig.want("mqtt://127.0.0.1:1883");
    // Never ready.
    assert_eq!(rig.state(), FlowsState::Starting);
    // Ready, alive for a while, then silent.
    rig.started();
    rig.started();
    rig.say(r#"{"ready":{"port":1881}}"#);
    assert_eq!(rig.state(), running(false));
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(250));
        rig.say(r#"{"alive":true}"#);
    }
    assert_eq!(rig.fake.script().starts.len(), 2, "it is alive");
    assert_eq!(rig.state(), FlowsState::Starting);
}

#[test]
fn one_that_cannot_start_waits_for_the_user() {
    let mut rig = Rig::new(Script {
        unpacked: true,
        refuse: true,
        ..Script::default()
    });
    rig.want("mqtt://127.0.0.1:1883");
    assert_eq!(rig.state(), FlowsState::Starting);
    let failed = FlowsState::Failed {
        why: FlowsWhy::Start,
        error: "no such program".into(),
    };
    assert_eq!(rig.state(), failed);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.fake.script().starts.len(), 1);
}

#[test]
fn the_log_is_numbered_and_bounded() {
    let mut log = FlowsLog::default();
    let new = |n: usize| {
        (0..n)
            .map(|i| entry(FlowsLevel::Info, &format!("line {i}")))
            .collect()
    };
    assert_eq!(log.push(new(2)).iter().map(|l| l.seq).collect::<Vec<_>>(), [1, 2]);
    log.push(new(LOG_LINES));
    assert_eq!(log.since(None).len(), LOG_LINES);
    assert_eq!(log.since(Some(LOG_LINES as u64 + 1)).len(), 1);
}

#[test]
fn a_log_line_is_clean_and_not_endless() {
    assert_eq!(
        entry(FlowsLevel::Error, "\nError: a\n  at b\n").text,
        "Error: a\n  at b"
    );
    assert!(!entry(FlowsLevel::Info, "\x1b[31mred").text.contains('\x1b'));
    let long = entry(FlowsLevel::Info, &"č".repeat(LINE_LENGTH)).text;
    assert!(long.len() <= LINE_LENGTH + 4 && long.ends_with("č ..."));
}

/// An archive of `files` as the build makes it.
fn pack(path: &Path, files: &[(&str, &str)]) {
    let gz = flate2::write::GzEncoder::new(std::fs::File::create(path).unwrap(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (name, text) in files {
        let mut header = tar::Header::new_ustar();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, name, text.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
}

#[test]
fn a_version_is_unpacked_whole_in_place_of_the_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let (files, runtime) = (dir.path().join("files"), dir.path().join("runtime"));
    std::fs::create_dir_all(&files).unwrap();
    assert_eq!(archive(&files), None);
    pack(
        &files.join("node-red-5.0.12-abc.tar.gz"),
        &[("src/main.ts", "one")],
    );
    let (path, version) = archive(&files).unwrap();
    assert_eq!(version, "5.0.12-abc");

    // The version before, and a start that was cut off.
    std::fs::create_dir_all(runtime.join("5.0.11-old/src")).unwrap();
    std::fs::create_dir_all(runtime.join("5.0.12-abc.part/src")).unwrap();
    std::fs::write(runtime.join("5.0.12-abc.part/src/half"), "").unwrap();

    let stopped = AtomicBool::new(true);
    assert!(unpack(&path, &runtime, &version, &stopped).is_err());
    assert!(!runtime.join(&version).exists(), "not half of it");

    unpack(&path, &runtime, &version, &AtomicBool::new(false)).unwrap();
    let names = |dir: &Path| {
        let entries = std::fs::read_dir(dir).unwrap();
        entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&runtime), ["5.0.12-abc"]);
    assert_eq!(names(&runtime.join("5.0.12-abc/src")), ["main.ts"]);
}
