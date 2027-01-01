//! The framed console of a board, decoded natively: typed frames, sequence gaps, the shell and the
//! management channel.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use serialport::SerialPort;
use tower_host::mgmt::{DeviceInfoOwned, MgmtAnswer, MgmtReply};
use tower_host::port::{open_console, pulse_reset_into_app};
use tower_protocol::mgmt::{DeviceInfo, MgmtOp, MgmtResult, NodeKey};
use tower_protocol::msg::{GatewayEvent, Level, MgmtRequest, ShellCommand, ShellResult};
use tower_protocol::{Error, FrameDecoder, Msg, MsgType, decode_msg, encode_frame};

/// The console port's read timeout.
const READ_TIMEOUT: Duration = Duration::from_millis(50);
/// How long a management op or a shell command may take to answer.
const MGMT_TIMEOUT: Duration = Duration::from_secs(6);
const SHELL_TIMEOUT: Duration = Duration::from_secs(7);

/// A decoded console frame (the typed subset the tests assert on). Owned copies of the borrowed
/// `tower-protocol` message fields, so a frame outlives the decoder's buffer.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// Boot banner: firmware name + version and the per-boot session id. (Its frame carried
    /// this harness's schema tag, or [`Console::next`] would have failed on it.)
    Hello {
        firmware_name: String,
        firmware_version: String,
        session_id: u32,
    },
    /// A `log::` record.
    Log {
        level: Level,
        uptime_us: u64,
        module: String,
        message: String,
    },
    /// A `println!`-style print.
    Print { text: String },
    /// A structured `console::event(...)`.
    Event {
        name: String,
        fields: Vec<(String, String)>,
    },
    /// The writer's dropped-frame marker (queue overflow / unplugged drain).
    Dropped { count: u32 },
    /// A forwarded radio uplink from the gateway firmware: the decrypted,
    /// authenticated payload verbatim, plus reception metadata.
    Uplink {
        node_addr: u32,
        counter: u32,
        rssi: i8,
        lqi: u8,
        data: Vec<u8>,
    },
    /// One frame of a management reply; put together by `req_id` (see
    /// [`Console::mgmt_roundtrip`]).
    Mgmt {
        req_id: u16,
        chunk: u16,
        end: Option<MgmtResult>,
        data: Vec<u8>,
    },
    /// One chunk of a shell-command reply; reassemble by `cmd_id` (see
    /// [`Console::shell_roundtrip`]). `text` chunks concatenate; the last has the `end`.
    Shell {
        cmd_id: u16,
        chunk: u16,
        end: Option<ShellResult>,
        text: String,
    },
    /// What the gateway says of its radio: a channel's noise floor, a downlink's outcome, a
    /// renewed key.
    Gateway(GatewayEvent),
    /// A frame that is not modelled here (completions), kept so seq accounting stays exact.
    Other,
}

/// The framed console over one serial port, with native `tower-protocol` decode + seq tracking.
///
/// Read [`next`](Self::next) (blocking up to a timeout) or [`collect_for`](Self::collect_for)
/// (drain a fixed window). Every decoded frame's 16-bit `seq` is checked for **gaps** (the number
/// of frames the device skipped, i.e. dropped in transit or by the writer's queue), surfaced via
/// [`seq_gaps`](Self::seq_gaps): something `strings | grep` fundamentally cannot see. Frames that
/// fail to decode are counted ([`decode_errors`](Self::decode_errors)) and named in timeout
/// diagnostics; a CRC-valid frame carrying another schema tag (a firmware built from another
/// checkout) fails [`next`](Self::next) fast.
pub struct Console {
    // Option only so the host unit tests can build a port-less Console (`for_test`).
    port: Option<Box<dyn SerialPort>>,
    decoder: FrameDecoder,
    last_seq: Option<u16>,
    seq_gaps: u32,
    /// `session_id` of the most recent `Hello` (a per-boot counter; the same id re-sent means a
    /// USB re-plug within one boot, a new id a reboot).
    session: Option<u32>,
    /// Complete frames that failed to decode (bad CRC / COBS / type …): counted, never silent.
    decode_errors: u32,
    last_decode_error: Option<String>,
    /// Host→device frame counter for the writer helpers (the gateway tests),
    /// per-link, restarting at 0 like every sender's.
    tx_seq: u16,
}

