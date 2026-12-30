//! Host-side management-channel session helpers: issue one `MgmtRequest`
//! over a [`Transport`] and reassemble its chunked `MgmtResponse`. Same
//! transport-generic design as `session.rs` (testable over `MockPort`); shared by the
//! `tower gateway` startup verification, the gateway engine's synchronous paths, and
//! the cable-pairing client (`nodes add --port`, which drives a *node's* port).
//!
//! Also home of the **owned** mirrors of the borrowed `tower_protocol::mgmt` reply
//! records (the wire types borrow the frame buffer; everything above the transport
//! wants owned data).

use std::time::{Duration, Instant};

use tower_protocol::mgmt::{DeviceInfo, DeviceRole, MgmtOp, NodeEntry, QueueEntry};
use tower_protocol::msg::{MgmtRequest, MgmtResponse};
use tower_protocol::{FrameDecoder, MAX_WIRE, MsgType, encode_frame};

use crate::session::{LockstepGate, Mismatch, Transport, read_some};

/// Owned `DeviceInfo`: what `Describe` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfoOwned {
    pub role: DeviceRole,
    pub addr: u32,
    pub band: u8,
    pub channel: u8,
    pub node_capacity: u8,
    pub node_count: u8,
    pub provisioned: bool,
    pub gw_addr: u32,
    pub firmware_name: String,
    /// The firmware version string, the same one `Hello` carries.
    pub firmware_version: String,
}

impl From<DeviceInfo<'_>> for DeviceInfoOwned {
    fn from(d: DeviceInfo<'_>) -> Self {
        Self {
            role: d.role,
            addr: d.addr,
            band: d.band,
            channel: d.channel,
            node_capacity: d.node_capacity,
            node_count: d.node_count,
            provisioned: d.provisioned,
            gw_addr: d.gw_addr,
            firmware_name: d.firmware_name.to_string(),
            firmware_version: d.firmware_version.to_string(),
        }
    }
}

/// Owned `NodeEntry`: one registry row from `NodeList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeEntryOwned {
    pub addr: u32,
    pub name: String,
    pub flags: u8,
    /// The kind the registry stored (`props::Kind::id`; `props::KIND_UNKNOWN` = none).
    pub kind: u8,
    pub last_seen: u32,
    pub rssi: i8,
    pub uplinks: u32,
    pub queued: u8,
    /// The node's key is being replaced (`NodeEntry::renewing`).
    pub renewing: bool,
}

impl From<NodeEntry<'_>> for NodeEntryOwned {
    fn from(e: NodeEntry<'_>) -> Self {
        Self {
            addr: e.addr,
            name: e.name.to_string(),
            flags: e.flags,
            kind: e.kind,
            last_seen: e.last_seen,
            rssi: e.rssi,
            uplinks: e.uplinks,
            queued: e.queued,
            renewing: e.renewing,
        }
    }
}

/// Owned `QueueEntry`: one pending downlink from `QueueList`. (Engine paths decode
/// the borrowed records directly today; this owned mirror serves the HIL-style
/// consumers and keeps the record set symmetric.)
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntryOwned {
    pub node_addr: u32,
    pub item: u16,
    pub age: u16,
    pub ttl: u16,
    pub data: Vec<u8>,
}

impl From<QueueEntry<'_>> for QueueEntryOwned {
    fn from(e: QueueEntry<'_>) -> Self {
        Self {
            node_addr: e.node_addr,
            item: e.item,
            age: e.age,
            ttl: e.ttl,
            data: e.data.to_vec(),
        }
    }
}

/// Decode a reassembled record stream with repeated `take_from_bytes` (the chunked
/// `MgmtResponse.data` contract). Stops at the first undecodable tail.
pub fn parse_records<'a, T: serde::Deserialize<'a>>(mut data: &'a [u8]) -> Vec<T> {
    let mut out = Vec::new();
    while !data.is_empty() {
        match postcard::take_from_bytes::<T>(data) {
            Ok((rec, rest)) => {
                out.push(rec);
                data = rest;
            }
            Err(_) => break,
        }
    }
    out
}

/// A complete management reply: the final `result` code plus the concatenated record
/// stream (`data`), with the chunk-gap truncation flag (mirror of `session::Response`).
#[derive(Debug)]
pub struct MgmtReply {
    pub result: u8,
    pub data: Vec<u8>,
    /// A chunk gap was seen; `data` is silently missing a middle piece.
    #[allow(dead_code)] // read by tests + future strict callers; parity with session::Response
    pub truncated: bool,
}

