//! The schema tags: a compile-time hash of the postcard schema, folded into the 16 bits that every
//! frame and envelope carries ([`CONSOLE_TAG`](crate::CONSOLE_TAG),
//! [`RADIO_TAG`](crate::radio::RADIO_TAG)).
//!
//! postcard is not self-describing: nothing in the bytes says which schema produced them, so a
//! peer built from another checkout would be silently mis-decoded. The tags close that gap with
//! nothing to bump by hand: they are derived from the schema itself, so any change to it moves
//! them, and a receiver rejects a frame or envelope whose tag is not its own.
//!
//! # How it is computed
//!
//! Every wire type derives [`postcard_schema::Schema`], which reflects the type into a tree of
//! serde data-model nodes at compile time. [`schema_hash`] walks that tree with a `const fn`
//! FNV-1a 64 hasher over a **prefix-free** encoding of it:
//!
//! * one tag byte per data-model kind (`u8`, `i16`, `u32`, string, `Option`, sequence, tuple,
//!   struct, enum, ...), so integer widths and signedness, string vs byte sequence, and every
//!   kind of nesting are distinguished;
//! * an element count before the children of every struct, tuple and enum, then the children
//!   **in declaration order**, so an added or removed field or variant, and each variant's shape
//!   (unit / newtype / tuple / struct and its contents), change the hash;
//! * the **name** of every field and of every variant. postcard never encodes a name, but the name
//!   is the only thing that says what the bytes mean: when two neighbours of one type change places
//!   (`tx_floor` and `rx_floor`, or two ops that both take an address), the shape stays as it was,
//!   and a peer built before the swap would reveal a node's key where it was asked to remove the
//!   node. So a rename moves the tags, too. The names of the types are left out: nothing depends on
//!   them.
//!
//! It is deliberately conservative: a few changes that happen to be byte-compatible still move
//! it (a rename, a struct turned into a tuple struct, `&[u8]` swapped for a serde byte string, a
//! `u16` widened to `u32` even though small values encode the same). Erring toward "mismatch" is
//! the safe side: the remedy is a rebuild from one checkout.
//!
//! Each 64-bit surface hash is xor-folded to the 16-bit tag ([`fold16`]). Two different schemas
//! share a tag with probability 2⁻¹⁶: ample against an accidentally stale build (the case the
//! tag exists for); this is an integrity check, not a defence against a deliberate forgery.
//!
//! # What is covered
//!
//! * [`CONSOLE_HASH`] (folded into [`CONSOLE_TAG`](crate::CONSOLE_TAG)), the console surface:
//!   - every [`MsgType`], in the fixed order of [`MsgType::ALL`] (ascending discriminant): its
//!     discriminant **value** (the type byte on the wire) paired with the schema of the payload
//!     type that `MsgType` carries ([`payload_schema`]);
//!   - the management surface, in this fixed order: [`MgmtOp`](crate::mgmt::MgmtOp) and every
//!     reply record streamed in `MgmtResponse.data`: [`DeviceInfo`](crate::mgmt::DeviceInfo),
//!     [`NodeEntry`](crate::mgmt::NodeEntry), [`NodeKey`](crate::mgmt::NodeKey),
//!     [`Paired`](crate::mgmt::Paired), [`QueueId`](crate::mgmt::QueueId),
//!     [`QueueEntry`](crate::mgmt::QueueEntry), [`Provisioned`](crate::mgmt::Provisioned),
//!     [`Joined`](crate::mgmt::Joined) (and, nested inside those, `Provision`, `DeviceRole`, `Band`, `Class`).
//! * [`RADIO_HASH`] (folded into [`RADIO_TAG`](crate::radio::RADIO_TAG)), the radio application
//!   schema: [`NodeMsg`](crate::radio::NodeMsg) and [`NodeCmd`](crate::radio::NodeCmd) (and,
//!   nested, `NodeInfo`, `ShellResponse`), and the form of the property table a node sends in
//!   pieces ([`TableForm`](crate::table::TableForm)).
//!
//! The two surfaces are tagged separately because the gateway forwards radio envelopes
//! opaquely: a radio-only change moves only the radio tag (the console bytes did not change),
//! and the node and the host check it on every envelope.
//!
//! # What is NOT covered
//!
//! * The names of types (see above).
//! * `heapless` capacities (the `N` of `Vec<T, N>`): not on the wire, since a sequence is
//!   length-prefixed. A receiver whose capacity is smaller than the sender's rejects a longer
//!   list as `Malformed` instead of mis-decoding it. String length limits (`MAX_NODE_NAME`,
//!   the documented byte caps) are likewise not part of the schema.
//! * What the property tables say: a node names its own with a [`fingerprint`](crate::table::fingerprint)
//!   and sends it to a host that does not have it, so two ends with different tables understand each
//!   other.
//! * Constant values. So nothing on the wire is a number with a meaning of its own: a result, an
//!   outcome or a band is an enum, a value that may be missing an `Option`.
//! * The framing: COBS, the CRC-32 trailer, the type / tag / seq header, `MAX_FRAME` /
//!   `MAX_PAYLOAD`, the radio envelope's leading tag, `MAX_RADIO_PAYLOAD`, `RADIO_SHELL_CHUNK`.
//!   A framing change shows up differently: frames from the other side fail their CRC (the
//!   `tower` CLI reports that pattern) or carry a tag in the wrong place.
//! * Which mgmt op answers with which record (only the records' shapes are hashed).
//! * serde attributes that change the encoding (`skip`, `with`, `flatten`, `untagged`,
//!   `transparent`, ...): the `Schema` derive does not see them, so this crate uses none (only
//!   `borrow`, which does not affect the bytes). Adding one would desynchronize the tags from
//!   the real encoding.
//!
//! # Stability
//!
//! The kind bytes and traversal order below are part of the contract: changing them changes
//! every tag, which is harmless (every end rebuilds from the same checkout) but makes every
//! installed artifact stale at once. The value also depends on how `postcard-schema` /
//! `postcard-derive` reflect types, which is why both are pinned to an exact version in
//! `Cargo.toml` (the host and firmware workspaces each recompute the tags from their own lockfile).

