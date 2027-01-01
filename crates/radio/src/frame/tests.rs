//! The frame's layout byte by byte, what a receiver refuses, and that nothing on the air can be changed
//! without the tag noticing.

use super::*;
use crate::ccm::tests::SoftAes;

const KEY: [u8; 16] = *b"0123456789abcdef";

fn ccm() -> Ccm<SoftAes> {
    Ccm::default()
}

fn header(frame_type: FrameType, bulk_index: Option<u32>) -> Header {
    Header {
        frame_type,
        flags: flags::CONFIRMED,
        src: 0x0403_0201,
        dest: 0x0807_0605,
        counter: 0x0C0B_0A09,
        bulk_index,
    }
}

/// Golden layout of the clear header: it is the AAD and the nonce's source, so a change here changes
/// every byte on the air.
#[test]
fn header_layout() {
    let mut out = [0u8; MAX_FRAME];
    let n = header(FrameType::Data, None).encode(&mut out);
    assert_eq!(out[..n], [0x20, 0x01, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    assert_eq!(n, HDR_LEN);

    let n = header(FrameType::BulkData, Some(0x000F_0E0D)).encode(&mut out);
    assert_eq!(
        out[..n],
        [0x23, 0x01, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
    );
    assert_eq!(n, HDR_LEN_BULK);
}

/// A full frame of either kind fits the radio's FIFO.
#[test]
fn limits_fit_the_fifo() {
    assert_eq!(HDR_LEN + MAX_PAYLOAD + TAG_LEN, MAX_FRAME);
    const { assert!(HDR_LEN_BULK + MAX_BULK_PAYLOAD + TAG_LEN <= MAX_FRAME) };
}

/// Every type and every payload length comes back as it went in, and the payload is not readable on
/// the way.
#[test]
fn round_trip() {
    let payload: [u8; MAX_PAYLOAD] = core::array::from_fn(|i| i as u8);
    for raw in 0..32u8 {
        let Some(frame_type) = FrameType::from_u8(raw) else {
            continue;
        };
        assert_eq!(frame_type as u8, raw);
        let h = header(frame_type, frame_type.has_bulk_index().then_some(7));
        for len in 0..=h.max_payload() {
            let mut buf = [0u8; MAX_FRAME];
            let n = seal_frame(&mut ccm(), &KEY, &h, &payload[..len], &mut buf).unwrap();
            assert_eq!(n, h.wire_len() + len + TAG_LEN);
            if len >= 8 {
                assert_ne!(buf[h.wire_len()..][..len], payload[..len]);
            }
            let (got, range) = open_frame(&mut ccm(), &KEY, &mut buf[..n]).unwrap();
            assert_eq!(got, h);
            assert_eq!(buf[range], payload[..len]);
        }
    }
}

/// One flipped bit anywhere (header, ciphertext, tag), or another key, is refused, and the frame is
/// left as it came: a receiver with two keys of a peer tries the other one on the same buffer.
#[test]
fn every_bit_is_authenticated() {
    let h = header(FrameType::Data, None);
    let mut sent = [0u8; MAX_FRAME];
    let n = seal_frame(&mut ccm(), &KEY, &h, b"21.5 degrees", &mut sent).unwrap();
    for bit in 0..n * 8 {
        let mut buf = sent;
        buf[bit / 8] ^= 1 << (bit % 8);
        let before = buf;
        assert!(open_frame(&mut ccm(), &KEY, &mut buf[..n]).is_err(), "bit {bit}");
        assert_eq!(buf, before, "bit {bit}");
    }

    let mut buf = sent;
    let other = [0u8; 16];
    assert_eq!(
        open_frame(&mut ccm(), &other, &mut buf[..n]),
        Err(FrameError::AuthFail)
    );
    assert!(open_frame(&mut ccm(), &KEY, &mut buf[..n]).is_ok());
}

/// What is not a frame of this layout is refused before any decryption, whatever its length.
#[test]
fn refuses_what_is_not_a_frame() {
    let mut sent = [0u8; MAX_FRAME];
    let h = header(FrameType::BulkReq, Some(1));
    let n = seal_frame(&mut ccm(), &KEY, &h, &[], &mut sent).unwrap();

    for len in 0..n {
        let mut buf = sent;
        assert!(open_frame(&mut ccm(), &KEY, &mut buf[..len]).is_err());
    }
    assert_eq!(Header::parse(&sent[..HDR_LEN - 1]), Err(FrameError::TooShort));
    assert_eq!(
        Header::parse(&sent[..HDR_LEN_BULK - 1]),
        Err(FrameError::TooShort)
    );

    let mut buf = sent;
    buf[0] = ((FORMAT + 1) << 5) | FrameType::BulkReq as u8;
    assert_eq!(Header::parse(&buf), Err(FrameError::BadFormat));
    buf[0] = (FORMAT << 5) | 0x1F;
    assert_eq!(Header::parse(&buf), Err(FrameError::BadType));
}

/// A payload over the limit, or a buffer too small for the frame, is an error and not a panic.
#[test]
fn refuses_what_does_not_fit() {
    let mut out = [0u8; 2 * MAX_FRAME];
    let data = [0u8; MAX_PAYLOAD + 1];
    let single = header(FrameType::Data, None);
    let bulk = header(FrameType::BulkData, Some(0));
    assert_eq!(
        seal_frame(&mut ccm(), &KEY, &single, &data, &mut out),
        Err(FrameError::PayloadTooLong)
    );
    assert_eq!(
        seal_frame(&mut ccm(), &KEY, &bulk, &data[..=MAX_BULK_PAYLOAD], &mut out),
        Err(FrameError::PayloadTooLong)
    );
    assert_eq!(
        seal_frame(
            &mut ccm(),
            &KEY,
            &single,
            &data[..4],
            &mut out[..HDR_LEN + 4 + TAG_LEN - 1]
        ),
        Err(FrameError::TooShort)
    );
}