/// The outcome of waiting for a management reply, tri-state like `session::ReadOutcome`
/// so a lockstep mismatch is diagnosable (exit 125) instead of reading as a mute device.
pub enum MgmtOutcome {
    Reply(MgmtReply),
    Timeout {
        mismatch: Option<Mismatch>,
    },
    /// The transport itself failed (write error, unplugged, EIO, …): a broken link, not a
    /// silent device; callers must not report it as "no answer".
    Failed(std::io::Error),
}

/// Encode one `MgmtRequest` frame (requests always fit a single frame).
pub fn encode_mgmt(seq: u16, req_id: u16, op: &MgmtOp<'_>) -> Option<Vec<u8>> {
    let mut buf = [0u8; MAX_WIRE];
    let n = encode_frame(
        MsgType::MgmtRequest,
        seq,
        &MgmtRequest {
            req_id,
            op: op.clone(),
        },
        &mut buf,
    )
    .ok()?;
    Some(buf[..n].to_vec())
}

/// Send `op` and reassemble its reply. `timeout` is an *idle* deadline (reset per
/// matching chunk), like `session::read_response`. Non-matching frames (logs, uplinks,
/// other req_ids) are ignored. NOT for delayed ops (`PairingOpen`/`JoinOpen` can answer
/// up to their window later; the engine's event loop owns those).
pub fn mgmt_roundtrip(
    sp: &mut (impl Transport + ?Sized),
    dec: &mut FrameDecoder,
    req_id: u16,
    op: &MgmtOp<'_>,
    timeout: Duration,
) -> MgmtOutcome {
    let mut gate = LockstepGate::default();
    let Some(frame) = encode_mgmt(0, req_id, op) else {
        return MgmtOutcome::Timeout { mismatch: None };
    };
    if let Err(e) = sp.write_all(&frame).and_then(|()| sp.flush()) {
        return MgmtOutcome::Failed(e);
    }

    let mut deadline = Instant::now() + timeout;
    let mut data = Vec::new();
    let mut next_chunk: u16 = 0;
    let mut truncated = false;
    let mut buf = [0u8; 256];
    while Instant::now() < deadline {
        let nread = match read_some(sp, &mut buf) {
            Ok(n) => n,
            Err(e) => return MgmtOutcome::Failed(e),
        };
        for &b in &buf[..nread] {
            let Some(inner) = dec.push(b) else { continue };
            // Corrupt / version-rejected / foreign-schema frames are skipped (see `LockstepGate`).
            let Some((mt, payload)) = gate.admit(inner) else {
                continue;
            };
            if mt != MsgType::MgmtResponse {
                continue;
            }
            let Ok(r) = postcard::from_bytes::<MgmtResponse>(payload) else {
                continue;
            };
            if r.req_id != req_id {
                continue;
            }
            deadline = Instant::now() + timeout;
            if r.chunk != next_chunk {
                truncated = true;
            }
            next_chunk = r.chunk.wrapping_add(1);
            data.extend_from_slice(r.data);
            if r.last {
                return MgmtOutcome::Reply(MgmtReply {
                    result: r.result,
                    data,
                    truncated,
                });
            }
        }
    }
    MgmtOutcome::Timeout {
        mismatch: gate.mismatch(),
    }
}

/// The role probe: `Describe`, decoded. This is the authoritative "is this a
/// gateway / node?" check, stronger than `Hello.firmware_name`, which is display-only
/// (a wrong role answers honestly). Its reply frame carries this build's schema tag, or it is
/// refused before decoding: a `DeviceInfo` that decodes is from a device built from this
/// checkout.
pub enum DescribeOutcome {
    Info(DeviceInfoOwned),
    /// The device answered but refused (result code): malformed/unsupported.
    Refused(u8),
    /// A lockstep mismatch: the reply never came, but the device's frames carried another
    /// schema tag (it was built from another checkout). Exit 125 territory.
    Mismatch(Mismatch),
    /// No reply and no lockstep evidence: a mute device.
    Timeout,
    /// The transport failed; see [`MgmtOutcome::Failed`].
    Failed(std::io::Error),
}

pub fn describe(
    sp: &mut (impl Transport + ?Sized),
    dec: &mut FrameDecoder,
    req_id: u16,
    timeout: Duration,
) -> DescribeOutcome {
    match mgmt_roundtrip(sp, dec, req_id, &MgmtOp::Describe, timeout) {
        MgmtOutcome::Reply(r) if r.result == tower_protocol::mgmt::MGMT_OK => {
            match postcard::from_bytes::<DeviceInfo>(&r.data) {
                Ok(info) => DescribeOutcome::Info(DeviceInfoOwned::from(info)),
                Err(_) => DescribeOutcome::Refused(u8::MAX),
            }
        }
        MgmtOutcome::Reply(r) => DescribeOutcome::Refused(r.result),
        MgmtOutcome::Timeout { mismatch: Some(m) } => DescribeOutcome::Mismatch(m),
        MgmtOutcome::Timeout { mismatch: None } => DescribeOutcome::Timeout,
        MgmtOutcome::Failed(e) => DescribeOutcome::Failed(e),
    }
}

