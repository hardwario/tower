//! The service's MQTT link: one rumqttc client subscribed to the whole tree (`{prefix}#`; on the
//! embedded broker everything, `#`, for the MQTT explorer), on a thread of its own that hands
//! every message to the hub thread. It reads what any client of the
//! MQTT API reads (docs/cli/mqtt-api.md); the hub publishes its RPC requests through the same
//! client.
//!
//! A link is replaced, never reconfigured: each one carries a generation, and the hub ignores
//! what an old one still sends. Dropping the [`Link`] stops it: that sets its flag and asks
//! rumqttc to disconnect; the thread ends at its next event (within the connect timeout when the
//! broker is unreachable). The link's thread holds a sender to the hub thread and its own stop
//! flag, never the service's state.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use rumqttc::{Client, ConnectionError, Event, Incoming, QoS};
use tower_mqtt::mqtt::{self, Credentials};
use tower_mqtt::tls::{self, Target};

use crate::msg::{HubMsg, LinkEvent};

/// A running link, held by the hub thread.
pub(crate) struct Link {
    /// Where it connects, as an operator would type it.
    pub target: String,
    pub client: Client,
    stop: Arc<AtomicBool>,
}

/// A link lives as long as the hub thread holds it: dropped (replaced, or the thread ended), it
/// stops.
impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.client.try_disconnect();
    }
}

/// Start a link to `target`, subscribing to `filter` on every connect.
pub(crate) fn start(
    generation: u64,
    target: &Target,
    creds: Option<&Credentials>,
    filter: String,
    hub: Sender<HubMsg>,
) -> std::io::Result<Link> {
    let mut id = [0u8; 4];
    // A fixed id would make two services on one broker kick each other off; the random part
    // only has to differ between them.
    let _ = getrandom::fill(&mut id);
    let client_id = format!(
        "tower-hub-{}",
        id.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let options = mqtt::options(client_id, target, creds);
    let (client, mut connection) = Client::new(options, 64);
    let stop = Arc::new(AtomicBool::new(false));
    let url = target.url();
    {
        let client = client.clone();
        let stop = stop.clone();
        let host = target.host.clone();
        std::thread::Builder::new()
            .name("hub-link".into())
            .spawn(move || {
                let send = |event| hub.send(HubMsg::Link { generation, event }).is_ok();
                let mut last_error: Option<String> = None;
                for event in connection.iter() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let ok = match event {
                        Ok(Event::Incoming(Incoming::ConnAck(_))) => {
                            last_error = None;
                            // rumqttc starts a clean session: subscribe on every connect.
                            let _ = client.try_subscribe(filter.as_str(), QoS::AtLeastOnce);
                            send(LinkEvent::Up)
                        }
                        Ok(Event::Incoming(Incoming::Publish(p))) => send(LinkEvent::Message {
                            topic: p.topic.clone(),
                            payload: p.payload.to_vec(),
                            retained: p.retain,
                            qos: p.qos as u8,
                        }),
                        Ok(_) => true,
                        Err(e) => {
                            let error = match &e {
                                ConnectionError::Tls(_) => format!("{e}{}", tls::handshake_hint(&host)),
                                _ => e.to_string(),
                            };
                            let ok = if last_error.as_deref() != Some(error.as_str()) {
                                last_error = Some(error.clone());
                                send(LinkEvent::Down(error))
                            } else {
                                true
                            };
                            // rumqttc retries at the next iteration: not in a tight loop.
                            std::thread::sleep(Duration::from_secs(1));
                            ok
                        }
                    };
                    if !ok {
                        return;
                    }
                }
            })?;
    }
    Ok(Link {
        target: url,
        client,
        stop,
    })
}
