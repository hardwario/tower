//! The session functions are generic over [`Transport`], so they run here against an in-memory port
//! ([`MockPort`]) instead of hardware: its queue is what the device sends, and a drained one times out
//! as a serial port does.

use std::io::ErrorKind;
use std::time::Duration;

use tower_protocol::msg::{
    Candidate, CandidateKind, Dropped, Event, ShellCompletions, ShellResponse, ShellResult,
};
use tower_protocol::{CONSOLE_TAG, FrameDecoder, MsgType, decode_frame};

use super::testing::*;
use super::*;
use crate::mock::MockPort;

/// Canonical COBS encode of `inner`, plus the trailing `0x00` delimiter: the same wire
/// shape `encode_frame` produces. Used to forge a frame the host's own encoder can't (a
/// header from before the schema tags).
fn cobs_frame(inner: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8]; // placeholder for the first code byte
    let mut code_pos = 0usize;
    let mut code: u8 = 1;
    for &b in inner {
        if b == 0 {
            out[code_pos] = code;
            code_pos = out.len();
            out.push(0);
            code = 1;
        } else {
            out.push(b);
            code += 1;
            if code == 0xFF {
                out[code_pos] = code;
                code_pos = out.len();
                out.push(0);
                code = 1;
            }
        }
    }
    out[code_pos] = code;
    out.push(0); // frame delimiter
    out
}

#[test]
fn a_result_is_named() {
    assert_eq!(result_tag(ShellResult::Denied), "[only on the cable]");
    assert_eq!(result_tag(ShellResult::BadArgument), "[bad argument]");
}

#[test]
fn read_response_reassembles_chunks() {
    let mut bytes = shell_resp(7, ShellResult::Ok, 0, false, "hello ");
    bytes.extend(shell_resp(7, ShellResult::Ok, 1, false, "wor"));
    bytes.extend(shell_resp(7, ShellResult::Ok, 2, true, "ld\n"));
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    let r = read_response(&mut sp, &mut dec, 7, SHORT).unwrap();
    assert_eq!(r.text, "hello world\n");
    assert_eq!(r.result, Some(ShellResult::Ok));
    assert!(!r.incomplete);
}

#[test]
fn read_response_survives_byte_at_a_time_reads() {
    // The same three chunks, but delivered one byte per read(): reassembly must not
    // depend on frame boundaries aligning with read boundaries.
    let mut bytes = shell_resp(1, ShellResult::Ok, 0, false, "ab");
    bytes.extend(shell_resp(1, ShellResult::Ok, 1, true, "cd"));
    let mut sp = MockPort::new(bytes).in_chunks(1);
    let mut dec = FrameDecoder::new();
    let r = read_response(&mut sp, &mut dec, 1, SHORT).unwrap();
    assert_eq!(r.text, "abcd");
}

#[test]
fn read_response_ignores_interleaved_logs() {
    // A Log frame lands between response chunks; it must not corrupt reassembly.
    let mut bytes = shell_resp(3, ShellResult::Ok, 0, false, "x");
    bytes.extend(log_frame(9, "noise"));
    bytes.extend(shell_resp(3, ShellResult::Ok, 1, true, "y"));
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    let r = read_response(&mut sp, &mut dec, 3, SHORT).unwrap();
    assert_eq!(r.text, "xy");
}

#[test]
fn read_response_ignores_wrong_cmd_id() {
    // A complete response for cmd_id 99 must not satisfy a wait for cmd_id 1 (C18).
    let mut bytes = shell_resp(99, ShellResult::Ok, 0, true, "stale");
    bytes.extend(shell_resp(1, ShellResult::Ok, 0, true, "mine"));
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    let r = read_response(&mut sp, &mut dec, 1, SHORT).unwrap();
    assert_eq!(r.text, "mine");
}

#[test]
fn read_response_flags_dropped_chunk() {
    // Chunk 1 is missing (as if CRC-dropped): 0 then 2 → incomplete (C19).
    let mut bytes = shell_resp(5, ShellResult::Ok, 0, false, "a");
    bytes.extend(shell_resp(5, ShellResult::Ok, 2, true, "c"));
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    let r = read_response(&mut sp, &mut dec, 5, SHORT).unwrap();
    assert!(
        r.incomplete,
        "a chunk-index gap must mark the response incomplete"
    );
    assert_eq!(r.text, "ac"); // what did arrive is still returned
}

