//! The gateway's persistent node registry: one [`NodeRecord`] per paired node, packed
//! into buckets, one `tower-kv` value per bucket, accessed **bucket-at-a-time**
//! through the [`BucketIo`] trait, never held resident.
//!
//! Two constraints shape this module:
//! * `tower_kv::MAX_KEYS = 64` is a *global* cap on distinct KV keys and `NS_NET`
//!   alone holds 19, so the registry cannot spend one key per node; five records per
//!   bucket × four buckets covers the 16-peer table in 4 keys.
//! * The STM32L083 has 20 KB of RAM and only a ~9 KB stack region for a `Net` app
//!   (bench-measured gateway high-water 7360 B; see the firmware's stack-overflow history): a resident
//!   registry copy (~1.7 KB inside the app's statically-allocated task future) is RAM the stack cannot
//!   afford. Every operation here loads ONE bucket into a ~270 B stack local, mutates, writes back, and
//!   returns owned/loaned data no larger than one record. All functions are synchronous: their locals live
//!   on the stack during the call, not in the app future.
//!
//! Registry churn (add / remove / rename) is operator-rate, so a bucket rewrite per
//! change is wear-trivial next to the net layer's counter traffic. The encoded worst
//! case is pinned by test against [`MAX_BUCKET_BYTES`] ≤ tower-kv's 256-byte value
//! cap. The layout of the records is **persisted**: [`FORMAT`] is made from it, so any change of it
//! moves the marker, which the app stores at a key of its own. Buckets stamped with another one are
//! refused; nothing is migrated.
//!
//! **A second key for a node whose key is being renewed** (`tower_net::renewal`): from the moment the
//! gateway saves the new key until the node proves that it has it, too, the gateway needs both, for
//! as long as that takes and through any power cut. The new keys have buckets of their own
//! ([`NEXT_BUCKETS`], after the records'), as a second key in every record would not fit one value;
//! mostly they are empty. What must hold after a power cut at any write: the key the node has is one
//! of the two. `tests/renewal.rs` walks every order of cuts, lost frames and reboots to show it.

use heapless::{String, Vec};
use postcard_schema::Schema;
use serde::{Deserialize, Serialize};
use tower_protocol::mgmt::MAX_NODE_NAME;
use tower_protocol::props::Class;
use tower_protocol::schema_tag::{fold16, schema_hash};

/// Persisted-format marker (the app stores it next to the buckets): the hash of the records' schema, as
/// the schema tags of the wire are. Nothing negotiates or migrates it. A registry stamped with another
/// marker was written with another record layout and is refused, never decoded.
pub const FORMAT: u16 = fold16(schema_hash::<(NodeRecord, NextKey)>());
/// Records per bucket. 5 × 45 B encoded at most, 226 B: one tower-kv value.
pub const PER_BUCKET: usize = 5;
/// Bucket count. 4 × [`PER_BUCKET`] = 20 slots ≥ the 16-peer capacity.
pub const BUCKETS: usize = 4;
/// Usable node capacity; matches the net layer's `MAX_PEERS` (the registry must
/// never hold more nodes than the RAM peer table can serve).
pub const CAPACITY: usize = 16;
/// Encoded-bucket ceiling, pinned by test. tower-kv's `MAX_VALUE` is 256.
pub const MAX_BUCKET_BYTES: usize = 256;

/// New keys per bucket: 8 × 21 B at most, one tower-kv value.
pub const NEXT_PER_BUCKET: usize = 8;
/// Buckets of the new keys, after the records': room for every node at once.
pub const NEXT_BUCKETS: usize = 2;
/// Every bucket a [`BucketIo`] serves: the records', then the new keys'.
pub const ALL_BUCKETS: usize = BUCKETS + NEXT_BUCKETS;
const _: () = assert!(NEXT_BUCKETS * NEXT_PER_BUCKET >= CAPACITY);

/// One registered node, as persisted.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct NodeRecord {
    pub addr: u32,
    pub key: [u8; 16],
    /// The day this gateway took the key ([`crate::renewals::RunHours::day`]).
    pub key_day: u8,
    /// Whether a downlink waits for the node's next uplink or goes out at once.
    pub class: Class,
    /// The node's property table as the host stored it (its `tower_protocol::table::fingerprint`, `0` =
    /// unknown): opaque here, kept so a host that restarts knows it before the node's next `NodeInfo`.
    pub table: u32,
    /// Empty until the operator or the host names it.
    pub name: String<MAX_NODE_NAME>,
}

/// One bucket of records (a transient stack local, never resident).
pub type Bucket = Vec<NodeRecord, PER_BUCKET>;

/// The new key of a renewal its node has not proved yet, as persisted.
#[derive(Serialize, Deserialize, Schema)]
struct NextKey {
    addr: u32,
    key: [u8; 16],
}

type NextBucket = Vec<NextKey, NEXT_PER_BUCKET>;

