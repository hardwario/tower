//! The libraries' notices on stderr. `tower-host` and `tower-mqtt` never print: what they have
//! to say (a reset pulse, the port auto-detect picked, a truncated response) is a `tracing`
//! event, and this layer writes each one as the `[tower] <message>` line the CLI printed before
//! the code moved into them. Only the `tower_*` crates' events at `info` and above are shown, so
//! the tracing of a dependency stays silent.

use std::fmt::{self, Write as _};
use std::io::Write as _;

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

/// Install the layer as the process's subscriber (once, at startup).
pub(crate) fn install() {
    let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry().with(Notices));
}

struct Notices;

impl<S: Subscriber> Layer<S> for Notices {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        if !meta.target().starts_with("tower_") || *meta.level() > tracing::Level::INFO {
            return;
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        // Who read stderr may be gone, which is no reason to end what runs (a gateway).
        let _ = writeln!(std::io::stderr(), "[tower] {}", message.0);
    }
}

/// The event's `message` field (the formatted text of `tracing::info!("...")`).
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        }
    }
}
