//! `tower gateway --service`, the headless frontend: engine events become
//! timestamped stderr lines (systemd/journald-friendly), MQTT is the only real
//! interface. It runs until it is told to end, by Ctrl-C or by the system, and ends the bridge in order
//! then (`gateway/status` says `offline`, an open pairing window is closed), or until the engine thread
//! dies, which is an error.

use std::io::Write as _;
use std::sync::mpsc::{self, Receiver};

use anyhow::{Context, Result};
use tower_host::term::sanitize_line;
use tower_mqtt::bridge::Bridge;
use tower_mqtt::engine::{Event, RadioSample};
use tower_mqtt::topics;

use crate::exit;
use crate::ui::count;

/// The single choke point for every service line. Device logs, node names, shell ids and
/// errors are attacker-influenced text: escape terminal controls AND newlines, so nothing
/// can drive the operator's terminal or forge an extra journal line. Who read the log may be gone:
/// the network goes on without it.
fn line(msg: &str) {
    let _ = writeln!(
        std::io::stderr(),
        "[tower] {} {}",
        chrono::Local::now().format("%H:%M:%S"),
        sanitize_line(msg)
    );
}

/// Run the service until it ends; its exit code.
pub(crate) fn run(bridge: Bridge) -> Result<u8> {
    let (ended, end) = mpsc::channel();
    let asked = ended.clone();
    let mut asked_before = false;
    ctrlc::set_handler(move || {
        if std::mem::replace(&mut asked_before, true) {
            std::process::exit(exit::ERROR.into()); // whoever asks twice does not want to wait
        }
        let _ = asked.send(true);
    })
    .context("listening for Ctrl-C")?;

    let events = bridge.events;
    let printing = std::thread::spawn(move || {
        print(&events);
        // The stream ends when the engine thread is gone, as that holds its sender.
        let _ = ended.send(false);
    });
    if !end.recv().unwrap_or(false) {
        // A crash: with this code `Restart=on-failure` brings the bridge back.
        line("the gateway's engine stopped unexpectedly");
        return Ok(exit::ERROR);
    }
    drop(bridge.running);
    let _ = printing.join(); // the last lines
    line("gateway service stopped");
    Ok(exit::OK)
}

fn print(events: &Receiver<Event>) {
    line("gateway service up (Ctrl-C to stop)");
    // The engine republishes an open pairing window every second (the TUI's countdown): the
    // log states its opening and its outcome once each.
    let mut pairing_open = false;
    let mut registry = String::new();
    while let Ok(ev) = events.recv() {
        match ev {
            Event::Log(l) => line(&l),
            Event::Set(news) => line(&news.to_string()),
            Event::Link { serial_up, mqtt_up } => line(&format!(
                "link: serial {} · mqtt {}",
                if serial_up { "up" } else { "DOWN" },
                if mqtt_up { "up" } else { "DOWN" }
            )),
            // The engine's log line says where the dongle came back.
            Event::SerialPort(_) => {}
            // Sent again with every change of a node: the log tells who the nodes are.
            Event::Registry(nodes) => {
                let names: Vec<String> = nodes
                    .iter()
                    .map(|n| match &n.name {
                        name if name.is_empty() => topics::node_hex(n.addr),
                        name => name.clone(),
                    })
                    .collect();
                let now = match &names[..] {
                    [] => "registry: no nodes".to_string(),
                    names => format!("registry: {}: {}", count(names.len(), "node"), names.join(", ")),
                };
                if now != registry {
                    line(&now);
                    registry = now;
                }
            }
            Event::Shell { node, rsp } => {
                let node = topics::node_hex(node);
                if let Some(error) = &rsp.error {
                    line(&format!("{node}: shell {}: {error}", rsp.id));
                } else if rsp.done {
                    line(&format!("{node}: shell {}: done", rsp.id));
                }
            }
            // The graph feed is TUI food, too chatty for a service log.
            Event::Radio(RadioSample::Ambient { .. }) => {}
            Event::Radio(RadioSample::Rx { node, rssi }) => {
                line(&format!("{}: heard at {rssi} dBm", topics::node_hex(node)));
            }
            Event::Radio(RadioSample::Tx { node, delivered }) => {
                line(&format!(
                    "{}: a transmission {}",
                    topics::node_hex(node),
                    if delivered { "delivered" } else { "not delivered" }
                ));
            }
            // In-process RPCs only exist in TUI mode.
            Event::Rpc(_) => {}
            // The mirrored MQTT stream is TUI feed food; a service operator can
            // watch the broker directly (`mosquitto_sub -t 'tower/#'`).
            Event::Mqtt(_) => {}
            Event::Pairing(p) => {
                let open = p.is_open();
                if open && !pairing_open {
                    line(&format!("pairing window open ({} s)", p.remaining.unwrap_or(0)));
                }
                match p.joined {
                    Some(j) => line(&format!("paired {j}")),
                    None if !open && pairing_open => line("pairing window closed"),
                    None => {}
                }
                pairing_open = open;
            }
        }
    }
}