/// Why a mutation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    /// [`CAPACITY`] nodes already registered (or every bucket slot full).
    Full,
    /// No node with that addr.
    NotFound,
    /// Name over [`MAX_NODE_NAME`] bytes.
    BadName,
    /// [`add_new`] refused: that addr is already registered (an OTA pairing may never
    /// overwrite an existing node; the operator removes it first).
    Exists,
    /// The backing store failed to persist. A change of more than one bucket can be half done (each
    /// says what holds then): do it again.
    Storage,
}

/// A [`BucketIo`] backend failure (an EEPROM read/write error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoError;

/// Bucket persistence the registry operates over: the L0 data EEPROM in the
/// firmware (`NS_APP` locals), a RAM array in host tests. Same seam as
/// `tower_kv::Eeprom`.
pub trait BucketIo {
    /// Read bucket `index` into `out`; `Ok(None)` = never written (empty bucket).
    fn load(&self, index: usize, out: &mut [u8]) -> Result<Option<usize>, IoError>;
    /// Persist bucket `index` (whole-value replace).
    fn store(&mut self, index: usize, bytes: &[u8]) -> Result<(), IoError>;
}

/// Decode bucket `index`. Absent OR undecodable buckets read as empty: a corrupt
/// bucket means those nodes re-pair, which beats refusing to serve the rest of the
/// network (the caller can't do anything smarter with the bytes either way).
pub fn load(io: &impl BucketIo, index: usize) -> Bucket {
    load_checked(io, index).unwrap_or_default()
}

/// A bucket that is present but cannot be read or decoded (see [`load_checked`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unreadable;

/// Decode bucket `index`, telling an absent bucket (never written: empty) apart from one that
/// is present but unreadable (an I/O error, an oversized or undecodable value). [`add`] never
/// writes over the latter: reading it as empty and storing a new record there would destroy
/// the records it still holds, which a transient read error or a later fix could recover.
fn load_checked(io: &impl BucketIo, index: usize) -> Result<Bucket, Unreadable> {
    let mut buf = [0u8; MAX_BUCKET_BYTES];
    match io.load(index, &mut buf) {
        Ok(None) => Ok(Bucket::new()),
        Ok(Some(n)) if n <= MAX_BUCKET_BYTES => postcard::from_bytes(&buf[..n]).map_err(|_| Unreadable),
        _ => Err(Unreadable),
    }
}

/// Write bucket `index` and read it back; what reads back decides, not what the write reported. A
/// write to a worn cell can report success and leave the value before it the newest, and one that
/// reports an error can have landed. The next step may rest on this one (a node is told that its new
/// key is saved, an entry goes because its key is in the record now).
fn store(io: &mut impl BucketIo, index: usize, bucket: &impl Serialize) -> Result<(), RegistryError> {
    let mut buf = [0u8; MAX_BUCKET_BYTES];
    let bytes = postcard::to_slice(bucket, &mut buf).map_err(|_| RegistryError::Storage)?;
    let n = bytes.len();
    let _ = io.store(index, &buf[..n]);
    let mut back = [0u8; MAX_BUCKET_BYTES];
    match io.load(index, &mut back) {
        Ok(Some(m)) if back.get(..m) == Some(&buf[..n]) => Ok(()),
        _ => Err(RegistryError::Storage),
    }
}

/// Total registered nodes.
pub fn count(io: &impl BucketIo) -> usize {
    (0..BUCKETS).map(|i| load(io, i).len()).sum()
}

/// Look one node up (returns an owned ~44 B record).
pub fn find(io: &impl BucketIo, addr: u32) -> Option<NodeRecord> {
    for i in 0..BUCKETS {
        if let Some(rec) = load(io, i).iter().find(|r| r.addr == addr) {
            return Some(rec.clone());
        }
    }
    None
}

/// Add a node (or overwrite the record of an already-registered addr, the
/// cable-pairing re-provision case). The new key of an unfinished renewal goes when the node gets
/// another key, once that is in the record: if the record is not written, nothing has changed. The
/// record's own key again leaves it, as the node may have either, and is no younger for it.
pub fn add(io: &mut impl BucketIo, rec: &NodeRecord) -> Result<(), RegistryError> {
    // Overwrite in place if the addr exists.
    for i in 0..BUCKETS {
        let mut bucket = load(io, i);
        if let Some(slot) = bucket.iter().position(|r| r.addr == rec.addr) {
            let (rekeyed, key_day) = (bucket[slot].key != rec.key, bucket[slot].key_day);
            bucket[slot] = rec.clone();
            if !rekeyed {
                bucket[slot].key_day = key_day;
            }
            store(io, i, &bucket)?;
            return if rekeyed {
                clear_next(io, rec.addr, None)
            } else {
                Ok(())
            };
        }
    }
    if count(io) >= CAPACITY {
        return Err(RegistryError::Full);
    }
    // Insert into an absent or readable bucket with room; an unreadable one is left alone
    // (see `load_checked`), and if it was the only one with room, that is a storage fault.
    let mut unreadable = false;
    for i in 0..BUCKETS {
        let Ok(mut bucket) = load_checked(io, i) else {
            unreadable = true;
            continue;
        };
        if bucket.len() < PER_BUCKET {
            // `remove` leaves none; a stale one would open frames for whoever has that key.
            clear_next(io, rec.addr, None)?;
            let _ = bucket.push(rec.clone()); // fits: len < PER_BUCKET just checked
            return store(io, i, &bucket);
        }
    }
    Err(if unreadable {
        RegistryError::Storage
    } else {
        RegistryError::Full
    })
}

