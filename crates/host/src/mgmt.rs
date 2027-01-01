//! Host-side management-channel session helpers: issue one `MgmtRequest` over a [`Transport`] and put
//! the frames of its answer together. Same transport-generic design as `session.rs` (testable over an
//! in-memory port); shared by the gateway bridge's startup verification and its engine, the cable
//! pairing (which drives a *node's* port) and the bench harness.
//!
//! Also home of the **owned** mirrors of the borrowed `tower_protocol::mgmt` records (the wire types
//! borrow the frame buffer; what keeps one wants owned data).

use std::time::{Duration, Instant};

use tower_protocol::mgmt::{Band, DeviceInfo, DeviceRole, MgmtOp, MgmtResult, NodeEntry};
use tower_protocol::msg::{MgmtRequest, MgmtResponse};
use tower_protocol::props::Class;
use tower_protocol::{FrameDecoder, MAX_WIRE, Msg, MsgType, decode_payload, encode_frame};

use crate::session::{LockstepGate, Mismatch, Transport, read_some};

/// Owned `DeviceInfo`: what `Describe` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfoOwned {
    pub role: DeviceRole,
    /// The device's own radio address.
    pub addr: u32,
    pub band: Band,
    pub channel: u8,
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
            firmware_name: d.firmware_name.to_string(),
            firmware_version: d.firmware_version.to_string(),
        }
    }
}

/// Owned `NodeEntry`: one registry row from `NodeList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeEntryOwned {
    pub addr: u32,
    /// Empty: not named yet.
    pub name: String,
    pub class: Class,
    /// The table the registry stored (its `table::fingerprint`; `table::NO_TABLE` = none).
    pub table: u32,
    pub seen_s_ago: Option<u32>,
    pub rssi: Option<i8>,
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
            class: e.class,
            table: e.table,
            seen_s_ago: e.seen_s_ago,
            rssi: e.rssi,
            uplinks: e.uplinks,
            queued: e.queued,
            renewing: e.renewing,
        }
    }
}

/// Why an answer's records cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerError {
    /// A frame of it was lost on the serial link: a record is missing, and nobody knows which.
    Incomplete,
    /// A record does not decode, or is not there.
    Unreadable,
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Incomplete => "the device's answer arrived incomplete (a part was lost)",
            Self::Unreadable => "the device's answer is unreadable",
        })
    }
}

impl std::error::Error for AnswerError {}

/// A complete management answer: how the op ended, and its records (one a frame, still encoded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MgmtReply {
    pub result: MgmtResult,
    records: Vec<Vec<u8>>,
    /// A frame was lost in the middle ([`AnswerError::Incomplete`]).
    incomplete: bool,
}

impl MgmtReply {
    /// Every record of the answer.
    pub fn records<'a, T: serde::Deserialize<'a>>(&'a self) -> Result<Vec<T>, AnswerError> {
        if self.incomplete {
            return Err(AnswerError::Incomplete);
        }
        let decode = |r: &'a Vec<u8>| decode_payload(r).map_err(|_| AnswerError::Unreadable);
        self.records.iter().map(decode).collect()
    }

    /// The one record of an op that answers with one.
    pub fn record<'a, T: serde::Deserialize<'a>>(&'a self) -> Result<T, AnswerError> {
        let mut records = self.records()?;
        match records.len() {
            1 => Ok(records.remove(0)),
            _ => Err(AnswerError::Unreadable),
        }
    }
}

/// An answer on its way: its frames, put together.
#[derive(Debug, Default)]
pub struct MgmtAnswer {
    records: Vec<Vec<u8>>,
    next_chunk: u16,
    incomplete: bool,
}

impl MgmtAnswer {
    /// Take the next frame; the whole answer with its last one.
    pub fn push(&mut self, chunk: u16, end: Option<MgmtResult>, data: &[u8]) -> Option<MgmtReply> {
        self.incomplete |= chunk != self.next_chunk;
        self.next_chunk = chunk.wrapping_add(1);
        if !data.is_empty() {
            self.records.push(data.to_vec());
        }
        end.map(|result| MgmtReply {
            result,
            records: std::mem::take(&mut self.records),
            incomplete: self.incomplete,
        })
    }
}

/// The outcome of waiting for a management reply, tri-state like `session::ReadOutcome`
/// so a lockstep mismatch is diagnosable (exit 125) instead of reading as a mute device.
#[derive(Debug)]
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
pub fn encode_mgmt(seq: u16, req_id: u16, op: &MgmtOp<'_>) -> Result<Vec<u8>, tower_protocol::Error> {
    let mut buf = [0u8; MAX_WIRE];
    let request = MgmtRequest {
        req_id,
        op: op.clone(),
    };
    let n = encode_frame(MsgType::MgmtRequest, seq, &request, &mut buf)?;
    Ok(buf[..n].to_vec())
}