use postcard_schema::Schema;
use postcard_schema::schema::{DataModelType, DataModelVariant, NamedType, NamedValue, NamedVariant};

use crate::{MsgType, mgmt, msg, radio, table};

const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

// Data-model kind tags. Any distinct values work; these are fixed forever (see "Stability").
const T_BOOL: u8 = 0x01;
const T_I8: u8 = 0x02;
const T_U8: u8 = 0x03;
const T_I16: u8 = 0x04;
const T_I32: u8 = 0x05;
const T_I64: u8 = 0x06;
const T_I128: u8 = 0x07;
const T_U16: u8 = 0x08;
const T_U32: u8 = 0x09;
const T_U64: u8 = 0x0A;
const T_U128: u8 = 0x0B;
const T_USIZE: u8 = 0x0C;
const T_ISIZE: u8 = 0x0D;
const T_F32: u8 = 0x0E;
const T_F64: u8 = 0x0F;
const T_CHAR: u8 = 0x10;
const T_STRING: u8 = 0x11;
const T_BYTE_ARRAY: u8 = 0x12;
const T_OPTION: u8 = 0x13;
const T_UNIT: u8 = 0x14;
const T_UNIT_STRUCT: u8 = 0x15;
const T_NEWTYPE_STRUCT: u8 = 0x16;
const T_SEQ: u8 = 0x17;
const T_TUPLE: u8 = 0x18;
const T_TUPLE_STRUCT: u8 = 0x19;
const T_MAP: u8 = 0x1A;
const T_STRUCT: u8 = 0x1B;
const T_ENUM: u8 = 0x1C;
const T_SCHEMA: u8 = 0x1D;
// Enum variant shape tags.
const V_UNIT: u8 = 0x21;
const V_NEWTYPE: u8 = 0x22;
const V_TUPLE: u8 = 0x23;
const V_STRUCT: u8 = 0x24;
// Section tags for the top-level composition.
const S_MSG: u8 = 0x40;
const S_MGMT: u8 = 0x41;
const S_RADIO: u8 = 0x42;

