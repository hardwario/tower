//! The property tables as a node sends them (`src/table.rs`): the bytes a firmware makes at compile time
//! are what postcard makes of the same values, a host reads them back whole, and what no table may say is
//! refused, whichever byte of it is wrong.

use tower_protocol::props::*;
use tower_protocol::table::*;

/// The firmware's own encoder (a const fn) against postcard, for every standard app; the host's list of
/// them is the firmware's, in its order; and a table read from its bytes is the same table.
#[test]
fn the_tables_of_the_standard_apps() {
    assert_eq!(Table::standard().len(), KINDS.len());
    for (kind, t) in KINDS.iter().zip(Table::standard()) {
        let props: Vec<Prop> = kind.all().copied().collect();
        let form: TableForm<'_> = (kind.name, kind.class, kind.time, &props);
        assert_eq!(t.bytes, postcard::to_allocvec(&form).unwrap(), "{}", kind.name);
        assert_eq!((t.name, t.class, t.time), (kind.name, kind.class, kind.time));
        assert_eq!(t.props, props);
        assert_eq!(t.bytes.len(), table_len(kind));
        assert_eq!(t.fingerprint, fingerprint(t.bytes));
        assert_eq!(check(t.bytes), Ok(()));

        let learned = Table::learn(t.bytes).unwrap();
        assert_eq!(learned, t);
        assert_eq!(t.describe().encode().unwrap(), t.bytes);
        assert_eq!(Description::decode(t.bytes).unwrap(), t.describe());
        assert_eq!(Table::standard_named(kind.name), Some(t));
        for p in kind.all() {
            assert_eq!(t.prop(p.id), Some(p));
            assert_eq!(t.prop_named(p.name), Some(p));
        }
        // What a host asks a node for, once per firmware: 5 to 13 uplinks.
        let uplinks = t.bytes.len().div_ceil(tower_protocol::radio::RADIO_TABLE_CHUNK);
        assert!((5..=13).contains(&uplinks), "{}: {} B", kind.name, t.bytes.len());
    }
    assert_eq!(Table::standard_named("gateway"), None);
}

/// Two apps have two fingerprints, and none has the one that stands for no table.
#[test]
fn a_fingerprint_names_one_table() {
    let mut seen: Vec<u32> = Table::standard().iter().map(|t| t.fingerprint).collect();
    assert!(!seen.contains(&NO_TABLE));
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), KINDS.len());
    // Four bytes whose CRC-32 is 0: a table could have it, and its fingerprint is another.
    assert_eq!(tower_protocol::crc::crc32_ieee(&[0x9D, 0x0A, 0xD9, 0x6D]), 0);
    assert_eq!(fingerprint(&[0x9D, 0x0A, 0xD9, 0x6D]), 1);
}

fn prop(id: u8, name: &str, ty: TypeDescription, access: Access) -> PropDescription {
    PropDescription {
        id,
        name: name.into(),
        ty,
        access,
    }
}

fn number(min: i32, max: i32, decimals: u8, unit: &str) -> TypeDescription {
    TypeDescription::Number {
        min,
        max,
        decimals,
        unit: unit.into(),
    }
}

fn names(names: &[&str]) -> TypeDescription {
    TypeDescription::Enum(names.iter().map(|n| n.to_string()).collect())
}

fn weather(props: Vec<PropDescription>) -> Description {
    Description {
        name: "weather-2".into(),
        class: Class::Listening,
        time: true,
        props,
    }
}