impl Console {
    /// Open `path` with a short read timeout (so reads poll rather than block forever) and its modem
    /// lines in the run state, without a reset.
    pub fn open(path: &str) -> Result<Self, String> {
        let port = open_console(path, false, READ_TIMEOUT).map_err(|e| format!("HIL: {e}"))?;
        Ok(Self::over(Some(port)))
    }

    fn over(port: Option<Box<dyn SerialPort>>) -> Self {
        Self {
            port,
            decoder: FrameDecoder::new(),
            last_seq: None,
            seq_gaps: 0,
            session: None,
            decode_errors: 0,
            last_decode_error: None,
            tx_seq: 0,
        }
    }

    /// Write one host→device frame (the harness's only TX path). Used to drive the management
    /// channel and the shell from tests.
    pub fn send_frame<T: serde::Serialize>(&mut self, msg_type: MsgType, payload: &T) -> Result<(), String> {
        let mut buf = [0u8; tower_protocol::MAX_WIRE];
        let n = encode_frame(msg_type, self.tx_seq, payload, &mut buf)
            .map_err(|e| format!("HIL: encode {msg_type:?}: {e}"))?;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        let port = self.port.as_mut().ok_or("HIL: console has no port")?;
        port.write_all(&buf[..n])
            .map_err(|e| format!("HIL: write: {e}"))?;
        port.flush().map_err(|e| format!("HIL: flush: {e}"))
    }

    /// Send a `ShellCommand` (the console shell, not the radio remote shell).
    pub fn send_shell(&mut self, cmd_id: u16, line: &str) -> Result<(), String> {
        self.send_frame(MsgType::ShellCommand, &ShellCommand { cmd_id, line })
    }

