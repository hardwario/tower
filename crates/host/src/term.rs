//! Terminal-safe rendering of untrusted text on the plain (non-TUI) output paths.
//!
//! Everything a device or an MQTT peer hands us (log lines, event keys/values, Hello fields,
//! shell output, node names, retained topic payloads) is attacker-influenced text. Written
//! raw to stdout/stderr, an embedded ESC/CSI/OSC sequence is *executed* by the user's terminal:
//! it can rewrite the window title, emit OSC 52 clipboard writes, plant hyperlinks, move the
//! cursor to overwrite earlier lines, or fake a `[tower]` status line with a bare `\r`. The TUI
//! is immune (ratatui drops control chars when it fills its buffer); this module is the single
//! choke point for every other path, so the two can't drift.

use std::borrow::Cow;
use std::fmt::Write as _;

/// Does `c` need escaping? C0 controls (incl. ESC, CR, BEL) except `\n`/`\t`, DEL, the C1 block
/// (U+0080-U+009F; 0x9B is a single-byte CSI on terminals that honour 8-bit controls), and the
/// bidi embedding/override/isolate controls that can visually reorder a line ("Trojan Source").
fn needs_escape(c: char) -> bool {
    match c {
        '\n' | '\t' => false,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => true,
        c => c.is_control(),
    }
}

/// `s` with every dangerous character replaced by a visible escape (`\x1b`, `\u{9b}`, …).
/// Borrows when nothing needed escaping: the common case costs one scan, no allocation.
pub fn sanitize(s: &str) -> Cow<'_, str> {
    if !s.chars().any(needs_escape) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if !needs_escape(c) {
            out.push(c);
        } else if (c as u32) < 0x80 {
            let _ = write!(out, "\\x{:02x}", c as u32);
        } else {
            let _ = write!(out, "\\u{{{:x}}}", c as u32);
        }
    }
    Cow::Owned(out)
}

/// [`sanitize`] for single-line fields (names, ids, keys): a newline or tab is escaped too, so
/// a value can't break out of its column or forge an extra output line.
pub fn sanitize_line(s: &str) -> Cow<'_, str> {
    if !s.chars().any(|c| c == '\n' || c == '\t' || needs_escape(c)) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push_str(&sanitize(c.encode_utf8(&mut [0; 4]))),
        }
    }
    Cow::Owned(out)
}

/// Free-form multi-line device text (`print!` output, shell responses) made terminal-safe. The
/// firmware ends lines with CRLF (its `println!` and shell output are terminal-friendly), so a CR
/// that closes a line is folded into the LF first; only a *bare* CR (the one that can rewind
/// the cursor and overprint an earlier line) is left for [`sanitize`] to escape.
pub fn device_text(s: &str) -> Cow<'_, str> {
    if s.contains("\r\n") {
        Cow::Owned(sanitize(&s.replace("\r\n", "\n")).into_owned())
    } else {
        sanitize(s)
    }
}

/// An error and its causes on one line, as `{e:#}` prints them, without a cause the line already
/// ends with: some libraries' errors name their cause in their own text and give it as the source
/// too ("I/O error: no such file: no such file").
pub fn error_line(e: &anyhow::Error) -> String {
    let mut out = String::new();
    for cause in e.chain() {
        let text = cause.to_string();
        if out.is_empty() {
            out = text;
        } else if !out.ends_with(&text) {
            let _ = write!(out, ": {text}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_names_each_cause_once() {
        use anyhow::Context as _;
        /// Its text ends with its source's, as a `#[error("I/O error: {0}")]` with `#[from]` has it.
        #[derive(Debug)]
        struct Wrapped(std::io::Error);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "I/O error: {}", self.0)
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let wrapped = anyhow::Error::from(Wrapped(std::io::Error::other("no such file")));
        assert_eq!(format!("{wrapped:#}"), "I/O error: no such file: no such file");
        assert_eq!(error_line(&wrapped), "I/O error: no such file");
        let chain = Err::<(), _>(std::io::Error::other("busy"))
            .context("opening the port")
            .unwrap_err();
        assert_eq!(error_line(&chain), "opening the port: busy");
        assert_eq!(error_line(&anyhow::anyhow!("one")), "one");
    }

    #[test]
    fn plain_text_borrows() {
        assert!(matches!(sanitize("temp=21.5 °C ✓"), Cow::Borrowed(_)));
        assert!(matches!(sanitize("a\tb\nc"), Cow::Borrowed(_)));
        assert!(matches!(sanitize_line("node-1"), Cow::Borrowed(_)));
    }

    #[test]
    fn escapes_terminal_controls() {
        // OSC 52 clipboard write, CSI cursor-up, bare CR, BEL, DEL, 8-bit CSI, RTL override.
        assert_eq!(sanitize("\x1b]52;c;aGk=\x07"), "\\x1b]52;c;aGk=\\x07");
        assert_eq!(sanitize("ok\x1b[1A\r[tower] fake"), "ok\\x1b[1A\\x0d[tower] fake");
        assert_eq!(sanitize("a\x7fb"), "a\\x7fb");
        assert_eq!(sanitize("a\u{9b}31mb"), "a\\u{9b}31mb");
        assert_eq!(sanitize("txt\u{202E}gpj.exe"), "txt\\u{202e}gpj.exe");
    }

    #[test]
    fn line_variant_also_escapes_newline_and_tab() {
        assert_eq!(sanitize_line("evil\n[tower] ok\t"), "evil\\n[tower] ok\\t");
        assert_eq!(sanitize_line("x\x1by"), "x\\x1by");
    }

    #[test]
    fn device_text_folds_crlf_but_escapes_bare_cr() {
        // The firmware's CRLF line endings are plain newlines, not an attack…
        assert_eq!(device_text("a: 1\r\nb: 2\r\n"), "a: 1\nb: 2\n");
        assert!(matches!(device_text("plain\n\tok"), Cow::Borrowed(_)));
        // …but a bare CR (overprint an earlier line) and an OSC title write are escaped.
        assert_eq!(device_text("ok\r[tower] fake\r\n"), "ok\\x0d[tower] fake\n");
        assert_eq!(device_text("\x1b]0;pwn\x07"), "\\x1b]0;pwn\\x07");
    }
}