/// An app no host was built with.
#[test]
fn an_app_of_ones_own() {
    let d = weather(vec![
        prop(
            0,
            "temperature/system",
            number(-4000, 12500, 2, "°C"),
            Access::State,
        ),
        prop(16, "wind", number(0, 600, 1, "m/s"), Access::State),
        prop(
            200,
            "valve",
            names(&["closed", "half-open", "open"]),
            Access::Control,
        ),
        prop(17, "gust", number(i32::MIN, i32::MAX, 0, ""), Access::Event),
        prop(18, "mast", TypeDescription::Bool, Access::Setting { default: 1 }),
        prop(19, "lamp", TypeDescription::Color, Access::Control),
    ]);
    let bytes = d.encode().unwrap();
    let t = Table::learn(&bytes).unwrap();
    assert_eq!(t.fingerprint, fingerprint(&bytes));
    assert_eq!((t.name, t.class, t.time), ("weather-2", Class::Listening, true));
    assert_eq!(t.prop(16).unwrap().ty.display(123).to_string(), "12.3");
    assert_eq!(t.prop_named("valve").unwrap().ty.parse("half-open"), Some(1));
    assert_eq!(
        t.prop_named("gust").unwrap().ty.parse("-2147483648"),
        Some(i32::MIN)
    );
    assert_eq!(t.describe(), d);
    // No properties at all is a table, too.
    assert!(Table::learn(&weather(vec![]).encode().unwrap()).is_ok());
}

/// What no table may say, one thing wrong at a time.
#[test]
fn what_a_host_refuses() {
    let state = |id, name: &str| prop(id, name, TypeDescription::Bool, Access::State);
    let control = |id, name: &str| prop(id, name, TypeDescription::Bool, Access::Control);
    let typed = |ty| prop(20, "x", ty, Access::State);
    let many = |n: u8| (0..n).map(|i| state(i, &format!("p{i}"))).collect::<Vec<_>>();
    let long = "w".repeat(MAX_WORD + 1);
    for (props, flaw) in [
        (many(MAX_PROPS as u8 + 1), Flaw::Props),
        (vec![state(5, "a"), state(5, "b")], Flaw::IdTwice { id: 5 }),
        (vec![state(5, "a"), state(6, "a")], Flaw::NameTwice { id: 6 }),
        (vec![state(5, "")], Flaw::Name { id: 5 }),
        (vec![state(5, "Wind")], Flaw::Name { id: 5 }),
        (vec![state(5, "wind speed")], Flaw::Name { id: 5 }),
        (vec![state(5, "wind-")], Flaw::Name { id: 5 }),
        (vec![state(5, "-wind")], Flaw::Name { id: 5 }),
        (vec![state(5, "wind--x")], Flaw::Name { id: 5 }),
        (vec![state(5, "+")], Flaw::Name { id: 5 }),
        (vec![state(5, "#")], Flaw::Name { id: 5 }),
        (vec![state(5, "v\u{ed}tr")], Flaw::Name { id: 5 }),
        (vec![state(5, &long)], Flaw::Name { id: 5 }),
        (vec![state(5, "a/")], Flaw::Name { id: 5 }),
        (vec![state(5, "/a")], Flaw::Name { id: 5 }),
        (vec![state(5, "a/b/c")], Flaw::Name { id: 5 }),
        (vec![control(5, "a/b")], Flaw::Name { id: 5 }),
        (vec![state(5, "a/b"), state(6, "a")], Flaw::Group { id: 6 }),
        (vec![state(5, "a"), state(6, "a/b")], Flaw::Group { id: 5 }),
        (vec![typed(number(2, 1, 0, ""))], Flaw::Number { id: 20 }),
        (vec![typed(number(0, 1, 10, ""))], Flaw::Number { id: 20 }),
        (
            vec![typed(number(0, 1, 0, "1234567890123"))],
            Flaw::Unit { id: 20 },
        ),
        (vec![typed(number(0, 1, 0, "m\n"))], Flaw::Unit { id: 20 }),
        (vec![typed(number(0, 1, 0, "\u{1b}[2J"))], Flaw::Unit { id: 20 }),
        (vec![typed(number(0, 1, 0, "\u{9b}2J"))], Flaw::Unit { id: 20 }),
        (vec![typed(number(0, 1, 0, "\u{202e}C"))], Flaw::Unit { id: 20 }),
        (vec![typed(number(0, 1, 0, "\u{2066}C"))], Flaw::Unit { id: 20 }),
        (vec![typed(names(&[]))], Flaw::Names { id: 20 }),
        (vec![typed(names(&["on", "off", "on"]))], Flaw::Names { id: 20 }),
        (vec![typed(names(&["on", ""]))], Flaw::Names { id: 20 }),
        (vec![typed(names(&["very high"]))], Flaw::Names { id: 20 }),
    ] {
        let d = weather(props);
        assert_eq!(d.encode(), Err(flaw), "{d:?}");
    }
    let named = |name: &str| Description {
        name: name.into(),
        ..weather(vec![])
    };
    for name in ["", "Weather", "a/b", "seventeen-letters", "a+"] {
        assert_eq!(named(name).encode(), Err(Flaw::KindName), "{name:?}");
    }
    assert!(named("sixteen-letters-").encode().is_err());
    assert!(named("sixteen-letters1").encode().is_ok());
    // Every refusal is a sentence that names the property.
    assert_eq!(
        Flaw::Group { id: 6 }.to_string(),
        "property 6: a property has the name of a group"
    );
    assert!(check(&vec![0; MAX_TABLE + 1]) == Err(Flaw::TooLong));
}