    /// One shell round-trip: send `line` as a `ShellCommand`, reassemble the chunked
    /// `ShellResponse` for `cmd_id`. Returns how it ended and its text. `timeout` is an
    /// idle deadline (reset per matching chunk). Non-matching frames pass through seq accounting.
    pub fn shell_roundtrip(
        &mut self,
        cmd_id: u16,
        line: &str,
        timeout: Duration,
    ) -> Result<(ShellResult, String), String> {
        self.send_shell(cmd_id, line)?;
        let mut text = String::new();
        let mut deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.next(remaining)? {
                Some(Frame::Shell {
                    cmd_id: c,
                    end,
                    text: t,
                    ..
                }) if c == cmd_id => {
                    deadline = Instant::now() + timeout;
                    text.push_str(&t);
                    if let Some(result) = end {
                        return Ok((result, text));
                    }
                }
                Some(_) => {}
                None => break,
            }
        }
        Err(format!(
            "HIL: shell cmd {cmd_id} got no complete reply{}",
            self.decode_note()
        ))
    }

    /// [`shell_roundtrip`](Self::shell_roundtrip) for a command that has to work: its text, and a
    /// panic that names the command when it was refused or not answered.
    pub fn shell(&mut self, cmd_id: u16, line: &str) -> String {
        let (result, text) = self
            .shell_roundtrip(cmd_id, line, SHELL_TIMEOUT)
            .unwrap_or_else(|e| panic!("`{line}`: {e}"));
        assert_eq!(result, ShellResult::Ok, "`{line}`: {text}");
        text
    }

    /// [`mgmt_roundtrip`](Self::mgmt_roundtrip) for an op that has to work: its reply, and a panic
    /// that names the op when it was refused or not answered.
    pub fn mgmt(&mut self, req_id: u16, op: &MgmtOp<'_>) -> MgmtReply {
        // Never the whole op: some carry a node's key.
        let name = format!("{op:?}");
        let name = name.split([' ', '(']).next().unwrap_or_default();
        let reply = self
            .mgmt_roundtrip(req_id, op, MGMT_TIMEOUT)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(reply.result, MgmtResult::Ok, "{name}");
        reply
    }

    /// What the device says of itself (`Describe`).
    ///
    /// 10 s, not the usual 4: this is mostly the FIRST management op after a reset, and a gateway with
    /// a full registry spends several seconds at boot arming one radio lane per node before its main
    /// loop serves the channel, so a near-full store legitimately delays the reply past 4 s (the
    /// `tower` CLI uses the same generous window). A too-tight timeout here was a real cross-run flake
    /// when a prior test left phantom nodes in the registry.
    pub fn describe(&mut self, req_id: u16) -> Result<DeviceInfoOwned, String> {
        let reply = self.mgmt_roundtrip(req_id, &MgmtOp::Describe, Duration::from_secs(10))?;
        if reply.result != MgmtResult::Ok {
            return Err(format!("HIL: Describe: {}", reply.result));
        }
        let info = reply.record::<DeviceInfo>();
        Ok(info.map_err(|e| format!("HIL: Describe: {e}"))?.into())
    }

    /// One management round-trip: send `op`, put the reply for `req_id` together. `timeout` is an
    /// idle deadline (reset per matching frame). Frames for other req_ids / other types pass through
    /// the normal seq accounting and are otherwise ignored.
    pub fn mgmt_roundtrip(
        &mut self,
        req_id: u16,
        op: &MgmtOp<'_>,
        timeout: Duration,
    ) -> Result<MgmtReply, String> {
        self.mgmt_send(req_id, op)?;
        self.mgmt_reply(req_id, timeout)
    }

    /// Send a management request without waiting for its reply: for an op that answers late
    /// (`PairingOpen` resolves when a node joined or the window ended) while the test drives the
    /// other board. Take the reply with [`mgmt_reply`](Self::mgmt_reply).
    pub fn mgmt_send(&mut self, req_id: u16, op: &MgmtOp<'_>) -> Result<(), String> {
        self.send_frame(
            MsgType::MgmtRequest,
            &MgmtRequest {
                req_id,
                op: op.clone(),
            },
        )
    }

    /// The reply to an earlier [`mgmt_send`](Self::mgmt_send): as
    /// [`mgmt_roundtrip`](Self::mgmt_roundtrip) reads it.
    pub fn mgmt_reply(&mut self, req_id: u16, timeout: Duration) -> Result<MgmtReply, String> {
        let mut answer = MgmtAnswer::default();
        let mut deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.next(remaining)? {
                Some(Frame::Mgmt {
                    req_id: r,
                    chunk,
                    end,
                    data,
                }) if r == req_id => {
                    deadline = Instant::now() + timeout;
                    if let Some(reply) = answer.push(chunk, end, &data) {
                        return Ok(reply);
                    }
                }
                Some(_) => {}
                None => break,
            }
        }
        Err(format!(
            "HIL: mgmt req {req_id} got no complete reply{}",
            self.decode_note()
        ))
    }

    /// Have the gateway on this console replace `node`'s key (`NodeKeyRenew`,
    /// docs/firmware/radio.md, "Key renewal"), asked at once or after the node's next uplink. Waits
    /// up to `within` for the node's proof (`GatewayEvent::KeyRenewed`) and returns when it came;
    /// checks that the registry holds another key than before. Takes `req_id` and the two after it.
    /// The keys are compared, never shown.
    pub fn renew_key(&mut self, req_id: u16, node: u32, within: Duration) -> Result<Duration, String> {
        let old = self.node_key(req_id, node)?;
        let t0 = Instant::now();
        let op = MgmtOp::NodeKeyRenew { addr: node };
        let result = self.mgmt_roundtrip(req_id + 1, &op, MGMT_TIMEOUT)?.result;
        if result != MgmtResult::Ok {
            return Err(format!("HIL: NodeKeyRenew: {result}"));
        }
        let left = within.saturating_sub(t0.elapsed());
        let renewed = |f: &Frame| *f == Frame::Gateway(GatewayEvent::KeyRenewed { node_addr: node });
        if self.wait_for(left, renewed)?.is_none() {
            return Err(format!("HIL: no new key for {node:#010x} within {within:?}"));
        }
        let took = t0.elapsed();
        if self.node_key(req_id + 2, node)? == old {
            return Err(format!("HIL: {node:#010x} still has its old key"));
        }
        Ok(took)
    }

    /// The key the gateway on this console holds for `node` (`NodeKeyReveal`). Never print it.
    fn node_key(&mut self, req_id: u16, node: u32) -> Result<[u8; 16], String> {
        let op = MgmtOp::NodeKeyReveal { addr: node };
        let reply = self.mgmt_roundtrip(req_id, &op, MGMT_TIMEOUT)?;
        match reply.record::<NodeKey>() {
            Ok(record) if reply.result == MgmtResult::Ok => Ok(record.key),
            _ => Err(format!("HIL: NodeKeyReveal: {}", reply.result)),
        }
    }

    /// Pulse NRST so the board reboots into its application, on this console's own handle: a second
    /// open of the tty fails (serialport flocks it on every open), and the boot's first bytes would be
    /// lost to it. The pulse clears the input while the chip is held in reset
    /// ([`pulse_reset_into_app`]), so that frames from before it (the gateway's 1 Hz `ChannelRssi`, a
    /// post-flash boot's banner) cannot satisfy the next `wait_for` or make the new boot's `seq` 0
    /// look like ~65k gaps.
    /// Decode + seq state is re-baselined too: everything after this belongs to the new boot.
    pub fn reset_into_app(&mut self) -> Result<(), String> {
        let port = self.port.as_mut().ok_or("HIL: console has no port")?;
        let pulsed = pulse_reset_into_app(port.as_mut());
        self.resync();
        pulsed.map_err(|e| format!("HIL: reset-into-app: {e}"))?;
        std::thread::sleep(tower_flasher::port::APP_BOOT);
        Ok(())
    }

    /// Total sequence gaps seen so far (frames the device advanced its `seq` past but we never
    /// received: dropped in transit or by the console writer under backpressure/unplug).
    pub fn seq_gaps(&self) -> u32 {
        self.seq_gaps
    }

    /// Complete frames that failed to decode so far (bad CRC / COBS / unknown type …).
    pub fn decode_errors(&self) -> u32 {
        self.decode_errors
    }

    /// `session_id` of the most recent `Hello` seen, if any.
    pub fn session_id(&self) -> Option<u32> {
        self.session
    }

    /// `""`, or a parenthetical naming the undecodable frames, appended to timeout / failure
    /// messages so a wall of corrupt frames reads as a diagnosable cause, not "did it boot?".
    fn decode_note(&self) -> String {
        match &self.last_decode_error {
            Some(last) if self.decode_errors > 0 => format!(
                " ({} undecodable console frame(s) dropped meanwhile, last: {last})",
                self.decode_errors
            ),
            _ => String::new(),
        }
    }

    /// Discard any partial frame + reset seq accounting (e.g. right after a device reset, where
    /// the `seq` counter restarts from a fresh boot).
    pub fn resync(&mut self) {
        self.decoder.reset();
        self.last_seq = None;
    }

    /// Read the next complete frame, waiting up to `timeout`. `Ok(None)` means the window elapsed
    /// with no full frame (idle line). A corrupt frame (bad CRC/COBS/type) is skipped and counted
    /// ([`decode_errors`](Self::decode_errors)); the next `0x00` resynchronizes, exactly like the
    /// CLI. A **CRC-valid** frame carrying another schema tag (the firmware was built from another
    /// checkout than this harness) is the lockstep break, so it is an `Err` at once, naming the
    /// firmware when the frame is its `Hello` (otherwise every test would just report "no Hello").
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Frame>, String> {
        let deadline = Instant::now() + timeout;
        let mut byte = [0u8; 1];
        let port = self.port.as_mut().ok_or("HIL: console has no port")?;
        while Instant::now() < deadline {
            match port.read(&mut byte) {
                Ok(0) => continue,
                Ok(_) => {
                    // Feed one byte; on a frame boundary decode + account for seq. Build the OWNED
                    // Frame + copy out `seq` inside the decoder borrow, so the borrow ends before
                    // `on_frame` takes its own `&mut self`.
                    let Some(decoded) = self.decoder.push(byte[0]).map(|inner| match decode_msg(inner) {
                        Ok((seq, msg)) => Ok((seq, Frame::from(msg))),
                        // Only ever reported for a CRC-valid frame (tower-protocol checks the CRC
                        // first), so it is never line noise.
                        Err(Error::SchemaMismatch { got }) => Err(Err(lockstep_break(got, inner))),
                        Err(e) => Err(Ok(e)),
                    }) else {
                        continue;
                    };
                    match decoded {
                        Ok((seq, frame)) => {
                            self.on_frame(seq, &frame);
                            return Ok(Some(frame));
                        }
                        Err(Err(lockstep)) => return Err(lockstep),
                        Err(Ok(e)) => {
                            self.decode_errors = self.decode_errors.saturating_add(1);
                            self.last_decode_error = Some(format!("{e:?}"));
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(e) => return Err(format!("HIL: console read error: {e}")),
            }
        }
        Ok(None)
    }

    /// Drain frames for `window`, returning everything decoded. Useful to snapshot a boot burst.
    pub fn collect_for(&mut self, window: Duration) -> Result<Vec<Frame>, String> {
        let deadline = Instant::now() + window;
        let mut out = Vec::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.next(remaining.min(Duration::from_millis(200)))? {
                Some(f) => out.push(f),
                None => continue,
            }
        }
        Ok(out)
    }

    /// Wait until a frame satisfies `pred` (returning it), or `timeout` elapses (`Ok(None)`).
    /// The canonical smoke assertion: "await the `all checks PASS` verdict line."
    ///
    /// On a timeout with corrupt frames dropped during the wait, says so on stderr (shown with the
    /// failing test's output); the caller's "no verdict" message alone would hide the cause.
    pub fn wait_for(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&Frame) -> bool,
    ) -> Result<Option<Frame>, String> {
        let deadline = Instant::now() + timeout;
        let errors_before = self.decode_errors;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Some(f) = self.next(remaining.min(Duration::from_millis(500)))?
                && pred(&f)
            {
                return Ok(Some(f));
            }
        }
        if self.decode_errors > errors_before {
            eprintln!("HIL: wait_for timed out after {timeout:?}{}", self.decode_note());
        }
        Ok(None)
    }

    /// Convenience: await a Log/Print frame whose text contains `needle` (the framed equivalent
    /// of the old `strings | grep`, but on decoded ASCII with version + CRC already validated).
    pub fn wait_for_text(&mut self, timeout: Duration, needle: &str) -> Result<bool, String> {
        Ok(self
            .wait_for(timeout, |f| frame_text(f).is_some_and(|t| t.contains(needle)))?
            .is_some())
    }

    /// Per-frame bookkeeping: a `Hello` opens a new device session (the firmware restarts its
    /// `seq` on boot and re-emits `Hello` on a USB re-plug), so re-baseline the gap tracking on
    /// it, exactly like tower-cli (`render.rs`), instead of counting the jump as ~65k lost frames.
    fn on_frame(&mut self, seq: u16, frame: &Frame) {
        if let Frame::Hello { session_id, .. } = frame {
            self.last_seq = None;
            self.session = Some(*session_id);
        }
        self.account_seq(seq);
    }

    fn account_seq(&mut self, seq: u16) {
        if let Some(prev) = self.last_seq {
            // Frames the device emitted between `prev` and `seq` that we didn't get. `seq` wraps
            // at u16; `wrapping_sub` gives the forward distance. Distance 1 = contiguous.
            let gap = seq.wrapping_sub(prev).wrapping_sub(1);
            self.seq_gaps = self.seq_gaps.saturating_add(gap as u32);
        }
        self.last_seq = Some(seq);
    }

    /// Test-only: a `Console` with no serial port, so the pure seq-accounting path
    /// (`account_seq` / [`seq_gaps`](Self::seq_gaps)) can be exercised on the SHIPPED code (not
    /// an inline copy) without opening a tty. Never compiled into a non-test build.
    #[cfg(test)]
    fn for_test() -> Self {
        Self::over(None)
    }
}