const fn feed(mut state: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        state ^= bytes[i] as u64;
        state = state.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    state
}

const fn feed_u8(state: u64, byte: u8) -> u64 {
    feed(state, &[byte])
}

/// An element count, so a node's children are delimited (the encoding stays prefix-free).
const fn feed_count(state: u64, count: usize) -> u64 {
    feed(state, &(count as u32).to_le_bytes())
}

/// A name, its length first (prefix-free).
const fn feed_name(state: u64, name: &str) -> u64 {
    feed(feed_count(state, name.len()), name.as_bytes())
}

const fn hash_types(state: u64, tag: u8, types: &[&NamedType]) -> u64 {
    let mut state = feed_count(feed_u8(state, tag), types.len());
    let mut i = 0;
    while i < types.len() {
        state = hash_type(state, types[i]);
        i += 1;
    }
    state
}

const fn hash_fields(state: u64, tag: u8, fields: &[&NamedValue]) -> u64 {
    let mut state = feed_count(feed_u8(state, tag), fields.len());
    let mut i = 0;
    while i < fields.len() {
        state = hash_type(feed_name(state, fields[i].name), fields[i].ty);
        i += 1;
    }
    state
}

const fn hash_variants(state: u64, variants: &[&NamedVariant]) -> u64 {
    let mut state = feed_count(feed_u8(state, T_ENUM), variants.len());
    let mut i = 0;
    while i < variants.len() {
        state = feed_name(state, variants[i].name);
        state = match variants[i].ty {
            DataModelVariant::UnitVariant => feed_u8(state, V_UNIT),
            DataModelVariant::NewtypeVariant(inner) => hash_type(feed_u8(state, V_NEWTYPE), inner),
            DataModelVariant::TupleVariant(types) => hash_types(state, V_TUPLE, types),
            DataModelVariant::StructVariant(fields) => hash_fields(state, V_STRUCT, fields),
        };
        i += 1;
    }
    state
}

/// Fold one type's schema into a running FNV-1a 64 `state`: its data-model structure and the names of
/// its fields and variants, not its own name.
const fn hash_type(state: u64, ty: &NamedType) -> u64 {
    match ty.ty {
        DataModelType::Bool => feed_u8(state, T_BOOL),
        DataModelType::I8 => feed_u8(state, T_I8),
        DataModelType::U8 => feed_u8(state, T_U8),
        DataModelType::I16 => feed_u8(state, T_I16),
        DataModelType::I32 => feed_u8(state, T_I32),
        DataModelType::I64 => feed_u8(state, T_I64),
        DataModelType::I128 => feed_u8(state, T_I128),
        DataModelType::U16 => feed_u8(state, T_U16),
        DataModelType::U32 => feed_u8(state, T_U32),
        DataModelType::U64 => feed_u8(state, T_U64),
        DataModelType::U128 => feed_u8(state, T_U128),
        DataModelType::Usize => feed_u8(state, T_USIZE),
        DataModelType::Isize => feed_u8(state, T_ISIZE),
        DataModelType::F32 => feed_u8(state, T_F32),
        DataModelType::F64 => feed_u8(state, T_F64),
        DataModelType::Char => feed_u8(state, T_CHAR),
        DataModelType::String => feed_u8(state, T_STRING),
        DataModelType::ByteArray => feed_u8(state, T_BYTE_ARRAY),
        DataModelType::Option(inner) => hash_type(feed_u8(state, T_OPTION), inner),
        DataModelType::Unit => feed_u8(state, T_UNIT),
        DataModelType::UnitStruct => feed_u8(state, T_UNIT_STRUCT),
        DataModelType::NewtypeStruct(inner) => hash_type(feed_u8(state, T_NEWTYPE_STRUCT), inner),
        DataModelType::Seq(inner) => hash_type(feed_u8(state, T_SEQ), inner),
        DataModelType::Tuple(types) => hash_types(state, T_TUPLE, types),
        DataModelType::TupleStruct(types) => hash_types(state, T_TUPLE_STRUCT, types),
        DataModelType::Map { key, val } => hash_type(hash_type(feed_u8(state, T_MAP), key), val),
        DataModelType::Struct(fields) => hash_fields(state, T_STRUCT, fields),
        DataModelType::Enum(variants) => hash_variants(state, variants),
        DataModelType::Schema => feed_u8(state, T_SCHEMA),
    }
}