#[test]
fn read_response_times_out_when_silent() {
    let mut sp = MockPort::default();
    let mut dec = FrameDecoder::new();
    assert!(read_response(&mut sp, &mut dec, 1, SHORT).is_none());
}

#[test]
fn read_response_drops_corrupt_crc_frame() {
    // Flip a byte inside the COBS-encoded frame so the CRC fails; the decoder drops it
    // and the waiter times out rather than returning garbage.
    let mut bytes = shell_resp(1, ShellResult::Ok, 0, true, "hello");
    bytes[2] ^= 0xFF; // corrupt a payload byte (not the trailing 0x00 delimiter)
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    assert!(read_response(&mut sp, &mut dec, 1, SHORT).is_none());
}

#[test]
fn read_response_timeout_carries_the_mismatch() {
    // The device answers, but every frame carries another schema tag. The timeout must
    // carry the mismatch so exec/shell report lockstep (125), not a mute device (124): the
    // exact stale-binary incident this ecosystem had.
    let mut bytes = foreign_hello();
    bytes.extend(foreign_frame(
        MsgType::ShellResponse,
        1,
        &ShellResponse {
            cmd_id: 1,
            chunk: 0,
            end: Some(ShellResult::Ok),
            text: "would mis-decode",
        },
    ));
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    match read_response(&mut sp, &mut dec, 1, SHORT) {
        ReadOutcome::Timeout { mismatch } => assert_eq!(mismatch, Some(foreign_mismatch())),
        ReadOutcome::Response(_) => panic!("a foreign-tag frame must not decode"),
        ReadOutcome::Failed(e) => panic!("the mock never fails: {e}"),
    }
}

#[test]
fn request_completions_timeout_carries_the_mismatch() {
    let mut sp = MockPort::new(foreign_hello());
    let mut dec = FrameDecoder::new();
    match request_completions(&mut sp, &mut dec, "/s", 2, 1, SHORT) {
        CompletionOutcome::Timeout { mismatch } => {
            assert_eq!(mismatch, Some(foreign_mismatch()))
        }
        CompletionOutcome::Completions(_) => {
            panic!("a foreign-tag frame must not decode")
        }
        CompletionOutcome::Failed(e) => panic!("the mock never fails: {e}"),
    }
}

#[test]
fn wait_for_hello_accepts_a_matching_hello() {
    // The matched-peer case: `hello()` uses the host's own encoder, so the header carries
    // our tag and the Hello decodes cleanly.
    let mut sp = MockPort::new(hello());
    let mut dec = FrameDecoder::new();
    let readiness = wait_for_hello(&mut sp, &mut dec, SHORT);
    assert_eq!(readiness, Readiness::Hello);
    assert_eq!(readiness.mismatch(), None);
}

#[test]
fn wait_for_hello_reports_a_device_from_another_checkout() {
    // The device's Hello carries another schema tag: refused at the header, but it still
    // names the firmware for the message.
    let mut sp = MockPort::new(foreign_hello());
    let mut dec = FrameDecoder::new();
    let readiness = wait_for_hello(&mut sp, &mut dec, SHORT);
    assert_eq!(readiness, Readiness::Mismatch(foreign_mismatch()));
    // await_ready propagates it (exec/shell then refuse with 125) and skips the
    // post-Hello settle: a mismatch is not worth waiting for.
    let mut sp = MockPort::new(foreign_hello());
    let t = std::time::Instant::now();
    let readiness = await_ready(&mut sp, &mut FrameDecoder::new(), Some(Duration::from_secs(5)));
    assert_eq!(readiness.mismatch(), Some(foreign_mismatch()));
    assert!(t.elapsed() < Duration::from_secs(4), "no settle on a mismatch");
    // Any frame of such a device gives it away, a Hello or not (then without a name).
    let mut sp = MockPort::new(foreign_frame(MsgType::Dropped, 3, &Dropped { count: 1 }));
    assert_eq!(
        wait_for_hello(&mut sp, &mut FrameDecoder::new(), SHORT),
        Readiness::Mismatch(Mismatch {
            tag: FOREIGN,
            device: None
        })
    );
}

#[test]
fn mismatch_message_names_the_device_both_tags_and_the_remedy() {
    let m = foreign_mismatch();
    let what = m.what();
    assert!(what.contains("app v0.0.9"), "{what}");
    assert!(what.contains(&format!("{FOREIGN:#06x}")), "{what}");
    assert!(what.contains(&format!("{CONSOLE_TAG:#06x}")), "{what}");
    assert_eq!(m.remedy(), "rebuild both from the same checkout");
    let anonymous = Mismatch {
        tag: FOREIGN,
        device: None,
    };
    assert!(anonymous.what().starts_with("schema mismatch: the device speaks"));
}