/// Send `op` and put its answer together. `timeout` is an *idle* deadline (reset per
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
    let frame = match encode_mgmt(0, req_id, op) {
        Ok(frame) => frame,
        Err(e) => return MgmtOutcome::Failed(std::io::Error::new(std::io::ErrorKind::InvalidInput, e)),
    };
    if let Err(e) = sp.write_all(&frame).and_then(|()| sp.flush()) {
        return MgmtOutcome::Failed(e);
    }

    let mut deadline = Instant::now() + timeout;
    let mut answer = MgmtAnswer::default();
    let mut buf = [0u8; 256];
    while Instant::now() < deadline {
        let nread = match read_some(sp, &mut buf) {
            Ok(n) => n,
            Err(e) => return MgmtOutcome::Failed(e),
        };
        for &b in &buf[..nread] {
            let Some(inner) = dec.push(b) else { continue };
            // Corrupt / version-rejected / foreign-schema frames are skipped (see `LockstepGate`).
            let Some(Msg::MgmtResponse(MgmtResponse {
                req_id: id,
                chunk,
                end,
                data,
            })) = gate.admit(inner)
            else {
                continue;
            };
            if id != req_id {
                continue;
            }
            deadline = Instant::now() + timeout;
            if let Some(reply) = answer.push(chunk, end, data) {
                return MgmtOutcome::Reply(reply);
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
#[derive(Debug)]
pub enum DescribeOutcome {
    Info(DeviceInfoOwned),
    /// The device answered but refused: its firmware has no management channel.
    Refused(MgmtResult),
    /// The device answered with something that is not a `DeviceInfo`.
    Unreadable(AnswerError),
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
        MgmtOutcome::Reply(r) if r.result == MgmtResult::Ok => match r.record::<DeviceInfo>() {
            Ok(info) => DescribeOutcome::Info(info.into()),
            Err(e) => DescribeOutcome::Unreadable(e),
        },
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
    use super::*;
    use crate::mock::MockPort;
    use tower_protocol::decode_msg;

    fn mgmt_response_frame(req_id: u16, chunk: u16, end: Option<MgmtResult>, data: &[u8]) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(
            MsgType::MgmtResponse,
            chunk,
            &MgmtResponse {
                req_id,
                chunk,
                end,
                data,
            },
            &mut buf,
        )
        .unwrap();
        buf[..n].to_vec()
    }

    fn list(m: &mut MockPort, req_id: u16) -> MgmtReply {
        let wait = Duration::from_millis(300);
        match mgmt_roundtrip(m, &mut FrameDecoder::new(), req_id, &MgmtOp::NodeList, wait) {
            MgmtOutcome::Reply(r) => r,
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    #[test]
    fn an_answer_is_put_together_record_by_record() {
        let a = NodeEntry {
            addr: 1,
            name: "a",
            class: Class::Listening,
            table: 0,
            seen_s_ago: Some(5),
            rssi: Some(-60),
            uplinks: 2,
            queued: 0,
            renewing: false,
        };
        let b = NodeEntry {
            addr: 2,
            name: "b",
            class: Class::Sleeping,
            table: 3,
            seen_s_ago: None,
            rssi: None,
            uplinks: 0,
            queued: 1,
            renewing: true,
        };
        let mut m = MockPort::default();
        m.feed(mgmt_response_frame(7, 0, None, &postcard::to_stdvec(&a).unwrap()));
        // A foreign req_id in between is ignored.
        m.feed(mgmt_response_frame(9, 0, Some(MgmtResult::Busy), b"zzz"));
        m.feed(mgmt_response_frame(7, 1, None, &postcard::to_stdvec(&b).unwrap()));
        m.feed(mgmt_response_frame(7, 2, Some(MgmtResult::Ok), b""));
        let reply = list(&mut m, 7);
        assert_eq!(reply.result, MgmtResult::Ok);
        assert_eq!(reply.records::<NodeEntry>().unwrap(), [a, b.clone()]);
        // More than one record is not the one record of an op, nor does another type decode.
        assert_eq!(reply.record::<NodeEntry>(), Err(AnswerError::Unreadable));
        assert_eq!(reply.records::<DeviceInfo>().err(), Some(AnswerError::Unreadable));
        let owned = NodeEntryOwned::from(b);
        assert_eq!((owned.class, owned.table), (Class::Sleeping, 3));
        // The request went out as a MgmtRequest frame.
        let mut dec = FrameDecoder::new();
        let inner: Vec<u8> = m
            .written()
            .lock()
            .unwrap()
            .iter()
            .find_map(|&b| dec.push(b).map(|s| s.to_vec()))
            .expect("one request frame");
        assert!(matches!(
            decode_msg(&inner),
            Ok((_, Msg::MgmtRequest(MgmtRequest { req_id: 7, .. })))
        ));
    }

    #[test]
    fn a_lost_chunk_makes_the_answer_unusable() {
        let mut m = MockPort::default();
        m.feed(mgmt_response_frame(3, 0, None, b"a"));
        m.feed(mgmt_response_frame(3, 2, Some(MgmtResult::Ok), b"c")); // chunk 1 lost
        let reply = list(&mut m, 3);
        assert_eq!(reply.result, MgmtResult::Ok);
        assert_eq!(reply.records::<NodeEntry>(), Err(AnswerError::Incomplete));
    }

    /// A board that starts: it loses the first `deaf` questions, then answers.
    struct Starting {
        deaf: usize,
        asked: usize,
        board: MockPort,
    }

    impl std::io::Write for Starting {
        fn write(&mut self, frame: &[u8]) -> std::io::Result<usize> {
            self.asked += 1;
            if self.asked > self.deaf {
                self.board
                    .feed(mgmt_response_frame(7, 0, Some(MgmtResult::Unsupported), b""));
            }
            self.board.write(frame)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.board.flush()
        }
    }

    impl std::io::Read for Starting {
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
                board: MockPort::default(),
            };
            let outcome = describe_within(&mut sp, &mut FrameDecoder::new(), 7, within);
            (outcome, sp.asked)
        };
        let (outcome, asked) = ask(2, BOOT_ANSWER);
        assert!(
            matches!(outcome, DescribeOutcome::Refused(MgmtResult::Unsupported)),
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
        let mut m = MockPort::default();
        let mut dec = FrameDecoder::new();
        match mgmt_roundtrip(&mut m, &mut dec, 1, &MgmtOp::Describe, Duration::from_millis(50)) {
            MgmtOutcome::Timeout { mismatch: None } => {}
            _ => panic!("expected a clean timeout"),
        }
    }

    const GATEWAY: DeviceRole = DeviceRole::Gateway {
        capacity: 32,
        nodes: 2,
    };

    fn device_info_record() -> Vec<u8> {
        postcard::to_stdvec(&DeviceInfo {
            role: GATEWAY,
            addr: 0xAB12,
            band: Band::Us915,
            channel: 1,
            firmware_name: "radio_gateway",
            firmware_version: "v0.1.0",
        })
        .unwrap()
    }

    #[test]
    fn describe_decodes_device_info() {
        let rec = device_info_record();
        let mut m = MockPort::default();
        m.feed(mgmt_response_frame(1, 0, Some(MgmtResult::Ok), &rec));
        let mut dec = FrameDecoder::new();
        match describe(&mut m, &mut dec, 1, Duration::from_millis(300)) {
            DescribeOutcome::Info(d) => {
                assert_eq!(d.role, GATEWAY);
                assert_eq!((d.addr, d.band, d.channel), (0xAB12, Band::Us915, 1));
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
                chunk: 0,
                end: Some(MgmtResult::Ok),
                data: &device_info_record(),
            },
            &mut buf,
        )
        .unwrap();
        let mut m = MockPort::default();
        m.feed(&buf[..n]);
        let mut dec = FrameDecoder::new();
        match describe(&mut m, &mut dec, 1, Duration::from_millis(300)) {
            DescribeOutcome::Mismatch(mm) => assert_eq!(mm.tag, foreign),
            _ => panic!("expected a schema mismatch"),
        }
    }

    /// A device that answers and refuses, and one whose answer is no `DeviceInfo`, are told apart.
    #[test]
    fn describe_tells_a_refusal_from_an_unreadable_answer() {
        let probe = |end, data: &[u8]| {
            let mut m = MockPort::default();
            m.feed(mgmt_response_frame(1, 0, Some(end), data));
            describe(&mut m, &mut FrameDecoder::new(), 1, Duration::from_millis(300))
        };
        assert!(matches!(
            probe(MgmtResult::Unsupported, b""),
            DescribeOutcome::Refused(MgmtResult::Unsupported)
        ));
        assert!(matches!(
            probe(MgmtResult::Ok, b"?"),
            DescribeOutcome::Unreadable(AnswerError::Unreadable)
        ));
    }
}
