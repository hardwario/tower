//! `tower logs` and `tower events`: the board's stream on stdout, for as long as it is wanted. Lost, its
//! link is opened again wherever the same board comes back.

use std::io::Write as _;
use std::time::Duration;

use anyhow::Result;
use tower_host::link::{Link, Reopen};
use tower_host::port::READ_TIMEOUT;
use tower_host::session::Readiness;
use tower_protocol::FrameDecoder;

use super::wait_for_boot;
use crate::args::Device;
use crate::devices::pick_port;
use crate::render::{OutputMode, Renderer, View, read_loop, warn_mismatch};

/// What is streamed, and how.
pub(crate) struct Options {
    pub mode: OutputMode,
    pub view: View,
    /// Text for the board, once.
    pub send: Option<String>,
    pub reset: bool,
    pub settle: Option<Duration>,
    pub reconnect: bool,
}

pub(crate) fn run(device: Device, o: Options) -> Result<()> {
    let port = pick_port(device.device)?;
    // The FIRST open is fatal: a nonexistent --device must exit 1, not retry forever
    // (that used to spin silently). Only a link that was up once is waited for.
    // --reset fires once, on that initial attach, not on every auto-reconnect, or a
    // flaky link would turn into a reboot loop.
    let mut link = Link::open(&port, o.reset, READ_TIMEOUT)?;
    let mut out = Renderer::new(o.mode, o.view);
    eprintln!("[tower] connected {port}");
    // `--send` fires ONCE, on the initial attach (as documented), not on every
    // auto-reconnect. Re-sending on each reconnect would double-poke the device and,
    // worse, skip the readiness wait (which only follows a reset), racing the boot.
    if let Some(text) = &o.send {
        // On a reset attach, wait for the device to come up before poking it, and
        // surface a schema mismatch immediately (the stream continues; render's
        // decode-failure path keeps counting, but the banner names the cause up front).
        if o.reset {
            let mut boot = Vec::new();
            let mut dec = FrameDecoder::new();
            if let Readiness::Mismatch(m) = wait_for_boot(&mut link, &mut dec, o.settle, Some(&mut boot)) {
                warn_mismatch(&m);
            }
            // Everything the wait consumed (the Hello and the early boot lines) is
            // rendered now, in wire order, before the poke; the live stream then picks
            // up at the very next byte, so nothing is lost and no frame is cut in half.
            out.feed(&boot);
        }
        match link.write_all(text.as_bytes()).and_then(|()| link.flush()) {
            Ok(()) => eprintln!("[tower] sent {} byte(s)", text.len()),
            Err(e) => eprintln!("[tower] not sent: {e}"),
        }
    }
    loop {
        let e = read_loop(&mut link, &mut out);
        if !o.reconnect {
            // The link was lost and we were told not to retry: that's a failure (exit 1),
            // not a clean end of stream; scripts must be able to tell the two apart.
            return Err(anyhow::Error::new(e).context(format!("{} lost", link.port())));
        }
        eprintln!("[tower] {} lost: {e}", link.port());
        eprintln!("[tower] reconnecting…");
        reconnect(&mut link);
        eprintln!("[tower] connected {}", link.port());
        out = Renderer::new(o.mode, o.view);
    }
}

/// Try until the board is back. A long unplug prints each distinct cause once rather than the same line
/// with every try.
fn reconnect(link: &mut Link) {
    let mut said = String::new();
    loop {
        std::thread::sleep(link.retry_in());
        match link.reopen() {
            Reopen::Up { .. } => return,
            Reopen::Absent => {}
            Reopen::Failed(e) => {
                let e = e.to_string();
                if e != said {
                    eprintln!("[tower] {e}");
                    said = e;
                }
            }
        }
    }
}
