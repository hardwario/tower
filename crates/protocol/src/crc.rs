//! CRC-32/IEEE (reflected, poly `0xEDB8_8320`): the single integrity primitive
//! shared by the console frame and the EEPROM key-value store.
//!
//! [`crc32_update`] is the raw running update (no init, no final XOR): fold one or
//! more slices into a running value. [`crc32_ieee`] is the one-shot (init
//! `0xFFFF_FFFF`, finalize `!`) used for a single contiguous buffer.
//!
//! `tower_kv::entry_crc` folds two slices (`hdr ‖ value`) through
//! [`crc32_update`] with that same init/XOR, so the EEPROM records and the
//! console frames share this one CRC definition.

/// The remainders of the 16 values of a nibble.
const NIBBLE: [u32; 16] = {
    let mut table = [0; 16];
    let mut i = 0;
    while i < 16 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 4 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// One CRC-32 pass over `data`, continuing from `crc`.
/// This is the raw update: apply the `0xFFFF_FFFF` init and final `!` yourself
/// (or use [`crc32_ieee`] for a one-shot).
///
/// A nibble at a time: the device runs it over the whole EEPROM log for every value it reads and over
/// every console frame, about three times as fast as bit by bit for 64 bytes of table (a table for
/// whole bytes would take 1 KB of its flash).
pub const fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    // (A `while`, as a const fn has no `for`.)
    let mut i = 0;
    while i < data.len() {
        crc ^= data[i] as u32;
        crc = (crc >> 4) ^ NIBBLE[(crc & 0xF) as usize];
        crc = (crc >> 4) ^ NIBBLE[(crc & 0xF) as usize];
        i += 1;
    }
    crc
}

/// One-shot CRC-32/IEEE over a single contiguous buffer (init `0xFFFF_FFFF`,
/// finalize `!`). Used for the console frame's integrity field.
pub const fn crc32_ieee(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical CRC-32/ISO-HDLC ("IEEE") check value: the CRC of the ASCII string
    /// "123456789" is 0xCBF43926. Pins the polynomial + reflection + init/XOR against the
    /// standard. A self-consistent round-trip test would pass for the *wrong* CRC too, so this
    /// reference vector is the guard that the primitive is exactly CRC-32/IEEE. `tower-kv`'s
    /// deployed EEPROM records depend on this being byte-for-byte stable.
    #[test]
    fn standard_check_value() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    /// The table against the definition, bit by bit, for every byte from many a state.
    #[test]
    fn the_table_is_the_polynomial() {
        let mut state = 0x1234_5678u32;
        for byte in (0..=255u8).cycle().take(256 * 64) {
            let mut slow = state ^ u32::from(byte);
            for _ in 0..8 {
                slow = (slow >> 1) ^ if slow & 1 != 0 { 0xEDB8_8320 } else { 0 };
            }
            state = crc32_update(state, &[byte]);
            assert_eq!(state, slow);
        }
    }

    /// CRC of empty input is the finalized init: `!0xFFFF_FFFF == 0`.
    #[test]
    fn empty_input_is_zero() {
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
    }

    /// Folding two slices through `crc32_update` (then finalizing) must equal the one-shot over
    /// the concatenation: the exact contract `storage.rs`'s `entry_crc` relies on to CRC
    /// `hdr ‖ value` as two calls.
    #[test]
    fn multi_slice_fold_matches_contiguous() {
        let a = b"hello, ";
        let b = b"tower";
        let folded = !crc32_update(crc32_update(0xFFFF_FFFF, a), b);
        let contiguous = crc32_ieee(b"hello, tower");
        assert_eq!(folded, contiguous);
    }
}