#[test]
fn a_frame_from_the_version_byte_era_is_a_mismatch() {
    // A board still running firmware from before the schema tags (its header was
    // `ver_type ‖ seq`): its frames pass the CRC and are refused for their "tag" (the old
    // seq bytes), so a stale board is a 125 like any other, not a mute device.
    let mut inner = vec![0x80 | MsgType::Hello as u8, 0x01, 0x00, 0x03, b'a', b'p', b'p'];
    let crc = tower_protocol::crc::crc32_ieee(&inner);
    inner.extend_from_slice(&crc.to_le_bytes());
    let mut sp = MockPort::new(cobs_frame(&inner));
    assert!(matches!(
        wait_for_hello(&mut sp, &mut FrameDecoder::new(), SHORT),
        Readiness::Mismatch(Mismatch { tag: 0x0001, .. })
    ));
}

#[test]
fn wait_for_hello_times_out_without_hello() {
    let mut sp = MockPort::new(log_frame(0, "not a hello"));
    let mut dec = FrameDecoder::new();
    assert_eq!(wait_for_hello(&mut sp, &mut dec, SHORT), Readiness::Timeout);
}

#[test]
fn a_shared_gate_keeps_the_device_identity_across_commands() {
    // The interactive shell runs many commands over one link with one gate: the firmware the
    // foreign Hello named is still known when a later command's frames give the device away
    // (none of its frames is a Hello then). A matching Hello clears the verdict.
    let mut gate = LockstepGate::default();
    let mut sp = MockPort::new(foreign_hello());
    let mut dec = FrameDecoder::new();
    assert!(matches!(
        read_response_gated(&mut sp, &mut dec, &mut gate, 1, SHORT),
        ReadOutcome::Timeout { mismatch: Some(ref m) } if *m == foreign_mismatch()
    ));
    let mut sp = MockPort::new(foreign_frame(MsgType::Dropped, 2, &Dropped { count: 1 }));
    assert!(matches!(
        read_response_gated(&mut sp, &mut dec, &mut gate, 2, SHORT),
        ReadOutcome::Timeout { mismatch: Some(ref m) } if *m == foreign_mismatch()
    ));
    let mut bytes = hello();
    bytes.extend(shell_resp(3, ShellResult::Ok, 0, true, "third"));
    let mut sp = MockPort::new(bytes);
    match read_response_gated(&mut sp, &mut dec, &mut gate, 3, SHORT) {
        ReadOutcome::Response(r) => assert_eq!(r.text, "third"),
        _ => panic!("a device reflashed from this checkout answers again"),
    }
    assert_eq!(gate.mismatch(), None);
}

#[test]
fn read_some_treats_a_signal_interrupted_read_as_idle() {
    // EINTR from the port's poll (a terminal resize mid-read) is "nothing yet", not a dead
    // link; otherwise the stricter error mapping would end sessions on SIGWINCH.
    let mut buf = [0u8; 8];
    let failing = |kind| MockPort::default().failing(kind);
    assert_eq!(
        read_some(&mut failing(ErrorKind::Interrupted), &mut buf).unwrap(),
        0
    );
    assert!(read_some(&mut failing(ErrorKind::BrokenPipe), &mut buf).is_err());
}

#[test]
fn completion_start_rejects_unusable_token_starts() {
    assert_eq!(completion_start("system s", 8, 7), Some(7));
    assert_eq!(completion_start("system ", 7, 7), Some(7)); // empty token at the cursor
    assert_eq!(completion_start("sys", 2, 3), None); // past the cursor
    assert_eq!(completion_start("/π", 3, 2), None); // inside a UTF-8 scalar
    assert_eq!(completion_start("ab", 2, 9), None); // past the end of the line
}

#[test]
fn wait_for_hello_leaves_the_decoder_in_step_with_the_wire() {
    // The read that completes the Hello also carries a boot line and the first bytes of
    // the next frame; the rest of that frame comes in the next read. The wait used to
    // return mid-buffer and drop the remainder, so the next decode began mid-frame and that
    // frame was lost. Now the remainder still goes through `dec`, which resumes the frame.
    let mut bytes = hello();
    bytes.extend(log_frame(1, "boot line"));
    let split = bytes.len() + 5;
    bytes.extend(shell_resp(9, ShellResult::Ok, 0, true, "split across reads"));
    let mut sp = MockPort::new(bytes).in_chunks(split);
    let mut dec = FrameDecoder::new();
    assert_eq!(wait_for_hello(&mut sp, &mut dec, SHORT), Readiness::Hello);
    let r = read_response(&mut sp, &mut dec, 9, SHORT).unwrap();
    assert_eq!(r.text, "split across reads");
}