/// Add a node **only if its addr is not registered yet**: the OTA-pairing commit path. Unlike
/// [`add`] (the cable path, an authenticated host action that may deliberately re-provision),
/// an over-the-air JOIN must never overwrite an existing record: the pairing key is public, so
/// a JOIN carrying a victim's address would otherwise re-key the victim and lock it out. Returns
/// [`RegistryError::Exists`] and writes nothing in that case.
pub fn add_new(io: &mut impl BucketIo, rec: &NodeRecord) -> Result<(), RegistryError> {
    if find(io, rec.addr).is_some() {
        return Err(RegistryError::Exists);
    }
    add(io, rec)
}

/// Remove a node, with the new key of an unfinished renewal. That one first: after a power cut in
/// between the node is still listed, to be removed again, and no key is left without its node.
pub fn remove(io: &mut impl BucketIo, addr: u32) -> Result<(), RegistryError> {
    for i in 0..BUCKETS {
        let mut bucket = load(io, i);
        if let Some(slot) = bucket.iter().position(|r| r.addr == addr) {
            clear_next(io, addr, None)?;
            bucket.remove(slot);
            return store(io, i, &bucket);
        }
    }
    Err(RegistryError::NotFound)
}

/// Update mutable metadata (`None` keeps the current value).
pub fn update(
    io: &mut impl BucketIo,
    addr: u32,
    name: Option<&str>,
    class: Option<Class>,
    table: Option<u32>,
) -> Result<(), RegistryError> {
    for i in 0..BUCKETS {
        let mut bucket = load(io, i);
        if let Some(slot) = bucket.iter().position(|r| r.addr == addr) {
            if let Some(n) = name {
                let mut s: String<MAX_NODE_NAME> = String::new();
                s.push_str(n).map_err(|_| RegistryError::BadName)?;
                bucket[slot].name = s;
            }
            if let Some(c) = class {
                bucket[slot].class = c;
            }
            if let Some(t) = table {
                bucket[slot].table = t;
            }
            return store(io, i, &bucket);
        }
    }
    Err(RegistryError::NotFound)
}

/// Read bucket `index` of the new keys. One that does not decode reads as empty and is written
/// over (a record's bucket is not, [`load_checked`]): a key nobody can read is of no use, and the
/// node renews again. A failed read is an error, never "no key": what the bucket holds may be the
/// key its node has.
fn load_next(io: &impl BucketIo, index: usize) -> Result<NextBucket, RegistryError> {
    let mut buf = [0u8; MAX_BUCKET_BYTES];
    match io.load(BUCKETS + index, &mut buf) {
        Ok(Some(n)) if n <= MAX_BUCKET_BYTES => Ok(postcard::from_bytes(&buf[..n]).unwrap_or_default()),
        Ok(_) => Ok(NextBucket::new()),
        Err(IoError) => Err(RegistryError::Storage),
    }
}

/// The new key of a renewal that the node `addr` has not proved yet (after a boot, for
/// `tower_net::renewal::NodeKeys::restored`).
pub fn next_key(io: &impl BucketIo, addr: u32) -> Result<Option<[u8; 16]>, RegistryError> {
    for i in 0..NEXT_BUCKETS {
        if let Some(n) = load_next(io, i)?.iter().find(|n| n.addr == addr) {
            return Ok(Some(n.key));
        }
    }
    Ok(None)
}

/// Save the new key of a renewal next to the one the node has, `current`, before the node is told.
/// It replaces the new key of an earlier renewal: this one was agreed on under `current`, so the node
/// never took that one.
///
/// `current` is first made the record's key, if the record still names the one before it (a
/// [`promote`] whose write failed): the entry replaced here can be the only place that holds it.
/// `today` is then the day it gets.
pub fn set_next(
    io: &mut impl BucketIo,
    addr: u32,
    current: &[u8; 16],
    next: &[u8; 16],
    today: u8,
) -> Result<(), RegistryError> {
    set_key(io, addr, current, today)?;
    let mut room = None;
    for i in 0..NEXT_BUCKETS {
        let mut bucket = load_next(io, i)?;
        if let Some(n) = bucket.iter_mut().find(|n| n.addr == addr) {
            n.key = *next;
            return store(io, BUCKETS + i, &bucket);
        }
        if !bucket.is_full() {
            room = room.or(Some(i));
        }
    }
    let i = room.ok_or(RegistryError::Full)?;
    let mut bucket = load_next(io, i)?;
    let _ = bucket.push(NextKey { addr, key: *next }); // fits: it has room
    store(io, BUCKETS + i, &bucket)
}

