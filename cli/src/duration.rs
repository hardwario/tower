//! Times on the command line: a number and its unit (`500ms`, `30s`, `2min`, `1h`). Without a unit a
//! number would mean seconds in one option and milliseconds in another.

use std::time::Duration;

/// What the options that take one call it in their help.
pub(crate) const NAME: &str = "TIME";

const UNITS: [(&str, u64); 5] = [
    ("ms", 1),
    ("s", 1000),
    ("min", 60_000),
    ("m", 60_000),
    ("h", 3_600_000),
];

/// `text` as an option's value.
pub(crate) fn parse(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let digits = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let (number, unit) = text.split_at(text.len() - digits.len());
    let unit = unit.trim_start();
    let number: u64 = number
        .parse()
        .map_err(|_| "a time is a number with its unit: 500ms, 30s, 2min, 1h".to_string())?;
    if unit.is_empty() {
        return Err(format!(
            "{number} of what? Write {number}s, {number}ms or {number}min"
        ));
    }
    UNITS
        .iter()
        .find(|(name, _)| *name == unit)
        .and_then(|(_, ms)| number.checked_mul(*ms))
        .map(Duration::from_millis)
        .ok_or_else(|| format!("no such unit: {unit} (ms, s, min, h)"))
}

/// [`parse`] for a time the gateway counts in whole seconds.
pub(crate) fn whole_seconds(text: &str) -> Result<u16, String> {
    let time = parse(text)?;
    if time.subsec_nanos() != 0 {
        return Err("whole seconds only".into());
    }
    u16::try_from(time.as_secs()).map_err(|_| format!("at most {} h", u16::MAX / 3600))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_has_a_unit() {
        for (text, ms) in [
            ("500ms", 500),
            ("30s", 30_000),
            ("0s", 0),
            ("2min", 120_000),
            ("2m", 120_000),
            (" 1 h ", 3_600_000),
        ] {
            assert_eq!(parse(text), Ok(Duration::from_millis(ms)), "{text}");
        }
        assert!(parse("30").unwrap_err().starts_with("30 of what?"));
        for text in ["", "s", "-3s", "1.5s", "3 days", "99999999999999999h"] {
            assert!(parse(text).is_err(), "{text}");
        }
        assert_eq!(whole_seconds("2min"), Ok(120));
        assert!(whole_seconds("1500ms").is_err());
        assert!(whole_seconds("19h").is_err());
    }
}