/// The fail-fast message for a CRC-valid frame carrying another schema tag `got`. The tag is a
/// hash: it can't say which side is older, so the message names the firmware (from its `Hello`,
/// when `inner` is one) and asks for both to come from this checkout.
fn lockstep_break(got: u16, inner: &[u8]) -> String {
    let device = tower_protocol::decode_foreign_hello(inner)
        .map(|h| format!(" ({} {})", h.firmware_name, h.firmware_version))
        .unwrap_or_default();
    format!(
        "HIL: the device's console frames carry schema tag {got:#06x}, but this harness decodes \
         {:#06x}: the firmware{device} and the harness were built from different checkouts, a \
         lockstep break (postcard would silently mis-decode). Rebuild and reflash the firmware \
         from this checkout, so it and the harness share the one crates/protocol.",
        tower_protocol::CONSOLE_TAG
    )
}

impl From<Msg<'_>> for Frame {
    fn from(msg: Msg<'_>) -> Self {
        match msg {
            Msg::Hello(h) => Frame::Hello {
                firmware_name: h.firmware_name.to_string(),
                firmware_version: h.firmware_version.to_string(),
                session_id: h.session_id,
            },
            Msg::Log(l) => Frame::Log {
                level: l.level,
                uptime_us: l.uptime_us,
                module: l.module.to_string(),
                message: l.message.to_string(),
            },
            Msg::Print(p) => Frame::Print {
                text: p.text.to_string(),
            },
            Msg::Event(e) => Frame::Event {
                name: e.name.to_string(),
                fields: e
                    .fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            },
            Msg::Dropped(d) => Frame::Dropped { count: d.count },
            Msg::Uplink(u) => Frame::Uplink {
                node_addr: u.node_addr,
                counter: u.counter,
                rssi: u.rssi,
                lqi: u.lqi,
                data: u.data.to_vec(),
            },
            Msg::ShellResponse(s) => Frame::Shell {
                cmd_id: s.cmd_id,
                chunk: s.chunk,
                end: s.end,
                text: s.text.to_string(),
            },
            Msg::MgmtResponse(m) => Frame::Mgmt {
                req_id: m.req_id,
                chunk: m.chunk,
                end: m.end,
                data: m.data.to_vec(),
            },
            Msg::GatewayEvent(event) => Frame::Gateway(event),
            _ => Frame::Other,
        }
    }
}

