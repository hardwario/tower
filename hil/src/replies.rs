//! What the tests read out of the shell's replies. Every state the firmware shows (`system status`,
//! `system stack status`, `system settings get`, `node status`, `climate status`, ...) is lines of
//! `name: value`, so one reader does for all of them.

/// The value on the line `name: value` of `reply`.
pub fn value<'a>(reply: &'a str, name: &str) -> Option<&'a str> {
    reply
        .lines()
        .find_map(|line| Some(line.strip_prefix(name)?.strip_prefix(": ")?.trim_end()))
}

/// The number a value starts with: `36.2` of `humidity: 36.2 %`.
pub fn number(reply: &str, name: &str) -> Option<f64> {
    value(reply, name)?.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_read_by_the_names_of_its_lines() {
        let stack =
            "total: 9216 B (RAM bottom, flip-link)\nused: 7480 B at the most (81.1 %)\nfree: 1736 B then\n";
        assert_eq!(number(stack, "used"), Some(7480.0));
        assert_eq!(value(stack, "free"), Some("1736 B then"));
        // A name is a whole one, and a value is not invented.
        assert_eq!(value(stack, "us"), None);
        assert_eq!(number("co2: not installed\n", "co2"), None);
        let setting = "heartbeat: 900\nrange: 60..=86400\ndefault: 900\n";
        assert_eq!(value(setting, "heartbeat"), Some("900"));
    }
}
