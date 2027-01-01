//! `tower monitor`: the frames of the link, or its bytes, for debugging the transport.

use std::io::Write as _;

use anyhow::Result;
use tower_host::port::{READ_TIMEOUT, open_console};
use tower_host::session::read_some;
use tower_protocol::{FrameDecoder, decode_frame};

use crate::args::Device;
use crate::devices::pick_port;
use crate::render::hexline;

pub(crate) fn run(device: Device, hex: bool, reset: bool) -> Result<()> {
    let port = pick_port(device.device)?;
    // Not waited for after a reset: the boot is what there is to see.
    let mut sp = open_console(&port, reset, READ_TIMEOUT)?;
    eprintln!(
        "[tower] monitoring {port} ({})",
        if hex { "raw hex" } else { "frames" }
    );
    let mut dec = FrameDecoder::new();
    let mut buf = [0u8; 512];
    loop {
        let n = read_some(&mut *sp, &mut buf)?;
        if n == 0 {
            continue;
        }
        if hex {
            for &b in &buf[..n] {
                print!("{b:02x} ");
            }
            let _ = std::io::stdout().flush();
            continue;
        }
        for &b in &buf[..n] {
            if let Some(inner) = dec.push(b) {
                match decode_frame(inner) {
                    Ok((mt, seq, payload)) => println!(
                        "frame seq={seq:<5} type={mt:?} payload={}B  {}",
                        payload.len(),
                        hexline(payload)
                    ),
                    Err(e) => println!("bad frame ({e:?}): {}", hexline(inner)),
                }
            }
        }
    }
}