/// A setting's default is a value of its type.
#[test]
fn a_setting_has_a_default_of_its_type() {
    let flag = || TypeDescription::Bool;
    let level = || names(&["low", "high"]);
    let tenths = || number(-40, 400, 1, "");
    let whole = || number(i32::MIN, i32::MAX, 0, "");
    for (ty, default, good) in [
        (flag(), 0, true),
        (flag(), 1, true),
        (flag(), 2, false),
        (flag(), -1, false),
        (level(), 0, true),
        (level(), 1, true),
        (level(), 2, false),
        (level(), -1, false),
        (tenths(), -40, true),
        (tenths(), 400, true),
        (tenths(), -41, false),
        (tenths(), 401, false),
        (whole(), i32::MIN, true),
        (whole(), i32::MAX, true),
        (TypeDescription::Color, 0xFF_FFFF, true),
        (TypeDescription::Color, 0x100_0000, false),
        (TypeDescription::Color, -1, false),
    ] {
        for access in [Access::Setting { default }, Access::LocalSetting { default }] {
            let d = weather(vec![prop(7, "a", ty.clone(), access)]);
            let expected = if good {
                Ok(())
            } else {
                Err(Flaw::Default { id: 7 })
            };
            assert_eq!(d.encode().map(|_| ()), expected, "{d:?}");
            if good {
                // The one rule at compile time and on reception is the type's own.
                let t = Table::learn(&d.encode().unwrap()).unwrap();
                assert!(t.props[0].ty.accepts(default));
            }
        }
    }
}

/// The bytes of a table cut short, with a tail, or with any one bit changed: refused, or another table,
/// which then has another fingerprint. Nothing panics, and there is one encoding of what a table says.
#[test]
fn damaged_bytes() {
    for t in Table::standard() {
        for n in 0..t.bytes.len() {
            assert!(check(&t.bytes[..n]).is_err(), "{} cut to {n}", t.name);
        }
        let mut tail = t.bytes.to_vec();
        tail.push(0);
        assert_eq!(check(&tail), Err(Flaw::Form));
        for bit in 0..t.bytes.len() * 8 {
            let mut bytes = t.bytes.to_vec();
            bytes[bit / 8] ^= 1 << (bit % 8);
            assert_ne!(fingerprint(&bytes), t.fingerprint);
            if check(&bytes).is_ok() {
                let d = Description::decode(&bytes).unwrap();
                assert_eq!(d.encode().unwrap(), bytes, "{} bit {bit}", t.name);
            }
        }
    }
    // A count that is not in its shortest form.
    assert_eq!(check(&[1, b'a', 0, 0, 0]), Ok(()));
    assert_eq!(check(&[1, b'a', 0, 0, 0x80, 0]), Err(Flaw::Form));
    assert_eq!(
        check(&[1, b'a', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0x1F]),
        Err(Flaw::Form)
    );
    assert_eq!(
        check(&[1, b'a', 2, 0, 0]),
        Err(Flaw::Form),
        "a class there is not"
    );
    assert_eq!(check(&[1, b'a', 0, 2, 0]), Err(Flaw::Form), "a flag there is not");
}