#[test]
fn hello_wait_transcript_holds_the_whole_boot() {
    // `logs --reset --send` renders the stream itself: the transcript is every byte read
    // during the wait (the Hello and the boot lines behind it) for a seamless replay.
    let mut bytes = hello();
    bytes.extend(log_frame(1, "early boot line"));
    let mut sp = MockPort::new(bytes.clone());
    let mut transcript = Vec::new();
    let readiness = wait_for_hello_with(
        &mut sp,
        &mut FrameDecoder::new(),
        SHORT,
        |_| {},
        Some(&mut transcript),
    );
    assert_eq!(readiness, Readiness::Hello);
    assert_eq!(transcript, bytes);
}

#[test]
fn frames_roundtrip_byte_at_a_time() {
    // Synthesize one of each rendered type, concatenate, and feed byte-by-byte through a
    // single decoder, asserting each decodes to the expected (type, seq) with a valid
    // payload. This pins the encode/decode contract shared with the firmware.
    let mut wire = Vec::new();
    wire.extend(hello()); // seq 0
    wire.extend(log_frame(1, "hi"));
    wire.extend(frame(
        MsgType::Event,
        2,
        &Event {
            name: "boot",
            fields: Default::default(),
        },
    ));
    wire.extend(frame(MsgType::Dropped, 3, &Dropped { count: 4 }));
    wire.extend(shell_resp(1, ShellResult::Ok, 0, true, "ok"));

    let expected = [
        (MsgType::Hello, 0u16),
        (MsgType::Log, 1),
        (MsgType::Event, 2),
        (MsgType::Dropped, 3),
        (MsgType::ShellResponse, 0),
    ];
    let mut dec = FrameDecoder::new();
    let mut seen = Vec::new();
    for &b in &wire {
        if let Some(inner) = dec.push(b) {
            let (mt, seq, _payload) = decode_frame(inner).expect("valid frame");
            seen.push((mt, seq));
        }
    }
    assert_eq!(seen, expected);
}

#[test]
fn request_completions_matches_req_id() {
    let mut cands: heapless::Vec<Candidate, 16> = heapless::Vec::new();
    cands
        .push(Candidate {
            text: "system",
            kind: CandidateKind::Menu,
        })
        .unwrap();
    let bytes = frame(
        MsgType::ShellCompletions,
        0,
        &ShellCompletions {
            req_id: 42,
            token_start: 1,
            common_prefix: "sys",
            candidates: cands,
            more: false,
        },
    );
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    let r = request_completions(&mut sp, &mut dec, "/s", 2, 42, SHORT).unwrap();
    assert_eq!(r.token_start, 1);
    assert_eq!(r.common_prefix, "sys");
    assert_eq!(r.candidates.len(), 1);
    // And a ShellComplete was actually written to the wire.
    assert!(!sp.written().lock().unwrap().is_empty());
}

#[test]
fn request_completions_ignores_wrong_req_id() {
    let cands: heapless::Vec<Candidate, 16> = heapless::Vec::new();
    let bytes = frame(
        MsgType::ShellCompletions,
        0,
        &ShellCompletions {
            req_id: 1,
            token_start: 0,
            common_prefix: "",
            candidates: cands,
            more: false,
        },
    );
    let mut sp = MockPort::new(bytes);
    let mut dec = FrameDecoder::new();
    // We asked for req_id 2, device answered 1 → no match, times out.
    assert!(request_completions(&mut sp, &mut dec, "", 0, 2, SHORT).is_none());
}

/// The line that a shell refuses by itself is the one that would not be sent: the prompt says how
/// long one may be, instead of a session that ends with an encoding error.
#[test]
fn the_longest_line_fits_one_frame() {
    let encoded = |len: usize| {
        let line = &"x".repeat(len);
        let command = tower_protocol::msg::ShellCommand {
            cmd_id: u16::MAX,
            line,
        };
        encode_frame(MsgType::ShellCommand, 0, &command, &mut [0; MAX_WIRE])
    };
    assert!(encoded(MAX_LINE).is_ok());
    assert!(encoded(MAX_LINE + 1).is_err());
}
