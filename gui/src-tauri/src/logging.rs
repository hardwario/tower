//! Logging to stderr and a daily rolling file in the data folder's `logs/` (tower-bridge's
//! `logging.rs`).

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::FormatFields;
use tracing_subscriber::fmt::format::{DefaultFields, Writer};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The filter's environment variable; the default keeps the libraries' chatter out.
const FILTER_ENV: &str = "TOWER_LOG";
/// The MQTT client and the embedded broker write to the `log` crate, which nothing here listens to: what
/// matters about them, tower-mqtt reports itself.
const DEFAULT_FILTER: &str = "info,tao=warn,wry=warn";

/// The file's field formatter: `DefaultFields` under a type of its own. The fmt layers cache a
/// span's formatted fields by formatter type, so with the same type as the stderr layer the file
/// would get stderr's ANSI-coloured copy.
struct PlainFields(DefaultFields);

impl<'writer> FormatFields<'writer> for PlainFields {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'writer>, fields: R) -> std::fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

/// Panics go to the log too: the Windows build has no console, and nobody reads the stderr of
/// an app started from the Finder.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let location = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        tracing::error!(
            "panic in thread {}{location}: {}",
            thread.name().unwrap_or("unnamed"),
            info.payload_as_str().unwrap_or("(no message)")
        );
        previous(info);
    }));
}

/// Start logging; the guard flushes the file when dropped (at the app's exit).
pub fn init(logs: &Path) -> Option<WorkerGuard> {
    log_panics();
    let filter = EnvFilter::try_from_env(FILTER_ENV).unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    let _ = std::fs::create_dir_all(logs);
    let file = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("tower")
        .filename_suffix("log")
        .max_log_files(7)
        .build(logs)
        .ok();
    let stderr = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    match file {
        Some(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            let file_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .fmt_fields(PlainFields(DefaultFields::new()))
                .with_writer(writer);
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(stderr)
                .with(file_layer)
                .try_init();
            Some(guard)
        }
        None => {
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(stderr)
                .try_init();
            None
        }
    }
}
