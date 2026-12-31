//! `tower gateway --service`, the headless frontend: engine events become
//! timestamped stderr lines (systemd/journald-friendly), MQTT is the only real
//! interface. Runs until the process is signalled (Ctrl-C kills us; the LWT then
//! flips `gateway/status` to `offline` on the broker's timeout), or until the engine
//! thread dies, which the caller turns into a non-zero exit.

use std::sync::mpsc::Receiver;

use tower_host::term::sanitize_line;
use tower_mqtt::engine::{Event, RadioSample};
use tower_mqtt::topics;

/// The single choke point for every service line. Device logs, node names, shell ids and
/// errors are attacker-influenced text: escape terminal controls AND newlines, so nothing
/// can drive the operator's terminal or forge an extra journal line.
fn line(msg: &str) {
    eprintln!(
        "[tower] {} {}",
        chrono::Local::now().format("%H:%M:%S"),
        sanitize_line(msg)
    );
}

pub(crate) fn run(events: Receiver<Event>) {
    line("gateway service up (Ctrl-C to stop)");
    // The engine republishes an open pairing window every second (the TUI's countdown): the
    // log states its opening and its outcome once each.
    let mut pairing_open = false;
    let mut registry = String::new();
    while let Ok(ev) = events.recv() {
        match ev {
            Event::Log(l) => line(&l),
            Event::Link { serial_up, mqtt_up } => line(&format!(
                "link: serial {} · mqtt {}",
                if serial_up { "up" } else { "DOWN" },
                if mqtt_up { "up" } else { "DOWN" }
            )),
            // The engine's log line says where the dongle came back.
            Event::SerialPort(_) => {}
            // Sent again with every change of a node: the log tells who the nodes are.
            Event::Registry(nodes) => {
                let names: String = nodes
                    .iter()
                    .map(|n| {
                        if n.name.is_empty() {
                            format!(" · {}", topics::node_hex(n.addr))
                        } else {
                            format!(" · {}", n.name)
                        }
                    })
                    .collect();
                let now = format!("registry: {} node(s){names}", nodes.len());
                if now != registry {
                    line(&now);
                    registry = now;
                }
            }
            Event::Shell { node, rsp } => {
                if let Some(err) = &rsp.error {
                    line(&format!("shell {node:08x} #{}: error: {err}", rsp.id));
                } else if rsp.done {
                    line(&format!(
                        "shell {node:08x} #{}: done (result {})",
                        rsp.id, rsp.result
                    ));
                }
            }
            // The graph feed is TUI food, too chatty for a service log.
            Event::Radio(RadioSample::Ambient { .. }) => {}
            Event::Radio(RadioSample::Rx { src, rssi }) => {
                line(&format!("rx {src:08x} {rssi} dBm"));
            }
            Event::Radio(RadioSample::Tx { dest, delivered }) => {
                line(&format!(
                    "tx {dest:08x} {}",
                    if delivered { "delivered" } else { "pending" }
                ));
            }
            // In-process RPCs only exist in TUI mode.
            Event::Rpc(_) => {}
            // The mirrored MQTT stream is TUI feed food; a service operator can
            // watch the broker directly (`mosquitto_sub -t 'tower/#'`).
            Event::Mqtt(_) => {}
            Event::Pairing(p) => {
                let open = p.state == "open";
                if open && !pairing_open {
                    line(&format!("pairing window open ({}s)", p.remaining.unwrap_or(0)));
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
