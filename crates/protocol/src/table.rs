//! How a node describes itself: its app's property table as bytes, and their fingerprint.
//!
//! A node built with an app of its own has properties no host was built with. So the table is sent,
//! once: the node's [`NodeInfo`](crate::radio::NodeInfo) carries its [`fingerprint`], and a host that
//! does not have that table asks for it ([`NodeCmd::Table`](crate::radio::NodeCmd::Table)) and gets it
//! in pieces ([`NodeMsg::Table`](crate::radio::NodeMsg::Table)). The standard apps are described the
//! same way; their tables are built into the host ([`Table::standard`]), which never asks for them.
//!
//! The bytes are the postcard encoding of `(name, class, time, properties)` ([`TableForm`]): the name of
//! the kind and, in one list, the [`COMMON`] properties and the app's own. The firmware makes them at
//! compile time ([`table`]), so a node carries a constant and no encoder; a test holds them to what
//! postcard makes of the same values. The form is part of
//! [`RADIO_TAG`](crate::radio::RADIO_TAG), what a table says is not.
//!
//! What a table may say is checked by one function, [`check`], over the bytes: when the firmware is
//! compiled (a mistake in an app's table is a compile error) and when a host receives them. A node's
//! word becomes MQTT topics, so a host takes no name, length or number from it that [`check`] has not
//! passed.

use core::fmt;

use postcard_schema::Schema;

use crate::props::{Access, COMMON, Class, Kind, Prop, Type};

/// The most bytes a table has. (The standard ones have 320 to 710.)
pub const MAX_TABLE: usize = 2048;
/// The most properties a table has, the common ones among them.
pub const MAX_PROPS: usize = 64;
/// The longest name of a kind, in bytes.
pub const MAX_KIND_NAME: usize = 16;
/// The longest word, in bytes: a level of a property's name, one of an enumeration's names.
pub const MAX_WORD: usize = 24;
/// The most names an enumeration has.
pub const MAX_NAMES: usize = 64;
/// The longest unit, in bytes (UTF-8).
pub const MAX_UNIT: usize = 12;
/// The most decimals a number has (an `i32` has ten digits).
pub const MAX_DECIMALS: u8 = 9;

/// The fingerprint of no table: a node whose table is not known (yet).
pub const NO_TABLE: u32 = 0;

/// What the bytes are the postcard encoding of: the kind's name, its class, whether it needs the time,
/// its properties.
pub type TableForm<'a> = (&'a str, Class, bool, &'a [Prop]);

/// The form's place in the schema hash ([`RADIO_HASH`](crate::fingerprint::RADIO_HASH)).
pub(crate) const FORM: &postcard_schema::schema::NamedType = <TableForm<'static> as Schema>::SCHEMA;

/// The fingerprint of a table: the CRC-32 of its bytes, and never [`NO_TABLE`].
pub const fn fingerprint(table: &[u8]) -> u32 {
    match crate::crc::crc32_ieee(table) {
        NO_TABLE => 1,
        crc => crc,
    }
}

/// What every value on the radio carries of its table's fingerprint: an id means something else in
/// another table, and the two ends may not know yet that the node was flashed with another app (its
/// [`NodeInfo`](crate::radio::NodeInfo) went to a gateway without a host; a command waited for it). So no
/// value is read and none is set by the wrong table.
pub const fn mark(fingerprint: u32) -> u16 {
    (fingerprint ^ (fingerprint >> 16)) as u16
}

// ---- made at compile time ----------------------------------------------------------------------

/// The bytes on their way: counted when `out` is empty, written otherwise.
struct Writer<'a> {
    out: &'a mut [u8],
    at: usize,
}