/// The 64-bit hash of `T`'s schema (see the module docs). Usable in `const` context.
pub const fn schema_hash<T: Schema + ?Sized>() -> u64 {
    hash_type(FNV_BASIS, T::SCHEMA)
}

/// Xor-fold a 64-bit hash to the 16-bit schema tag carried on the wire: the xor of its four
/// 16-bit words.
pub const fn fold16(hash: u64) -> u16 {
    (hash ^ (hash >> 16) ^ (hash >> 32) ^ (hash >> 48)) as u16
}

/// The payload type each [`MsgType`] carries (the type [`decode_msg`](crate::decode_msg)
/// deserializes for it). The match is exhaustive, so a new `MsgType` does not compile until it
/// is paired here and so covered by the console tag.
pub const fn payload_schema(msg_type: MsgType) -> &'static NamedType {
    match msg_type {
        MsgType::Hello => <msg::Hello<'static> as Schema>::SCHEMA,
        MsgType::Log => <msg::Log<'static> as Schema>::SCHEMA,
        MsgType::Print => <msg::Print<'static> as Schema>::SCHEMA,
        MsgType::Event => <msg::Event<'static> as Schema>::SCHEMA,
        MsgType::ShellResponse => <msg::ShellResponse<'static> as Schema>::SCHEMA,
        MsgType::ShellCompletions => <msg::ShellCompletions<'static> as Schema>::SCHEMA,
        MsgType::Dropped => <msg::Dropped as Schema>::SCHEMA,
        MsgType::MgmtResponse => <msg::MgmtResponse<'static> as Schema>::SCHEMA,
        MsgType::Uplink => <msg::Uplink<'static> as Schema>::SCHEMA,
        MsgType::GatewayEvent => <msg::GatewayEvent as Schema>::SCHEMA,
        MsgType::ShellCommand => <msg::ShellCommand<'static> as Schema>::SCHEMA,
        MsgType::ShellComplete => <msg::ShellComplete<'static> as Schema>::SCHEMA,
        MsgType::MgmtRequest => <msg::MgmtRequest<'static> as Schema>::SCHEMA,
    }
}

/// The management surface, in its fixed hashing order: the op enum, then every reply record.
const MGMT_TYPES: [&NamedType; 9] = [
    <mgmt::MgmtOp<'static> as Schema>::SCHEMA,
    <mgmt::DeviceInfo<'static> as Schema>::SCHEMA,
    <mgmt::NodeEntry<'static> as Schema>::SCHEMA,
    <mgmt::NodeKey as Schema>::SCHEMA,
    <mgmt::Paired as Schema>::SCHEMA,
    <mgmt::QueueId as Schema>::SCHEMA,
    <mgmt::QueueEntry<'static> as Schema>::SCHEMA,
    <mgmt::Provisioned as Schema>::SCHEMA,
    <mgmt::Joined as Schema>::SCHEMA,
];

