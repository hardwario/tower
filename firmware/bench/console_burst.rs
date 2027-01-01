//! console_burst: the console queue's limits. Each round sends one line at every level and a raw
//! `println!`, a line far over the 192 bytes a message holds, and a burst of 60 lines that
//! overflows the 1.5 KB transmit queue.
//!
//! `tower logs` must show the long line cut (not empty), and after the last burst line that
//! arrived, in its place, how many were dropped.
//!
//!   just run example console_burst

#![no_std]
#![no_main]

use embassy_time::Timer;
use log::{debug, error, info, trace, warn};
use tower::{app, board::Board, println};

async fn run(_b: Board) {
    let mut n: u32 = 0;
    loop {
        // One of each level + a raw println!, paced so the writer drains them (none
        // dropped); exercises every render path.
        error!("error sample #{}", n);
        warn!("warn sample #{}", n);
        info!("info sample #{}", n);
        debug!("debug sample #{}", n);
        trace!("trace sample #{}", n);
        println!("raw println! line #{}", n);
        // A line far over the 192-byte buffer: must arrive *truncated*, not empty
        // (the clip path; a plain heapless write would reject it wholesale).
        const A: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
        info!("longline #{n}: {A}{A}{A}{A}{A}{A}");
        Timer::after_millis(400).await; // let the queue drain before the burst

        // Then a burst far larger than the TX queue (1.5 KB, some 30 of these lines) with no
        // awaits between, so the queue overflows and the host shows a `Dropped` marker each
        // round, right after the last line that made it.
        for i in 0..60 {
            info!("burst {} (round {})", i, n);
        }

        n = n.wrapping_add(1);
        Timer::after_secs(2).await;
    }
}

app!(run);