impl Writer<'_> {
    const fn byte(&mut self, b: u8) {
        if !self.out.is_empty() {
            self.out[self.at] = b;
        }
        self.at += 1;
    }

    /// postcard's varint: seven bits a byte, the low ones first.
    const fn varint(&mut self, mut v: u32) {
        while v >= 0x80 {
            self.byte(v as u8 | 0x80);
            v >>= 7;
        }
        self.byte(v as u8);
    }

    /// An `i32` as postcard has it: zigzag, then a varint.
    const fn int(&mut self, v: i32) {
        self.varint(((v << 1) ^ (v >> 31)) as u32);
    }

    const fn text(&mut self, s: &str) {
        let bytes = s.as_bytes();
        self.varint(bytes.len() as u32);
        let mut i = 0;
        while i < bytes.len() {
            self.byte(bytes[i]);
            i += 1;
        }
    }

    const fn prop(&mut self, p: &Prop) {
        self.byte(p.id);
        self.text(p.name);
        match p.ty {
            Type::Bool => self.byte(0),
            Type::Number {
                min,
                max,
                decimals,
                unit,
            } => {
                self.byte(1);
                self.int(min);
                self.int(max);
                self.byte(decimals);
                self.text(unit);
            }
            Type::Enum(names) => {
                self.byte(2);
                self.varint(names.len() as u32);
                let mut i = 0;
                while i < names.len() {
                    self.text(names[i]);
                    i += 1;
                }
            }
        }
        self.byte(p.access as u8);
        self.text(p.default);
    }

    const fn props(&mut self, props: &[Prop]) {
        let mut i = 0;
        while i < props.len() {
            self.prop(&props[i]);
            i += 1;
        }
    }
}

const fn write(kind: &Kind, out: &mut [u8]) -> usize {
    let mut w = Writer { out, at: 0 };
    w.text(kind.name);
    w.byte(kind.class as u8);
    w.byte(kind.time as u8);
    w.varint((COMMON.len() + kind.props.len()) as u32);
    w.props(COMMON);
    w.props(kind.props);
    w.at
}

/// How many bytes the table of `kind` has: the length of the array [`table`] builds.
pub const fn table_len(kind: &Kind) -> usize {
    write(kind, &mut [])
}

/// The table of `kind` as a node sends it: the [`COMMON`] properties, then the app's own. A table that
/// [`check`] refuses does not compile.
pub const fn table<const N: usize>(kind: &Kind) -> [u8; N] {
    let mut out = [0; N];
    assert!(write(kind, &mut out) == N, "table: N must be table_len(kind)");
    if let Err(flaw) = check(&out) {
        panic!("{}", flaw.text());
    }
    out
}

// ---- the check ---------------------------------------------------------------------------------

/// Why a table is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// More than [`MAX_TABLE`] bytes.
    TooLong,
    /// Not the postcard encoding of a [`TableForm`], or not the shortest one.
    Form,
    /// The kind's name: 1 to [`MAX_KIND_NAME`] lowercase letters and digits, `-` between words.
    KindName,
    /// More than [`MAX_PROPS`] properties.
    Props,
    /// Two properties with one id.
    IdTwice { id: u8 },
    /// Two properties with one name.
    NameTwice { id: u8 },
    /// A property's name: 1 to [`MAX_WORD`] lowercase letters and digits, `-` between words; a
    /// [`Access::State`] may be `group/member`.
    Name { id: u8 },
    /// A property that has the name of a group: a topic is a value or a parent, never both.
    Group { id: u8 },
    /// A number whose smallest value is above its largest, or with more than [`MAX_DECIMALS`].
    Number { id: u8 },
    /// A unit that is too long ([`MAX_UNIT`]) or not printable.
    Unit { id: u8 },
    /// An enumeration without names, with more than [`MAX_NAMES`], with a name twice or with one that
    /// is no word (the same letters as a property's name).
    Names { id: u8 },
    /// A setting's default is not a value of its type as the host prints it ([`Type::display`]): `on`
    /// or `off`, a number in its range with all of its decimals (`0.50` of two), one of the names. Or
    /// something that is no setting has one.
    Default { id: u8 },
}

