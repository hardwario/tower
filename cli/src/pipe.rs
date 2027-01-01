//! Who reads what the program prints may stop early (`tower logs | head`): the program then ends at
//! once and says nothing, as every other Unix tool does.
//!
//! The system tells of it by `SIGPIPE`, sent to who writes into a pipe, or a socket, that nobody reads
//! any more. Neither of the two usual answers does here:
//!
//! - *Ignoring it*, as Rust's runtime does, leaves an `EPIPE` that every `println!` panics over.
//! - *The default action* ends the program for a lost **connection** too: on Linux an MQTT client that
//!   vanished while the embedded broker wrote to it took the whole gateway along, without a word. (The
//!   standard library sends with `MSG_NOSIGNAL`, but the vectored write of tokio's streams has no such
//!   flag; on macOS the sockets are told never to raise it.)
//!
//! So a handler looks which of the two it was: with the reader of standard output gone the default
//! action follows, and otherwise nothing, the write fails with its `EPIPE` and its caller deals with it.
//!
//! Windows has no such signal.

#![cfg(unix)]
#![expect(unsafe_code, reason = "std has no way to handle a signal")]

use libc::{POLLERR, POLLHUP, POLLOUT, SIG_DFL, SIGPIPE, STDOUT_FILENO, c_int, pollfd};

/// From now on a lost reader of the output ends the program, and a lost connection does not.
pub(crate) fn install() {
    let handler: extern "C" fn(c_int) = lost;
    // SAFETY: the handler calls only what is async-signal-safe (see there).
    unsafe {
        libc::signal(SIGPIPE, handler as libc::sighandler_t);
    }
}

extern "C" fn lost(_: c_int) {
    let mut output = pollfd {
        fd: STDOUT_FILENO,
        events: POLLOUT,
        revents: 0,
    };
    // SAFETY: `poll`, `signal` and `raise` are async-signal-safe (POSIX), and `output` is one valid
    // `pollfd`. The raised signal waits for the end of this handler, and its default action ends the
    // process there.
    unsafe {
        if libc::poll(&raw mut output, 1, 0) > 0 && output.revents & (POLLERR | POLLHUP) != 0 {
            libc::signal(SIGPIPE, SIG_DFL);
            libc::raise(SIGPIPE);
        }
    }
}