/// The human-readable text of a Log/Print frame, if any (for `grep`-style assertions).
pub fn frame_text(f: &Frame) -> Option<&str> {
    match f {
        Frame::Log { message, .. } => Some(message),
        Frame::Print { text } => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_protocol::decode_frame;
    use tower_protocol::mgmt::TxOutcome;
    use tower_protocol::msg::{Event, Hello, Log, MgmtResponse, Print, Uplink};

    #[test]
    fn seq_gap_accounting_uses_real_console() {
        // Exercises the SHIPPED Console::account_seq + seq_gaps() (not an inline copy). The first
        // frame only establishes the baseline: no gap.
        let mut c = Console::for_test();
        for s in [10u16, 11, 12] {
            c.account_seq(s);
        }
        assert_eq!(c.seq_gaps(), 0, "contiguous frames = no gaps");
        c.account_seq(15); // skipped 13, 14
        assert_eq!(c.seq_gaps(), 2);
        c.account_seq(0); // u16 wrap from 15: skipped 16..=65535 (65520)
        assert_eq!(c.seq_gaps(), 2 + 65_535 - 15);

        // A lone first frame is a baseline, never a gap.
        let mut first = Console::for_test();
        first.account_seq(5);
        assert_eq!(first.seq_gaps(), 0);
    }

    // --- Native decode: the receive seam -------------------------------------------------

    /// Encode `payload` as a REAL wire frame (`encode_frame`) and run it back through the exact
    /// receive path `Console::next` uses (`FrameDecoder` → `decode_msg` → `Frame`), returning
    /// the `(seq, Frame)` it produces. Exercises the shipped decode, not a re-implementation.
    fn decode_via_wire<T: serde::Serialize>(msg_type: MsgType, seq: u16, payload: &T) -> (u16, Frame) {
        let mut wire = [0u8; tower_protocol::MAX_WIRE];
        let n = encode_frame(msg_type, seq, payload, &mut wire).expect("encode_frame");
        let mut decoder = FrameDecoder::new();
        let mut decoded = None;
        for &b in &wire[..n] {
            if let Some(inner) = decoder.push(b) {
                let (s, msg) = decode_msg(inner).expect("decode_msg");
                decoded = Some((s, Frame::from(msg)));
            }
        }
        decoded.expect("one full frame decoded from the wire")
    }

    #[test]
    fn a_frame_maps_hello() {
        let (seq, frame) = decode_via_wire(
            MsgType::Hello,
            1,
            &Hello {
                firmware_name: "blinky",
                firmware_version: "1.2.0",
                session_id: 0xDEAD_BEEF,
            },
        );
        assert_eq!(seq, 1, "seq is carried through decode");
        assert_eq!(
            frame,
            Frame::Hello {
                firmware_name: "blinky".to_string(),
                firmware_version: "1.2.0".to_string(),
                session_id: 0xDEAD_BEEF,
            }
        );
    }

    #[test]
    fn a_frame_maps_log() {
        let (_, frame) = decode_via_wire(
            MsgType::Log,
            2,
            &Log {
                level: Level::Warn,
                uptime_us: 1_234_567,
                module: "radio",
                message: "carrier lost",
            },
        );
        assert_eq!(
            frame,
            Frame::Log {
                level: Level::Warn,
                uptime_us: 1_234_567,
                module: "radio".to_string(),
                message: "carrier lost".to_string(),
            }
        );
    }

    #[test]
    fn a_frame_maps_print() {
        let (_, frame) = decode_via_wire(MsgType::Print, 3, &Print { text: "hello world" });
        assert_eq!(
            frame,
            Frame::Print {
                text: "hello world".to_string()
            }
        );
    }

    #[test]
    fn a_frame_maps_event() {
        // `Event.fields` is a heapless Vec; build it via Default + push so the test needs no
        // direct heapless dep (the type is inferred from the field).
        let mut ev = Event {
            name: "boot",
            fields: Default::default(),
        };
        ev.fields.push(("phase", "init")).unwrap();
        ev.fields.push(("rc", "0")).unwrap();
        let (_, frame) = decode_via_wire(MsgType::Event, 4, &ev);
        assert_eq!(
            frame,
            Frame::Event {
                name: "boot".to_string(),
                fields: vec![
                    ("phase".to_string(), "init".to_string()),
                    ("rc".to_string(), "0".to_string())
                ],
            }
        );
    }

    #[test]
    fn a_frame_maps_dropped() {
        let (_, frame) = decode_via_wire(MsgType::Dropped, 5, &tower_protocol::msg::Dropped { count: 42 });
        assert_eq!(frame, Frame::Dropped { count: 42 });
    }

    #[test]
    fn a_frame_maps_uplink() {
        // A gateway-link frame.
        let (_, frame) = decode_via_wire(
            MsgType::Uplink,
            6,
            &Uplink {
                node_addr: 0x1122_3344,
                counter: 7,
                rssi: -80,
                lqi: 12,
                data: &[1, 2, 3, 4],
            },
        );
        assert_eq!(
            frame,
            Frame::Uplink {
                node_addr: 0x1122_3344,
                counter: 7,
                rssi: -80,
                lqi: 12,
                data: vec![1, 2, 3, 4]
            }
        );
    }

    #[test]
    fn a_frame_maps_mgmt_response() {
        // A gateway-link frame.
        let (_, frame) = decode_via_wire(
            MsgType::MgmtResponse,
            7,
            &MgmtResponse {
                req_id: 5,
                chunk: 1,
                end: Some(MgmtResult::Ok),
                data: &[9, 8, 7],
            },
        );
        assert_eq!(
            frame,
            Frame::Mgmt {
                req_id: 5,
                chunk: 1,
                end: Some(MgmtResult::Ok),
                data: vec![9, 8, 7]
            }
        );
    }

    #[test]
    fn a_frame_maps_gateway_events() {
        for event in [
            GatewayEvent::ChannelRssi {
                channel: 2,
                rssi: -95,
            },
            GatewayEvent::Downlink {
                node_addr: 0x00AA_BB00,
                item: 3,
                outcome: TxOutcome::NotDelivered,
                ack_rssi: None,
            },
        ] {
            let (_, frame) = decode_via_wire(MsgType::GatewayEvent, 8, &event);
            assert_eq!(frame, Frame::Gateway(event));
        }
    }

    /// A frame that is not modelled here still counts: `Console::next` accounts the seq of every
    /// decoded one before it returns it.
    #[test]
    fn a_frame_of_no_interest_keeps_the_seq_exact() {
        let (seq, other) = decode_via_wire(
            MsgType::ShellCommand,
            7,
            &ShellCommand {
                cmd_id: 1,
                line: "help",
            },
        );
        assert_eq!(other, Frame::Other);
        let mut console = Console::for_test();
        console.account_seq(seq);
        console.account_seq(seq + 1);
        assert_eq!(console.seq_gaps(), 0);
    }

    // --- Console bookkeeping (H7/H8) ------------------------------------------------------

    #[test]
    fn hello_rebaselines_seq_tracking() {
        let mut c = Console::for_test();
        let hello = Frame::Hello {
            firmware_name: "x".into(),
            firmware_version: "v".into(),
            session_id: 7,
        };
        let stat = Frame::Other;
        for s in [900u16, 901, 902] {
            c.on_frame(s, &stat);
        }
        // Reboot: the new boot's Hello is seq 0, not ~65k gaps.
        c.on_frame(0, &hello);
        c.on_frame(1, &stat);
        assert_eq!(c.seq_gaps(), 0);
        assert_eq!(c.session_id(), Some(7));
        // A real gap inside the new session still counts.
        c.on_frame(3, &stat);
        assert_eq!(c.seq_gaps(), 1);
    }

    /// A CRC-valid frame carrying another schema tag is the lockstep break: the message names
    /// both tags, the firmware when the frame is its `Hello`, and the remedy. A corrupted frame
    /// is never one (tower-protocol checks the CRC first).
    #[test]
    fn a_foreign_schema_tag_is_a_lockstep_break() {
        let foreign = tower_protocol::CONSOLE_TAG ^ 0x0001;
        fn deframe<T: serde::Serialize>(tag: u16, mt: MsgType, payload: &T) -> Vec<u8> {
            let mut wire = [0u8; tower_protocol::MAX_WIRE];
            let n = tower_protocol::encode_frame_with_tag(tag, mt, 0, payload, &mut wire).expect("encode");
            let mut decoder = FrameDecoder::new();
            wire[..n]
                .iter()
                .find_map(|&b| decoder.push(b).map(|f| f.to_vec()))
                .expect("one frame")
        }
        let hello = Hello {
            firmware_name: "blinky",
            firmware_version: "1.2.0",
            session_id: 1,
        };
        let inner = deframe(foreign, MsgType::Hello, &hello);
        assert_eq!(
            decode_frame(&inner),
            Err(tower_protocol::Error::SchemaMismatch { got: foreign })
        );
        let msg = lockstep_break(foreign, &inner);
        assert!(msg.contains("lockstep"), "{msg}");
        assert!(
            msg.contains(&format!("{foreign:#06x}")),
            "names the device's tag: {msg}"
        );
        assert!(
            msg.contains(&format!("{:#06x}", tower_protocol::CONSOLE_TAG)),
            "names ours: {msg}"
        );
        assert!(msg.contains("(blinky 1.2.0)"), "names the firmware: {msg}");
        assert!(msg.contains("from this checkout"), "{msg}");

        // Any other frame of that firmware is a break too, just without the name.
        let print = deframe(foreign, MsgType::Print, &Print { text: "hi" });
        let msg = lockstep_break(foreign, &print);
        assert!(msg.contains("the firmware and the harness"), "{msg}");

        // The same tag flip WITHOUT fixing the CRC is line noise, not a mismatch.
        let mut noisy = deframe(tower_protocol::CONSOLE_TAG, MsgType::Print, &Print { text: "hi" });
        noisy[1] ^= 0x01;
        assert_eq!(decode_frame(&noisy), Err(tower_protocol::Error::BadCrc));
    }

    #[test]
    fn decode_note_names_dropped_frames() {
        let mut c = Console::for_test();
        assert_eq!(c.decode_note(), "");
        c.decode_errors = 2;
        c.last_decode_error = Some("BadCrc".into());
        assert!(c.decode_note().contains("2 undecodable") && c.decode_note().contains("BadCrc"));
    }
}