impl Flaw {
    /// What is wrong, without the property (the compiler shows this one).
    pub const fn text(self) -> &'static str {
        match self {
            Flaw::TooLong => "the property table is over 2048 bytes",
            Flaw::Form => "the property table is malformed",
            Flaw::KindName => "a kind's name is 1 to 16 lowercase letters and digits, `-` between words",
            Flaw::Props => "a kind has 64 properties at the most, the common ones among them",
            Flaw::IdTwice { .. } => "two properties have one id",
            Flaw::NameTwice { .. } => "two properties have one name",
            Flaw::Name { .. } => {
                "a property's name is 1 to 24 lowercase letters and digits, `-` between words; only a \
                 state may be `group/member`"
            }
            Flaw::Group { .. } => "a property has the name of a group",
            Flaw::Number { .. } => "a number needs min <= max and 9 decimals at the most",
            Flaw::Unit { .. } => "a unit is 12 printable bytes at the most",
            Flaw::Names { .. } => {
                "an enumeration needs 1 to 64 different names, each a word like a property's"
            }
            Flaw::Default { .. } => {
                "a setting needs a default: `on` or `off`, a number in its range with all its decimals, one \
                 of the names; nothing else has one"
            }
        }
    }

    /// The property it is about.
    pub const fn prop(self) -> Option<u8> {
        match self {
            Flaw::TooLong | Flaw::Form | Flaw::KindName | Flaw::Props => None,
            Flaw::IdTwice { id }
            | Flaw::NameTwice { id }
            | Flaw::Name { id }
            | Flaw::Group { id }
            | Flaw::Number { id }
            | Flaw::Unit { id }
            | Flaw::Names { id }
            | Flaw::Default { id } => Some(id),
        }
    }
}

impl fmt::Display for Flaw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.prop() {
            Some(id) => write!(f, "property {id}: {}", self.text()),
            None => f.write_str(self.text()),
        }
    }
}

/// `?` of a const fn: what the bytes do not hold is [`Flaw::Form`].
macro_rules! form {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => return Err(Flaw::Form),
        }
    };
}

/// `?` of a const fn for a [`Flaw`].
macro_rules! pass {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(flaw) => return Err(flaw),
        }
    };
}

/// A stretch of the table's bytes: a name.
#[derive(Clone, Copy)]
struct Span {
    at: usize,
    len: usize,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    const fn byte(&mut self) -> Option<u8> {
        if self.at >= self.bytes.len() {
            return None;
        }
        self.at += 1;
        Some(self.bytes[self.at - 1])
    }

    /// A varint in its shortest form: so the bytes of a table are the only ones for what it says, and
    /// a host that encodes it again gets the same fingerprint.
    const fn varint(&mut self) -> Option<u32> {
        let (mut v, mut shift) = (0u32, 0);
        loop {
            let Some(b) = self.byte() else { return None };
            if shift == 28 && b > 0x0F {
                return None;
            }
            v |= ((b & 0x7F) as u32) << shift;
            if b < 0x80 {
                return if b == 0 && shift > 0 { None } else { Some(v) };
            }
            shift += 7;
        }
    }

    const fn int(&mut self) -> Option<i32> {
        match self.varint() {
            Some(v) => Some((v >> 1) as i32 ^ -((v & 1) as i32)),
            None => None,
        }
    }

    const fn text(&mut self) -> Option<Span> {
        let Some(len) = self.varint() else { return None };
        let len = len as usize;
        if len > self.bytes.len() - self.at {
            return None;
        }
        self.at += len;
        Some(Span {
            at: self.at - len,
            len,
        })
    }
}