/// How long a board that just started may take to answer: it plays its 3 s power-on LED signature
/// (`Board::boot_indicator` in the firmware) before the app that answers runs. Two Radio Dongles
/// answered 3.4 to 3.5 s after their port appeared (macOS, 2026-12-30); the rest is a margin.
pub const BOOT_ANSWER: Duration = Duration::from_secs(5);

/// [`describe`] for a board that may have just started: up to `within` ([`BOOT_ANSWER`]). While the
/// board plays its LED signature, its console already keeps one question for the app; one sent even
/// earlier is lost, so the question is repeated. Always under the same `req_id`, so that the answer
/// to any of them counts.
pub fn describe_within(
    sp: &mut (impl Transport + ?Sized),
    dec: &mut FrameDecoder,
    req_id: u16,
    within: Duration,
) -> DescribeOutcome {
    const ASK_EVERY: Duration = Duration::from_millis(500);
    let until = Instant::now() + within;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match describe(sp, dec, req_id, left.min(ASK_EVERY)) {
            DescribeOutcome::Timeout if left > ASK_EVERY => {}
            outcome => return outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use tower_protocol::decode_frame;
    use tower_protocol::mgmt::{MGMT_OK, NodeEntry};

    /// In-memory duplex transport (same contract as the CLI's MockPort: drained reads
    /// return TimedOut like a real serial port).
    struct Mock {
        to_read: std::collections::VecDeque<u8>,
        written: Vec<u8>,
    }

    impl Mock {
        fn new() -> Self {
            Self {
                to_read: Default::default(),
                written: Vec::new(),
            }
        }
        fn feed(&mut self, bytes: &[u8]) {
            self.to_read.extend(bytes.iter().copied());
        }
    }

    impl Read for Mock {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.to_read.is_empty() {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "drained"));
            }
            let n = buf.len().min(self.to_read.len());
            for b in buf.iter_mut().take(n) {
                *b = self.to_read.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl std::io::Write for Mock {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn mgmt_response_frame(req_id: u16, result: u8, chunk: u16, last: bool, data: &[u8]) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(
            MsgType::MgmtResponse,
            chunk,
            &MgmtResponse {
                req_id,
                result,
                chunk,
                last,
                data,
            },
            &mut buf,
        )
        .unwrap();
        buf[..n].to_vec()
    }

    #[test]
    fn roundtrip_reassembles_chunks() {
        let mut m = Mock::new();
        m.feed(&mgmt_response_frame(7, 0, 0, false, b"abc"));
        m.feed(&mgmt_response_frame(7, MGMT_OK, 1, true, b"def"));
        // A foreign req_id in between is ignored.
        m.feed(&mgmt_response_frame(9, 1, 0, true, b"zzz"));
        let mut dec = FrameDecoder::new();
        match mgmt_roundtrip(&mut m, &mut dec, 7, &MgmtOp::NodeList, Duration::from_millis(300)) {
            MgmtOutcome::Reply(r) => {
                assert_eq!(r.result, MGMT_OK);
                assert_eq!(r.data, b"abcdef");
                assert!(!r.truncated);
            }
            _ => panic!("expected a reply"),
        }
        // The request went out as a MgmtRequest frame.
        let mut dec2 = FrameDecoder::new();
        let inner: Vec<u8> = m
            .written
            .iter()
            .find_map(|&b| dec2.push(b).map(|s| s.to_vec()))
            .expect("one request frame");
        let (mt, _, _) = decode_frame(&inner).unwrap();
        assert_eq!(mt, MsgType::MgmtRequest);
    }

    #[test]
    fn chunk_gap_flags_truncated() {
        let mut m = Mock::new();
        m.feed(&mgmt_response_frame(3, 0, 0, false, b"a"));
        m.feed(&mgmt_response_frame(3, MGMT_OK, 2, true, b"c")); // chunk 1 lost
        let mut dec = FrameDecoder::new();
        match mgmt_roundtrip(&mut m, &mut dec, 3, &MgmtOp::NodeList, Duration::from_millis(300)) {
            MgmtOutcome::Reply(r) => assert!(r.truncated),
            _ => panic!("expected a reply"),
        }
    }

    /// A board that starts: it loses the first `deaf` questions, then answers.
    struct Starting {
        deaf: usize,
        asked: usize,
        board: Mock,
    }

    impl std::io::Write for Starting {
        fn write(&mut self, frame: &[u8]) -> std::io::Result<usize> {
            self.asked += 1;
            if self.asked > self.deaf {
                self.board.feed(&mgmt_response_frame(7, 3, 0, true, b""));
            }
            self.board.write(frame)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.board.flush()
        }
    }

    impl Read for Starting {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.board.read(buf)
        }
    }

    #[test]
    fn a_board_that_starts_is_asked_until_it_answers() {
        let ask = |deaf, within| {
            let mut sp = Starting {
                deaf,
                asked: 0,
                board: Mock::new(),
            };
            let outcome = describe_within(&mut sp, &mut FrameDecoder::new(), 7, within);
            (outcome, sp.asked)
        };
        let (outcome, asked) = ask(2, BOOT_ANSWER);
        assert!(
            matches!(outcome, DescribeOutcome::Refused(3)),
            "a refusal is an answer"
        );
        assert_eq!(asked, 3, "and it is not asked again");
        let begun = Instant::now();
        let (outcome, _) = ask(usize::MAX, Duration::from_millis(700));
        assert!(matches!(outcome, DescribeOutcome::Timeout));
        assert!(
            begun.elapsed() >= Duration::from_millis(700),
            "a silent board gets all its time"
        );
    }

    #[test]
    fn timeout_when_mute() {
        let mut m = Mock::new();
        let mut dec = FrameDecoder::new();
        match mgmt_roundtrip(&mut m, &mut dec, 1, &MgmtOp::Describe, Duration::from_millis(50)) {
            MgmtOutcome::Timeout { mismatch: None } => {}
            _ => panic!("expected a clean timeout"),
        }
    }

    fn device_info_record() -> Vec<u8> {
        postcard::to_stdvec(&DeviceInfo {
            role: DeviceRole::Gateway,
            addr: 0xAB12,
            band: 0,
            channel: 0,
            node_capacity: 32,
            node_count: 2,
            provisioned: true,
            gw_addr: 0xAB12,
            firmware_name: "radio_gateway",
            firmware_version: "v0.1.0",
        })
        .unwrap()
    }

    #[test]
    fn describe_decodes_device_info() {
        let rec = device_info_record();
        let mut m = Mock::new();
        m.feed(&mgmt_response_frame(1, MGMT_OK, 0, true, &rec));
        let mut dec = FrameDecoder::new();
        match describe(&mut m, &mut dec, 1, Duration::from_millis(300)) {
            DescribeOutcome::Info(d) => {
                assert_eq!(d.role, DeviceRole::Gateway);
                assert_eq!(d.addr, 0xAB12);
                assert_eq!(d.firmware_name, "radio_gateway");
                // The version too: the bridge's status does not need the boot Hello.
                assert_eq!(d.firmware_version, "v0.1.0");
            }
            _ => panic!("expected device info"),
        }
    }

    #[test]
    fn describe_refuses_a_device_from_another_checkout() {
        // The reply arrives, but in a frame carrying another schema tag (the device was built
        // from another checkout): it is never decoded, and `describe` reports the lockstep
        // mismatch instead of a mute device.
        let foreign = tower_protocol::CONSOLE_TAG ^ 0x0001;
        let mut buf = [0u8; MAX_WIRE];
        let n = tower_protocol::encode_frame_with_tag(
            foreign,
            MsgType::MgmtResponse,
            0,
            &MgmtResponse {
                req_id: 1,
                result: MGMT_OK,
                chunk: 0,
                last: true,
                data: &device_info_record(),
            },
            &mut buf,
        )
        .unwrap();
        let mut m = Mock::new();
        m.feed(&buf[..n]);
        let mut dec = FrameDecoder::new();
        match describe(&mut m, &mut dec, 1, Duration::from_millis(300)) {
            DescribeOutcome::Mismatch(mm) => assert_eq!(mm.tag, foreign),
            _ => panic!("expected a schema mismatch"),
        }
    }

    #[test]
    fn record_stream_parses() {
        let a = NodeEntry {
            addr: 1,
            name: "a",
            flags: 0,
            kind: 0,
            last_seen: 5,
            rssi: -60,
            uplinks: 2,
            queued: 0,
            renewing: false,
        };
        let b = NodeEntry {
            addr: 2,
            name: "b",
            flags: 1,
            kind: 3,
            last_seen: u32::MAX,
            rssi: i8::MAX,
            uplinks: 0,
            queued: 1,
            renewing: true,
        };
        let mut stream = postcard::to_stdvec(&a).unwrap();
        stream.extend(postcard::to_stdvec(&b).unwrap());
        let parsed: Vec<NodeEntry> = parse_records(&stream);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].addr, 1);
        assert_eq!(parsed[1].name, "b");
        let owned: Vec<NodeEntryOwned> = parsed.into_iter().map(Into::into).collect();
        assert_eq!((owned[1].flags, owned[1].kind), (1, 3));
    }
}
