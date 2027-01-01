//! The embedded broker's public port, TLS or plain. It hands every connection to rmqtt, which listens
//! on a loopback port behind it (`super::server`), and it is there for what rmqtt does not do:
//!
//! - **TLS with a PKCS#12 identity**, by the platform's own TLS (native-tls), as everywhere in this
//!   crate. rmqtt's would be rustls with PEM files, and it takes no connection that somebody else
//!   decrypted.
//! - **A limit on open connections.** rmqtt counts sessions, and a connection is one only once its
//!   CONNECT was accepted.
//! - **A deadline for the CONNECT.** rmqtt 0.24 waits forever for the first bytes of a connection.
//!
//! The accept loop never waits on a peer. Each connection gets its own task, which does the handshake
//! (with the identity loaded once at startup) and then copies bytes both ways. Every connection takes a
//! slot: at most [`Limits::handshakes`] handshakes in flight and [`Limits::connections`] connections open.
//! A connection past either limit is closed at once, never queued behind the ones that hold the slots, and
//! one that the broker has not answered after [`Limits::opening`] is closed too.
//!
//! rmqtt sees every client as `127.0.0.1`, which changes no decision: it has no rule per address here,
//! and the access policy (`broker::access`) looks at the bind address, never at a peer's.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout_at};
use tokio_native_tls::TlsAcceptor;

/// From TCP accept to the broker's answer to the client's CONNECT, with the TLS handshake in between. An
/// honest client needs four or five round trips and one signature for it, about a second on a
/// lossy Wi-Fi link that retransmits; 10 s keeps a wide margin over that, while a peer that never
/// finishes holds its slots for no longer.
pub const OPENING: Duration = Duration::from_secs(10);

/// TLS handshakes in flight at once. An honest one holds its slot for milliseconds, so only a
/// flood fills them: to keep new clients out, a peer has to hold this many sockets open and renew
/// them every [`OPENING`], where one idle socket used to be enough. Below
/// [`MAX_CONNECTIONS`], so stalled handshakes alone never use up the connection slots.
pub const MAX_HANDSHAKES: usize = 32;

/// Connections open at once, handshaking or proxied. Each proxied one costs three descriptors in
/// this process (the client's socket and both ends of the hop to rmqtt): 64 stays within the
/// 256 a macOS shell grants by default, so a flood runs into this limit instead of descriptor
/// exhaustion (which would fail the serial port and the bridge too), and it is far more than the
/// clients a 16-node network needs.
pub const MAX_CONNECTIONS: usize = 64;

/// How long a closing connection waits to send its TLS `close_notify` to a peer that may not be
/// reading.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The pause after an accept error that is not about one connection (out of descriptors): the
/// pending connections wait in the backlog instead of spinning the loop.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// The front end's limits: [`Limits::DEFAULT`] in the product; the tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// See [`OPENING`].
    pub opening: Duration,
    /// See [`MAX_HANDSHAKES`].
    pub handshakes: usize,
    /// See [`MAX_CONNECTIONS`].
    pub connections: usize,
}

impl Limits {
    pub const DEFAULT: Self = Self {
        opening: OPENING,
        handshakes: MAX_HANDSHAKES,
        connections: MAX_CONNECTIONS,
    };
}

/// Serve `listener` forever, TLS with an `acceptor` and plain MQTT without, and hand every connection to
/// the plain MQTT listener at `upstream`. Never waits on anything but the next connection.
pub async fn serve(
    listener: TcpListener,
    acceptor: Option<native_tls::TlsAcceptor>,
    upstream: SocketAddr,
    limits: Limits,
) {
    let acceptor = acceptor.map(TlsAcceptor::from);
    let handshakes = Arc::new(Semaphore::new(limits.handshakes));
    let connections = Arc::new(Semaphore::new(limits.connections));
    loop {
        let (tcp, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            // One connection's failure (reset before it was accepted, say): just take the next.
            Err(e) if is_connection_error(&e) => continue,
            Err(_) => {
                tokio::time::sleep(ACCEPT_BACKOFF).await;
                continue;
            }
        };
        // Past a limit: dropped right here, which closes it.
        let Ok(open) = Arc::clone(&connections).try_acquire_owned() else {
            continue;
        };
        // MQTT is small packets both ways: don't let Nagle hold them back at the extra hop.
        let _ = tcp.set_nodelay(true);
        let answer_by = Instant::now() + limits.opening;
        let Some(acceptor) = acceptor.clone() else {
            tokio::spawn(plain(tcp, upstream, answer_by, open));
            continue;
        };
        let Ok(handshake) = Arc::clone(&handshakes).try_acquire_owned() else {
            continue;
        };
        tokio::spawn(tls(tcp, acceptor, upstream, answer_by, open, handshake));
    }
}

/// An accept error that concerns one connection only (the listener is fine).
fn is_connection_error(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset, Interrupted};
    matches!(
        e.kind(),
        ConnectionAborted | ConnectionRefused | ConnectionReset | Interrupted
    )
}

/// One client without TLS. `_open` is its connection slot, held to the end.
async fn plain(tcp: TcpStream, upstream: SocketAddr, answer_by: Instant, _open: OwnedSemaphorePermit) {
    if let Some(broker) = hop(upstream).await {
        proxy(tcp, broker, answer_by).await;
    }
}

/// One TLS client: the handshake and the hop to the broker, then the copy. `_open` is its connection slot, held to the end; `handshake` its handshake slot, given back once the
/// handshake is over.
async fn tls(
    tcp: TcpStream,
    acceptor: TlsAcceptor,
    upstream: SocketAddr,
    answer_by: Instant,
    _open: OwnedSemaphorePermit,
    handshake: OwnedSemaphorePermit,
) {
    let setup = async { Some((acceptor.accept(tcp).await.ok()?, hop(upstream).await?)) };
    // A stalled, failed or plain-text handshake ends here, and its socket closes.
    let Ok(Some((client, broker))) = timeout_at(answer_by, setup).await else {
        return;
    };
    drop(handshake);
    proxy(client, broker, answer_by).await;
}