const fn same(bytes: &[u8], a: Span, b: Span) -> bool {
    if a.len != b.len {
        return false;
    }
    let mut i = 0;
    while i < a.len {
        if bytes[a.at + i] != bytes[b.at + i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Lowercase letters and digits, `-` between words.
const fn is_word(bytes: &[u8], s: Span, max: usize) -> bool {
    if s.len == 0 || s.len > max {
        return false;
    }
    let mut dash = true;
    let mut i = 0;
    while i < s.len {
        let b = bytes[s.at + i];
        if b == b'-' {
            if dash {
                return false;
            }
            dash = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            dash = false;
        } else {
            return false;
        }
        i += 1;
    }
    !dash
}

/// Where the `/` of `group/member` is.
const fn slash(bytes: &[u8], s: Span) -> Option<usize> {
    let mut i = 0;
    while i < s.len {
        if bytes[s.at + i] == b'/' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The group of a name that is `group/member`.
const fn group(bytes: &[u8], s: Span) -> Option<Span> {
    match slash(bytes, s) {
        Some(len) => Some(Span { at: s.at, len }),
        None => None,
    }
}

/// UTF-8 of printable characters: no control character (C0, DEL, C1), none of the bidirectional
/// controls, which make a terminal show a text in another order.
const fn is_printable(bytes: &[u8], s: Span, max: usize) -> bool {
    if s.len > max {
        return false;
    }
    // (`split_at` is const, a range index is not.)
    let (head, _) = bytes.split_at(s.at + s.len);
    let (_, text) = head.split_at(s.at);
    if core::str::from_utf8(text).is_err() {
        return false;
    }
    let mut i = 0;
    while i < text.len() {
        let next = if i + 1 < text.len() { text[i + 1] } else { 0 };
        let third = if i + 2 < text.len() { text[i + 2] } else { 0 };
        let control = text[i] < 0x20
            || text[i] == 0x7F
            || (text[i] == 0xC2 && next < 0xA0)
            || (text[i] == 0xE2
                && next == 0x80
                && third >= 0x8E
                && (third <= 0x8F || (third >= 0xA8 && third <= 0xAE)))
            || (text[i] == 0xE2 && next == 0x81 && third >= 0xA6 && third <= 0xA9);
        if control {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether the text is this number with `decimals` decimals, as [`Type::display`] writes it, and what
/// it is in wire units.
const fn number(bytes: &[u8], s: Span, decimals: u8) -> Option<i64> {
    let negative = s.len > 0 && bytes[s.at] == b'-';
    let whole = negative as usize;
    let fraction = if decimals == 0 { 0 } else { decimals as usize + 1 };
    // At least one digit, and no more than an `i32` has: the sum cannot overflow.
    if s.len <= whole + fraction || s.len > 12 {
        return None;
    }
    let point = s.len - fraction;
    if bytes[s.at + whole] == b'0' && point > whole + 1 {
        return None;
    }
    let mut v = 0i64;
    let mut i = whole;
    while i < s.len {
        let b = bytes[s.at + i];
        if i == point {
            if b != b'.' {
                return None;
            }
        } else if b.is_ascii_digit() {
            v = v * 10 + (b - b'0') as i64;
        } else {
            return None;
        }
        i += 1;
    }
    match (negative, v) {
        (true, 0) => None,
        (true, v) => Some(-v),
        (false, v) => Some(v),
    }
}

const fn is_text(bytes: &[u8], s: Span, text: &str) -> bool {
    let text = text.as_bytes();
    if s.len != text.len() {
        return false;
    }
    let mut i = 0;
    while i < s.len {
        if bytes[s.at + i] != text[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `default` is a value of the type at `ty` (which [`check_type`] has passed).
const fn is_value(table: &[u8], ty: usize, default: Span) -> Option<bool> {
    let mut c = Cursor { bytes: table, at: ty };
    match c.byte() {
        Some(0) => Some(is_text(table, default, "on") || is_text(table, default, "off")),
        Some(1) => {
            let (Some(min), Some(max), Some(decimals)) = (c.int(), c.int(), c.byte()) else {
                return None;
            };
            match number(table, default, decimals) {
                Some(v) => Some(v >= min as i64 && v <= max as i64),
                None => Some(false),
            }
        }
        _ => {
            let Some(mut left) = c.varint() else { return None };
            while left > 0 {
                let Some(name) = c.text() else { return None };
                if same(table, name, default) {
                    return Some(true);
                }
                left -= 1;
            }
            Some(false)
        }
    }
}

/// Whether a host takes this table: the one rule, for the firmware that is compiled with it and for the
/// host that receives it.
pub const fn check(table: &[u8]) -> Result<(), Flaw> {
    if table.len() > MAX_TABLE {
        return Err(Flaw::TooLong);
    }
    let mut c = Cursor { bytes: table, at: 0 };
    let name = form!(c.text());
    if !is_word(table, name, MAX_KIND_NAME) {
        return Err(Flaw::KindName);
    }
    if form!(c.byte()) > Class::Listening as u8 || form!(c.byte()) > 1 {
        return Err(Flaw::Form);
    }
    let count = form!(c.varint()) as usize;
    if count > MAX_PROPS {
        return Err(Flaw::Props);
    }
    let mut ids = [0u8; MAX_PROPS];
    let mut names = [Span { at: 0, len: 0 }; MAX_PROPS];
    let mut n = 0;
    while n < count {
        let id = form!(c.byte());
        let name = form!(c.text());
        let ty = c.at;
        pass!(check_type(&mut c, id));
        let access = form!(c.byte());
        if access > Access::LocalParam as u8 {
            return Err(Flaw::Form);
        }
        let default = form!(c.text());
        let setting = access == Access::Param as u8 || access == Access::LocalParam as u8;
        if setting != form!(is_value(table, ty, default)) || (!setting && default.len > 0) {
            return Err(Flaw::Default { id });
        }
        let named = match slash(table, name) {
            None => is_word(table, name, MAX_WORD),
            Some(at) => {
                let member = Span {
                    at: name.at + at + 1,
                    len: name.len - at - 1,
                };
                access == Access::State as u8
                    && is_word(table, Span { at: name.at, len: at }, MAX_WORD)
                    && is_word(table, member, MAX_WORD)
            }
        };
        if !named {
            return Err(Flaw::Name { id });
        }
        let mut i = 0;
        while i < n {
            if ids[i] == id {
                return Err(Flaw::IdTwice { id });
            }
            if same(table, names[i], name) {
                return Err(Flaw::NameTwice { id });
            }
            if let Some(g) = group(table, names[i])
                && same(table, g, name)
            {
                return Err(Flaw::Group { id });
            }
            if let Some(g) = group(table, name)
                && same(table, g, names[i])
            {
                return Err(Flaw::Group { id: ids[i] });
            }
            i += 1;
        }
        ids[n] = id;
        names[n] = name;
        n += 1;
    }
    if c.at != table.len() {
        return Err(Flaw::Form);
    }
    Ok(())
}

const fn check_type(c: &mut Cursor<'_>, id: u8) -> Result<(), Flaw> {
    match form!(c.byte()) {
        0 => Ok(()),
        1 => {
            let (min, max) = (form!(c.int()), form!(c.int()));
            let decimals = form!(c.byte());
            let unit = form!(c.text());
            if min > max || decimals > MAX_DECIMALS {
                return Err(Flaw::Number { id });
            }
            if !is_printable(c.bytes, unit, MAX_UNIT) {
                return Err(Flaw::Unit { id });
            }
            Ok(())
        }
        2 => {
            let count = form!(c.varint()) as usize;
            if count == 0 || count > MAX_NAMES {
                return Err(Flaw::Names { id });
            }
            let mut names = [Span { at: 0, len: 0 }; MAX_NAMES];
            let mut n = 0;
            while n < count {
                let name = form!(c.text());
                if !is_word(c.bytes, name, MAX_WORD) {
                    return Err(Flaw::Names { id });
                }
                let mut i = 0;
                while i < n {
                    if same(c.bytes, names[i], name) {
                        return Err(Flaw::Names { id });
                    }
                    i += 1;
                }
                names[n] = name;
                n += 1;
            }
            Ok(())
        }
        _ => Err(Flaw::Form),
    }
}

// ---- read by a host ----------------------------------------------------------------------------

#[cfg(feature = "alloc")]
pub use host::{Description, PropDescription, Table, TypeDescription};

#[cfg(feature = "alloc")]
mod host {
    extern crate alloc;

    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec::Vec;

    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::props;

    /// What a table says, owned: as it is decoded, or made from another form of it (the bridge
    /// publishes tables as JSON).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
    pub struct Description {
        pub name: String,
        pub class: Class,
        pub time: bool,
        pub props: Vec<PropDescription>,
    }

    /// One property of a [`Description`], as [`Prop`].
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
    pub struct PropDescription {
        pub id: u8,
        pub name: String,
        pub ty: TypeDescription,
        pub access: Access,
        pub default: String,
    }

    /// A property's type in a [`Description`], as [`Type`].
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
    pub enum TypeDescription {
        Bool,
        Number {
            min: i32,
            max: i32,
            decimals: u8,
            unit: String,
        },
        Enum(Vec<String>),
    }

    impl Description {
        /// Read a table a node sent.
        pub fn decode(table: &[u8]) -> Result<Self, Flaw> {
            check(table)?;
            crate::from_bytes_exact(table).map_err(|_| Flaw::Form)
        }

        /// The table's bytes, as the node has them.
        pub fn encode(&self) -> Result<Vec<u8>, Flaw> {
            let table = postcard::to_allocvec(self).map_err(|_| Flaw::Form)?;
            check(&table)?;
            Ok(table)
        }
    }

    /// A table a host knows: the one way it names, reads and checks a node's values.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Table {
        pub fingerprint: u32,
        /// The kind's name ([`Kind::name`]).
        pub name: &'static str,
        pub class: Class,
        pub time: bool,
        /// Every property of the kind, [`COMMON`] first.
        pub props: &'static [Prop],
        /// What the node has: [`fingerprint`] is theirs.
        pub bytes: &'static [u8],
    }

    impl Table {
        /// What every value read by this table carries ([`mark`]).
        pub fn mark(&self) -> u16 {
            mark(self.fingerprint)
        }

        /// The tables of the standard apps ([`KINDS`](props::KINDS), in its order).
        pub fn standard() -> &'static [Table] {
            &STANDARD
        }

        /// The standard app called `name`.
        pub fn standard_named(name: &str) -> Option<&'static Table> {
            STANDARD.iter().find(|t| t.name == name)
        }

        /// Take a table a node sent. It is kept for the life of the process (a [`Prop`] is used all
        /// over the host by reference), so whoever takes tables from nodes bounds their number.
        pub fn learn(table: &[u8]) -> Result<&'static Table, Flaw> {
            let d = Description::decode(table)?;
            let text = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
            let props: Vec<Prop> = d
                .props
                .into_iter()
                .map(|p| Prop {
                    id: p.id,
                    name: text(p.name),
                    ty: match p.ty {
                        TypeDescription::Bool => Type::Bool,
                        TypeDescription::Number {
                            min,
                            max,
                            decimals,
                            unit,
                        } => Type::Number {
                            min,
                            max,
                            decimals,
                            unit: text(unit),
                        },
                        TypeDescription::Enum(names) => {
                            let names: Vec<&'static str> = names.into_iter().map(text).collect();
                            Type::Enum(Box::leak(names.into_boxed_slice()))
                        }
                    },
                    access: p.access,
                    default: text(p.default),
                })
                .collect();
            Ok(Box::leak(Box::new(Table {
                fingerprint: fingerprint(table),
                name: text(d.name),
                class: d.class,
                time: d.time,
                props: Box::leak(props.into_boxed_slice()),
                bytes: Box::leak(Box::<[u8]>::from(table)),
            })))
        }

        /// The property `id`.
        pub fn prop(&self, id: u8) -> Option<&'static Prop> {
            self.props.iter().find(|p| p.id == id)
        }

        /// The property called `name`.
        pub fn prop_named(&self, name: &str) -> Option<&'static Prop> {
            self.props.iter().find(|p| p.name == name)
        }

        /// What the table says, owned.
        pub fn describe(&self) -> Description {
            Description {
                name: self.name.into(),
                class: self.class,
                time: self.time,
                props: self
                    .props
                    .iter()
                    .map(|p| PropDescription {
                        id: p.id,
                        name: p.name.into(),
                        ty: match p.ty {
                            Type::Bool => TypeDescription::Bool,
                            Type::Number {
                                min,
                                max,
                                decimals,
                                unit,
                            } => TypeDescription::Number {
                                min,
                                max,
                                decimals,
                                unit: unit.into(),
                            },
                            Type::Enum(names) => {
                                TypeDescription::Enum(names.iter().map(|n| (*n).into()).collect())
                            }
                        },
                        access: p.access,
                        default: p.default.into(),
                    })
                    .collect(),
            }
        }
    }

    const fn all_props<const N: usize>(kind: &Kind) -> [Prop; N] {
        assert!(N == COMMON.len() + kind.props.len());
        let mut out = [COMMON[0]; N];
        let mut i = 0;
        while i < N {
            out[i] = if i < COMMON.len() {
                COMMON[i]
            } else {
                kind.props[i - COMMON.len()]
            };
            i += 1;
        }
        out
    }

    macro_rules! standard {
        ($($kind:ident),+ $(,)?) => {
            [$({
                const KIND: Kind = props::$kind::KIND;
                static BYTES: [u8; table_len(&KIND)] = table(&KIND);
                static PROPS: [Prop; COMMON.len() + KIND.props.len()] = all_props(&KIND);
                Table {
                    fingerprint: fingerprint(&BYTES),
                    name: KIND.name,
                    class: KIND.class,
                    time: KIND.time,
                    props: &PROPS,
                    bytes: &BYTES,
                }
            }),+]
        };
    }

    /// (A test holds the list to [`KINDS`](props::KINDS).)
    static STANDARD: [Table; props::KINDS.len()] = standard!(button, climate, control, motion, thermostat);
}