/// The radio application surface, in its fixed hashing order: both directions, and the form of the
/// property table a node sends in pieces.
const RADIO_TYPES: [&NamedType; 3] = [
    <radio::NodeMsg<'static> as Schema>::SCHEMA,
    <radio::NodeCmd<'static> as Schema>::SCHEMA,
    table::FORM,
];

const fn console_hash() -> u64 {
    let mut state = FNV_BASIS;
    let mut i = 0;
    while i < MsgType::ALL.len() {
        let msg_type = MsgType::ALL[i];
        state = feed(state, &[S_MSG, msg_type as u8]);
        state = hash_type(state, payload_schema(msg_type));
        i += 1;
    }
    hash_types(state, S_MGMT, &MGMT_TYPES)
}

/// 64-bit structural hash of the console surface: every `MsgType` value paired with its payload
/// schema, plus the mgmt op and reply-record schemas. Folded into [`CONSOLE_TAG`](crate::CONSOLE_TAG).
pub const CONSOLE_HASH: u64 = console_hash();

/// 64-bit structural hash of the radio application schema (`NodeMsg`, `NodeCmd`, and the form of a
/// property table, [`TableForm`](crate::table::TableForm)). Folded into
/// [`RADIO_TAG`](crate::radio::RADIO_TAG). What a table says is not part of it: every node names its
/// own with a fingerprint.
pub const RADIO_HASH: u64 = hash_types(FNV_BASIS, S_RADIO, &RADIO_TYPES);

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    /// The hasher is FNV-1a 64 (the reference vectors of the algorithm), and an element count
    /// is fed as four little-endian bytes.
    #[test]
    fn feed_is_fnv1a_64() {
        assert_eq!(feed(FNV_BASIS, b""), FNV_BASIS);
        assert_eq!(feed(FNV_BASIS, b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(feed(FNV_BASIS, b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(feed_u8(FNV_BASIS, b'a'), feed(FNV_BASIS, b"a"));
        assert_eq!(
            feed_count(FNV_BASIS, 0x0102),
            feed(FNV_BASIS, &[0x02, 0x01, 0, 0])
        );
    }

    /// The console hash, written out step by step: every message type in `MsgType::ALL` (its
    /// type byte, then its payload schema), then the management types. Each step moves the
    /// running hash, so no message and no management record is outside the console tag.
    #[test]
    fn the_console_hash_covers_every_message_type_and_the_management_surface() {
        let mut state = FNV_BASIS;
        let mut seen: Vec<u64> = Vec::from([state]);
        for msg_type in MsgType::ALL {
            state = feed(state, &[S_MSG, msg_type as u8]);
            state = hash_type(state, payload_schema(msg_type));
            assert!(!seen.contains(&state), "{msg_type:?} left the hash unchanged");
            seen.push(state);
        }
        let messages = state;
        state = feed_count(feed_u8(state, S_MGMT), MGMT_TYPES.len());
        for ty in MGMT_TYPES {
            state = hash_type(state, ty);
            assert!(!seen.contains(&state), "{} left the hash unchanged", ty.name);
            seen.push(state);
        }
        assert_eq!(CONSOLE_HASH, state);
        assert_ne!(CONSOLE_HASH, messages, "the management surface is part of it");
        assert_eq!(seen.len(), 1 + MsgType::ALL.len() + MGMT_TYPES.len());
    }

    /// The radio hash, written out the same way: both directions, then the form of a property table.
    #[test]
    fn the_radio_hash_covers_both_directions_and_the_form_of_a_table() {
        let mut state = feed_count(feed_u8(FNV_BASIS, S_RADIO), RADIO_TYPES.len());
        let mut seen: Vec<u64> = Vec::from([state]);
        for ty in RADIO_TYPES {
            state = hash_type(state, ty);
            assert!(!seen.contains(&state), "{} left the hash unchanged", ty.name);
            seen.push(state);
        }
        assert_eq!(RADIO_HASH, state);
    }
}