/// The connection to the broker behind.
async fn hop(upstream: SocketAddr) -> Option<TcpStream> {
    let broker = TcpStream::connect(upstream).await.ok()?;
    let _ = broker.set_nodelay(true);
    Some(broker)
}

/// Copy both ways until either side is done; then the connection is over for both. An MQTT
/// session has no use for a half-open link, and a client that never closes its end must not keep
/// its slot after the broker ended the session (a wrong login, a missed keep-alive).
///
/// The broker says nothing before it has the client's whole CONNECT. So its first byte, which has to
/// come until `answer_by`, is the end of the opening.
async fn proxy(client: impl AsyncRead + AsyncWrite, broker: TcpStream, answer_by: Instant) {
    let (mut from_client, mut to_client) = tokio::io::split(client);
    let (mut from_broker, mut to_broker) = broker.into_split();
    tokio::select! {
        _ = tokio::io::copy(&mut from_client, &mut to_broker) => {}
        () = async {
            if let Ok(Ok(1..)) = timeout_at(answer_by, from_broker.peek(&mut [0])).await {
                let _ = tokio::io::copy(&mut from_broker, &mut to_client).await;
            }
        } => {}
    }
    // Close the TLS layer too, without waiting on a peer that doesn't read.
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, to_client.shutdown()).await;
}

/// A peer's view of its connection to the front end, for the tests here and in `broker`.
#[cfg(test)]
pub mod test_peer {
    use std::io::Read;
    use std::net::TcpStream;
    use std::time::Duration;

    /// Read `s` until the front end closes it: the bytes it sent before closing (a TLS alert,
    /// say), or `None` if it stays open through `wait` of silence.
    pub fn closed_within(s: &mut TcpStream, wait: Duration) -> Option<Vec<u8>> {
        use std::io::ErrorKind::{ConnectionAborted, ConnectionReset};

        s.set_read_timeout(Some(wait)).unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            match s.read(&mut buf) {
                Ok(0) => return Some(got),
                Ok(n) => got.extend_from_slice(&buf[..n]),
                // Closed with our bytes unread: a reset instead of a FIN.
                Err(e) if matches!(e.kind(), ConnectionReset | ConnectionAborted) => return Some(got),
                // `WouldBlock` (Unix) or `TimedOut` (Windows): still open.
                Err(_) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::test_peer::closed_within;
    use super::*;
    use crate::tls::{BrokerIdentity, test_pki};

    /// A front end on a free loopback port, with the test PKI's server identity or plain, in front of a
    /// broker that never answers. It serves until the process ends.
    fn front(tls: bool, limits: Limits) -> SocketAddr {
        let acceptor = tls.then(|| {
            let pki = test_pki::make();
            let id = BrokerIdentity::load(&test_pki::identity(&pki.server_p12)).unwrap();
            id.acceptor
        });
        let bind = || std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (listener, silent) = (bind(), bind());
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.unwrap().block_on(async move {
                let listener = TcpListener::from_std(listener).unwrap();
                serve(listener, acceptor, silent.local_addr().unwrap(), limits).await;
            });
        });
        addr
    }

    /// A peer that connects and never gets to an answer of the broker (it sends nothing, or the start of
    /// a TLS record or of a CONNECT and nothing after it) is closed at the deadline, and not before.
    #[test]
    fn a_stalled_opening_is_closed_at_the_deadline() {
        let opening = Duration::from_millis(300);
        for (tls, first) in [
            (true, &[][..]),
            (true, &[0x16, 0x03, 0x01]),
            (false, &[]),
            (false, &[0x10, 0x0d, 0x00]),
        ] {
            let addr = front(
                tls,
                Limits {
                    opening,
                    ..Limits::DEFAULT
                },
            );
            let start = std::time::Instant::now();
            let mut staller = std::net::TcpStream::connect(addr).unwrap();
            staller.write_all(first).unwrap();
            assert!(
                closed_within(&mut staller, Duration::from_secs(10)).is_some(),
                "TLS {tls}, {first:02x?}: closed at the deadline"
            );
            let after = start.elapsed();
            assert!(
                after >= opening,
                "TLS {tls}, {first:02x?}: closed after {after:?}, before the deadline"
            );
        }
    }

    /// A connection past a limit (handshakes in flight, connections open) is closed at once, not
    /// queued behind the ones that hold the slots; those stay open (their deadline is far away).
    #[test]
    fn a_connection_past_a_limit_is_closed_at_once() {
        for (tls, handshakes, connections) in [(true, 2, 8), (true, 8, 2), (false, 8, 2)] {
            let limits = Limits {
                opening: Duration::from_secs(3600),
                handshakes,
                connections,
            };
            let addr = front(tls, limits);
            // Accepted in order: these two take the slots before the third is looked at.
            let mut held: Vec<_> = (0..2)
                .map(|_| std::net::TcpStream::connect(addr).unwrap())
                .collect();
            let mut extra = std::net::TcpStream::connect(addr).unwrap();
            assert!(
                closed_within(&mut extra, Duration::from_secs(10)).is_some(),
                "TLS {tls}, {limits:?}: the third connection is closed"
            );
            for s in &mut held {
                assert!(
                    closed_within(s, Duration::from_millis(100)).is_none(),
                    "TLS {tls}, {limits:?}: the slot holders stay open"
                );
            }
        }
    }
}