/// The node has proved that it holds the new key, `current`: it becomes the record's key, and the old
/// one is gone. The record is written **before** the new key's own entry goes. Between the two the
/// registry names one key twice, which does no harm; in the other order it would name only the old
/// one, and a power cut there would lock the node out. An entry with another key stays: that is the
/// next renewal's.
pub fn promote(
    io: &mut impl BucketIo,
    addr: u32,
    current: &[u8; 16],
    today: u8,
) -> Result<(), RegistryError> {
    set_key(io, addr, current, today)?;
    clear_next(io, addr, Some(current))
}

/// Make `key` the key of the record, taken `today`, if it is not yet.
fn set_key(io: &mut impl BucketIo, addr: u32, key: &[u8; 16], today: u8) -> Result<(), RegistryError> {
    for i in 0..BUCKETS {
        let mut bucket = load(io, i);
        if let Some(rec) = bucket.iter_mut().find(|r| r.addr == addr) {
            if rec.key == *key {
                return Ok(());
            }
            (rec.key, rec.key_day) = (*key, today);
            return store(io, i, &bucket);
        }
    }
    Err(RegistryError::NotFound)
}

/// Drop the new key kept for `addr`, `only` this one if given; nothing is written when there is none.
fn clear_next(io: &mut impl BucketIo, addr: u32, only: Option<&[u8; 16]>) -> Result<(), RegistryError> {
    for i in 0..NEXT_BUCKETS {
        let mut bucket = load_next(io, i)?;
        let slot = bucket
            .iter()
            .position(|n| n.addr == addr && only.is_none_or(|k| *k == n.key));
        if let Some(slot) = slot {
            bucket.swap_remove(slot);
            store(io, BUCKETS + i, &bucket)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In-memory BucketIo for host tests.
    #[derive(Default)]
    struct Mem {
        buckets: [Option<std::vec::Vec<u8>>; ALL_BUCKETS],
        fail_store: bool,
        /// A store that reports success and changes nothing (a worn cell).
        lose_store: bool,
        /// A store that lands and reports an error all the same.
        deny_store: bool,
        /// This many more stores work, then all fail.
        stores_left: Option<usize>,
        fail_load: bool,
        stores: usize,
    }

    impl BucketIo for Mem {
        fn load(&self, index: usize, out: &mut [u8]) -> Result<Option<usize>, IoError> {
            if self.fail_load {
                return Err(IoError);
            }
            match &self.buckets[index] {
                Some(b) => {
                    out[..b.len()].copy_from_slice(b);
                    Ok(Some(b.len()))
                }
                None => Ok(None),
            }
        }
        fn store(&mut self, index: usize, bytes: &[u8]) -> Result<(), IoError> {
            if self.fail_store || self.stores_left == Some(0) {
                return Err(IoError);
            }
            self.stores_left = self.stores_left.map(|n| n - 1);
            self.stores += 1;
            if !self.lose_store {
                self.buckets[index] = Some(bytes.to_vec());
            }
            if self.deny_store { Err(IoError) } else { Ok(()) }
        }
    }

    fn rec(addr: u32, name: &str) -> NodeRecord {
        let mut s: String<MAX_NODE_NAME> = String::new();
        s.push_str(name).unwrap();
        NodeRecord {
            addr,
            key: [addr as u8; 16],
            key_day: 3,
            class: Class::Sleeping,
            table: 0,
            name: s,
        }
    }

    /// The persisted `NodeRecord` postcard layout IS the on-EEPROM format: a serde field
    /// reorder moves [`FORMAT`], a postcard that encodes another way would not. Pin the exact bytes.
    #[test]
    fn node_record_golden_bytes() {
        let mut name: String<MAX_NODE_NAME> = String::new();
        name.push_str("kitchen").unwrap();
        let r = NodeRecord {
            addr: 0x0102_0304,
            key: [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e,
                0x1f,
            ],
            key_day: 0xC8,
            class: Class::Listening,
            table: 0x0A0B_0C0D,
            name,
        };
        let mut out = [0u8; 64];
        let n = postcard::to_slice(&r, &mut out).unwrap().len();
        assert_eq!(
            &out[..n],
            &[
                0x84, 0x86, 0x88, 0x08, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a,
                0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0xc8, 0x01, 0x8d, 0x98, 0xac, 0x50, 0x07, 0x6b, 0x69, 0x74,
                0x63, 0x68, 0x65, 0x6e
            ]
        );
        // Decode back: a reorder trips the bytes above; a decode regression trips these fields.
        let back: NodeRecord = postcard::from_bytes(&out[..n]).unwrap();
        assert_eq!(back.addr, 0x0102_0304);
        assert_eq!(
            (back.key[0], back.key[15], back.key_day, back.class, back.table),
            (0x10, 0x1f, 0xc8, Class::Listening, 0x0A0B_0C0D)
        );
        assert_eq!(back.name.as_str(), "kitchen");
    }

    /// A max-size bucket (5 records, 16-byte names) must encode within one tower-kv value.
    #[test]
    fn max_bucket_fits_one_kv_value() {
        let mut io = Mem::default();
        for i in 0..PER_BUCKET as u32 {
            let mut r = rec(0x1000_0000 + i, "sixteen-byte-nam");
            (r.key_day, r.class, r.table) = (u8::MAX, Class::Listening, u32::MAX);
            add(&mut io, &r).unwrap();
        }
        let n = io.buckets[0].as_ref().expect("bucket 0 written").len();
        assert!(n <= MAX_BUCKET_BYTES, "encoded bucket {n} B > {MAX_BUCKET_BYTES}");
    }

    #[test]
    fn roundtrip_through_the_store() {
        let mut io = Mem::default();
        add(&mut io, &rec(1, "kitchen")).unwrap();
        add(&mut io, &rec(2, "")).unwrap();
        assert_eq!(count(&io), 2);
        assert_eq!(find(&io, 1).unwrap().name.as_str(), "kitchen");
        assert_eq!(find(&io, 2).unwrap().key, [2u8; 16]);
        assert!(find(&io, 3).is_none());
    }

    /// Garbage bucket bytes read as empty (those nodes re-pair), never a panic, and
    /// the healthy buckets keep working.
    #[test]
    fn garbage_bucket_reads_empty() {
        let mut io = Mem::default();
        add(&mut io, &rec(1, "ok")).unwrap();
        io.buckets[0] = Some(std::vec![0xFF; 40]);
        assert_eq!(count(&io), 0);
        add(&mut io, &rec(2, "fresh")).unwrap();
        assert_eq!(find(&io, 2).unwrap().name.as_str(), "fresh");
        // ...in another bucket: the unreadable one is never written over.
        assert_eq!(io.buckets[0], Some(std::vec![0xFF; 40]));
    }

    /// When only unreadable buckets have room, an add is a storage fault (nothing written),
    /// not "full", and the unreadable bytes survive.
    #[test]
    fn add_never_overwrites_an_unreadable_bucket() {
        let mut io = Mem::default();
        for a in 0..(3 * PER_BUCKET as u32) {
            add(&mut io, &rec(100 + a, "n")).unwrap();
        }
        assert!(io.buckets[3].is_none());
        io.buckets[3] = Some(std::vec![0xFF; 40]);
        assert_eq!(add(&mut io, &rec(7, "x")), Err(RegistryError::Storage));
        assert_eq!(add_new(&mut io, &rec(7, "x")), Err(RegistryError::Storage));
        assert_eq!(io.buckets[3], Some(std::vec![0xFF; 40]));
        // The readable records stay serviceable.
        remove(&mut io, 100).unwrap();
        add(&mut io, &rec(7, "x")).unwrap();
        assert!(find(&io, 7).is_some());
    }

    /// A stored value longer than a bucket can be (a record of another format, a damaged length)
    /// is unreadable, not a slice past the buffer: it reads as empty and is never written over.
    #[test]
    fn an_oversized_bucket_is_unreadable_not_a_panic() {
        struct Oversized(bool);
        impl BucketIo for Oversized {
            fn load(&self, _index: usize, _out: &mut [u8]) -> Result<Option<usize>, IoError> {
                Ok(Some(MAX_BUCKET_BYTES + 1))
            }
            fn store(&mut self, _index: usize, _bytes: &[u8]) -> Result<(), IoError> {
                self.0 = true;
                Ok(())
            }
        }
        let mut io = Oversized(false);
        assert!(load(&io, 0).is_empty());
        assert_eq!(count(&io), 0);
        assert_eq!(add(&mut io, &rec(7, "x")), Err(RegistryError::Storage));
        assert!(!io.0, "nothing is stored over an unreadable bucket");
    }

    /// Adding an existing addr overwrites in place (re-provision), never duplicates.
    #[test]
    fn re_add_overwrites() {
        let mut io = Mem::default();
        add(&mut io, &rec(7, "old")).unwrap();
        add(&mut io, &rec(7, "new")).unwrap();
        assert_eq!(count(&io), 1);
        assert_eq!(find(&io, 7).unwrap().name.as_str(), "new");
    }

    /// The OTA commit path never overwrites: an existing addr is refused with `Exists` and the
    /// stored record (its key!) is untouched; after a `remove` the same addr pairs normally.
    #[test]
    fn add_new_refuses_existing_addr() {
        let mut io = Mem::default();
        let victim = rec(7, "victim");
        add(&mut io, &victim).unwrap();
        let mut hijack = rec(7, "");
        hijack.key = [0xEE; 16];
        assert_eq!(add_new(&mut io, &hijack), Err(RegistryError::Exists));
        assert_eq!(find(&io, 7).unwrap(), victim, "the victim's key must survive");
        assert_eq!(count(&io), 1);
        remove(&mut io, 7).unwrap();
        add_new(&mut io, &hijack).unwrap();
        assert_eq!(find(&io, 7).unwrap().key, [0xEE; 16]);
    }

    /// `add_new` still enforces capacity like `add`.
    #[test]
    fn add_new_respects_capacity() {
        let mut io = Mem::default();
        for i in 0..CAPACITY as u32 {
            add_new(&mut io, &rec(100 + i, "n")).unwrap();
        }
        assert_eq!(add_new(&mut io, &rec(999, "n")), Err(RegistryError::Full));
    }

    /// Slots free up on remove and are reused; capacity is enforced at CAPACITY (16),
    /// not the 18 physical slots.
    #[test]
    fn capacity_and_slot_reuse() {
        let mut io = Mem::default();
        for i in 0..CAPACITY as u32 {
            add(&mut io, &rec(100 + i, "n")).unwrap();
        }
        assert_eq!(add(&mut io, &rec(999, "n")), Err(RegistryError::Full));
        remove(&mut io, 100).unwrap();
        add(&mut io, &rec(999, "n")).unwrap();
        assert_eq!(count(&io), CAPACITY);
        assert!(find(&io, 100).is_none());
        assert!(find(&io, 999).is_some());
    }

    #[test]
    fn update_name_class_and_table() {
        let mut io = Mem::default();
        add(&mut io, &rec(5, "")).unwrap();
        update(&mut io, 5, Some("garage-door"), Some(Class::Listening), None).unwrap();
        let n = find(&io, 5).unwrap();
        assert_eq!(n.name.as_str(), "garage-door");
        assert_eq!((n.class, n.table), (Class::Listening, 0));
        // The table alone: the name and the class stay.
        update(&mut io, 5, None, None, Some(0x1234_5678)).unwrap();
        let n = find(&io, 5).unwrap();
        assert_eq!(
            (n.name.as_str(), n.class, n.table),
            ("garage-door", Class::Listening, 0x1234_5678)
        );
        // None keeps current values.
        update(&mut io, 5, None, None, None).unwrap();
        let n = find(&io, 5).unwrap();
        assert_eq!(
            (n.name.as_str(), n.class, n.table),
            ("garage-door", Class::Listening, 0x1234_5678)
        );
        // Over-long name refused, nothing changed.
        assert_eq!(
            update(&mut io, 5, Some("seventeen-byte-nm"), None, Some(1)),
            Err(RegistryError::BadName)
        );
        assert_eq!(find(&io, 5).unwrap().table, 0x1234_5678);
        assert_eq!(
            update(&mut io, 6, Some("x"), None, None),
            Err(RegistryError::NotFound)
        );
    }

    /// A failed persist reports Storage and commits nothing.
    #[test]
    fn store_failure_is_reported() {
        let mut io = Mem::default();
        add(&mut io, &rec(1, "a")).unwrap();
        io.fail_store = true;
        assert_eq!(add(&mut io, &rec(2, "b")), Err(RegistryError::Storage));
        assert_eq!(remove(&mut io, 1), Err(RegistryError::Storage));
        io.fail_store = false;
        assert_eq!(count(&io), 1, "nothing was committed while failing");
    }

    /// Records spill across buckets and enumerate completely.
    #[test]
    fn spill_across_buckets() {
        let mut io = Mem::default();
        let total = PER_BUCKET * 2 + 1;
        for i in 0..total as u32 {
            add(&mut io, &rec(i + 1, "n")).unwrap();
        }
        assert_eq!(count(&io), total);
        assert!(!load(&io, 2).is_empty(), "third bucket in use");
        let mut seen = 0;
        for i in 0..BUCKETS {
            seen += load(&io, i).len();
        }
        assert_eq!(seen, total);
    }

    /// find/update/remove must reach a node that landed in a later bucket, not just bucket 0;
    /// the cross-bucket loop bodies of those three fns were only asserted on bucket-0 nodes.
    #[test]
    fn mutate_spilled_node() {
        let mut io = Mem::default();
        // 11 nodes fill bucket 0 (5) + bucket 1 (5) + bucket 2 (1); addr 11 lands in bucket 2.
        for i in 1..=(PER_BUCKET as u32 * 2 + 1) {
            add(&mut io, &rec(i, "n")).unwrap();
        }
        assert!(!load(&io, 2).is_empty(), "node spilled into bucket 2");
        let spilled = PER_BUCKET as u32 * 2 + 1;
        assert_eq!(find(&io, spilled).unwrap().addr, spilled);
        update(&mut io, spilled, Some("attic"), Some(Class::Listening), Some(2)).unwrap();
        let n = find(&io, spilled).unwrap();
        assert_eq!(
            (n.name.as_str(), n.class, n.table),
            ("attic", Class::Listening, 2)
        );
        remove(&mut io, spilled).unwrap();
        assert!(find(&io, spilled).is_none());
        assert_eq!(count(&io), PER_BUCKET * 2);
    }

    /// A name of exactly `MAX_NODE_NAME` bytes is accepted and its *content* survives the store
    /// (existing tests check only the over-long reject side and the encoded *size*).
    #[test]
    fn name_exactly_max_len_roundtrips() {
        let mut io = Mem::default();
        add(&mut io, &rec(1, "")).unwrap();
        let max_name = "sixteen-byte-nam"; // exactly MAX_NODE_NAME bytes
        assert_eq!(max_name.len(), MAX_NODE_NAME);
        update(&mut io, 1, Some(max_name), None, None).unwrap();
        assert_eq!(find(&io, 1).unwrap().name.as_str(), max_name);
    }

    const OLD: [u8; 16] = [0xA0; 16];
    const NEW: [u8; 16] = [0xB0; 16];
    const LATER: [u8; 16] = [0xC0; 16];
    /// `rec`'s keys are older.
    const TODAY: u8 = 40;

    fn node(addr: u32, key: [u8; 16]) -> NodeRecord {
        NodeRecord {
            key,
            ..rec(addr, "kitchen")
        }
    }

    /// Both keys of `addr`, as a boot reads them.
    fn keys(io: &Mem, addr: u32) -> ([u8; 16], Option<[u8; 16]>) {
        (find(io, addr).unwrap().key, next_key(io, addr).unwrap())
    }

    /// The course of a renewal: the new key next to the old one, then in its place, with the rest of
    /// the record as it was.
    #[test]
    fn a_renewal_in_the_registry() {
        let mut io = Mem::default();
        add(&mut io, &node(5, OLD)).unwrap();
        assert_eq!(keys(&io, 5), (OLD, None));
        set_next(&mut io, 5, &OLD, &NEW, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        // Another renewal instead, as the node never heard the end of that one.
        set_next(&mut io, 5, &OLD, &LATER, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (OLD, Some(LATER)));
        promote(&mut io, 5, &LATER, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (LATER, None));
        let renewed = NodeRecord {
            key_day: TODAY,
            ..node(5, LATER)
        };
        assert_eq!(find(&io, 5).unwrap(), renewed);
        // Said again, it writes nothing.
        let stores = io.stores;
        promote(&mut io, 5, &LATER, TODAY).unwrap();
        assert_eq!(io.stores, stores);
        // An unknown node has no keys to change.
        assert_eq!(
            set_next(&mut io, 6, &OLD, &NEW, TODAY),
            Err(RegistryError::NotFound)
        );
        assert_eq!(promote(&mut io, 6, &NEW, TODAY), Err(RegistryError::NotFound));
        assert_eq!(next_key(&io, 6), Ok(None));
    }

    /// The node proved the new key, and writing that down failed. The next renewal writes it down
    /// before it replaces the one entry that had it.
    #[test]
    fn a_failed_promotion_is_made_up_for() {
        let mut io = Mem::default();
        add(&mut io, &node(5, OLD)).unwrap();
        set_next(&mut io, 5, &OLD, &NEW, TODAY).unwrap();
        io.fail_store = true;
        assert_eq!(promote(&mut io, 5, &NEW, TODAY), Err(RegistryError::Storage));
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        assert_eq!(
            set_next(&mut io, 5, &NEW, &LATER, TODAY),
            Err(RegistryError::Storage)
        );
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        io.fail_store = false;
        set_next(&mut io, 5, &NEW, &LATER, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (NEW, Some(LATER)));
    }

    /// A write that is lost without an error is one, too: nobody is told of a key that is not there,
    /// and nothing goes in favour of it.
    #[test]
    fn a_write_that_did_not_land_is_an_error() {
        let mut io = Mem::default();
        add(&mut io, &node(5, OLD)).unwrap();
        io.lose_store = true;
        assert_eq!(
            set_next(&mut io, 5, &OLD, &NEW, TODAY),
            Err(RegistryError::Storage)
        );
        io.lose_store = false;
        set_next(&mut io, 5, &OLD, &NEW, TODAY).unwrap();
        io.lose_store = true;
        assert_eq!(promote(&mut io, 5, &NEW, TODAY), Err(RegistryError::Storage));
        assert_eq!(
            set_next(&mut io, 5, &NEW, &LATER, TODAY),
            Err(RegistryError::Storage)
        );
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        assert_eq!(add(&mut io, &node(6, OLD)), Err(RegistryError::Storage));
    }

    /// What reads back decides: a write that landed counts, whatever it reported. The key it saved is
    /// what the next boot finds.
    #[test]
    fn a_write_that_landed_is_none() {
        let mut io = Mem {
            deny_store: true,
            ..Mem::default()
        };
        add(&mut io, &node(5, OLD)).unwrap();
        set_next(&mut io, 5, &OLD, &NEW, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        promote(&mut io, 5, &NEW, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (NEW, None));
    }

    /// The proof of one key does not take the next renewal's away.
    #[test]
    fn a_promotion_leaves_a_later_key() {
        let mut io = Mem::default();
        add(&mut io, &node(5, OLD)).unwrap();
        set_next(&mut io, 5, &NEW, &LATER, TODAY).unwrap();
        promote(&mut io, 5, &NEW, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (NEW, Some(LATER)));
    }

    /// Another key for a node in the middle of a renewal: the record first. As long as that is not
    /// written, both keys the node may have are there.
    #[test]
    fn another_key_in_the_middle_of_a_renewal() {
        for (stores, left) in [(0, (OLD, Some(NEW))), (1, (LATER, Some(NEW)))] {
            let mut io = Mem::default();
            add(&mut io, &node(5, OLD)).unwrap();
            set_next(&mut io, 5, &OLD, &NEW, TODAY).unwrap();
            io.stores_left = Some(stores);
            assert_eq!(add(&mut io, &node(5, LATER)), Err(RegistryError::Storage));
            assert_eq!(keys(&io, 5), left);
        }
    }

    /// Every node can be in the middle of a renewal at once, and each bucket fits one value.
    #[test]
    fn a_new_key_for_every_node() {
        let mut io = Mem::default();
        let addrs = || (0..CAPACITY as u32).map(|i| 0xF000_0000 + i);
        for a in addrs() {
            add(&mut io, &node(a, OLD)).unwrap();
            set_next(&mut io, a, &OLD, &[a as u8; 16], TODAY).unwrap();
        }
        for b in &io.buckets[BUCKETS..] {
            assert_eq!(b.as_ref().unwrap().len(), 1 + NEXT_PER_BUCKET * 21);
        }
        for a in addrs() {
            assert_eq!(keys(&io, a), (OLD, Some([a as u8; 16])));
            promote(&mut io, a, &[a as u8; 16], TODAY).unwrap();
        }
        assert!(addrs().all(|a| keys(&io, a) == ([a as u8; 16], None)));
        assert_eq!(io.buckets[BUCKETS..], [Some(std::vec![0]), Some(std::vec![0])]);
        assert_eq!(count(&io), CAPACITY);
    }

    /// A node that is removed or gets another key leaves no new key behind; the same key given again
    /// (a restored backup) does not touch it.
    #[test]
    fn a_new_key_goes_with_its_node() {
        let mut io = Mem::default();
        for a in [5, 6] {
            add(&mut io, &node(a, OLD)).unwrap();
            set_next(&mut io, a, &OLD, &NEW, TODAY).unwrap();
        }
        let again = |key| NodeRecord {
            key_day: TODAY,
            ..node(5, key)
        };
        add(&mut io, &again(OLD)).unwrap();
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        assert_eq!(find(&io, 5).unwrap().key_day, 3, "as old as it was");
        add(&mut io, &again(LATER)).unwrap();
        assert_eq!(keys(&io, 5), (LATER, None));
        assert_eq!(find(&io, 5).unwrap().key_day, TODAY);
        remove(&mut io, 6).unwrap();
        assert_eq!(next_key(&io, 6), Ok(None));
        // One left over all the same goes before its node comes back.
        let mut left = NextBucket::new();
        let _ = left.push(NextKey { addr: 6, key: NEW });
        store(&mut io, BUCKETS, &left).unwrap();
        assert_eq!(next_key(&io, 6), Ok(Some(NEW)));
        add_new(&mut io, &node(6, LATER)).unwrap();
        assert_eq!(keys(&io, 6), (LATER, None));
    }

    /// A failed read is not "no key" (the renewal is refused, nothing is written over); a bucket
    /// that does not decode is.
    #[test]
    fn new_keys_that_cannot_be_read() {
        let mut io = Mem::default();
        add(&mut io, &node(5, OLD)).unwrap();
        set_next(&mut io, 5, &OLD, &NEW, TODAY).unwrap();
        io.fail_load = true;
        assert_eq!(next_key(&io, 5), Err(RegistryError::Storage));
        assert_eq!(clear_next(&mut io, 5, None), Err(RegistryError::Storage));
        io.fail_load = false;
        assert_eq!(keys(&io, 5), (OLD, Some(NEW)));
        io.buckets[BUCKETS] = Some(std::vec![0xFF; 40]);
        assert_eq!(keys(&io, 5), (OLD, None));
        set_next(&mut io, 5, &OLD, &LATER, TODAY).unwrap();
        assert_eq!(keys(&io, 5), (OLD, Some(LATER)));
    }

    /// The new keys' layout is persisted as the records' is ([`FORMAT`] covers both).
    #[test]
    fn next_key_golden_bytes() {
        let mut io = Mem::default();
        add(&mut io, &node(0x0102_0304, OLD)).unwrap();
        set_next(&mut io, 0x0102_0304, &OLD, &NEW, TODAY).unwrap();
        let mut expected = std::vec![0x01, 0x84, 0x86, 0x88, 0x08];
        expected.extend(NEW);
        assert_eq!(io.buckets[BUCKETS], Some(expected));
    }
}
