//! Shell command/response syntax highlighting, shared by the shell panes of `tower console` and
//! `tower gateway` so the two never drift. Pure `&str -> ratatui spans`, no state.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::theme;

/// A word of the command tree (a menu, a command or a setting name): lowercase letters,
/// digits and hyphens, starting with a letter.
fn is_word(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_lowercase())
        && w.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A `key=value` argument (both sides non-empty).
fn is_assignment(w: &str) -> bool {
    w.split_once('=')
        .is_some_and(|(k, v)| !k.is_empty() && !v.is_empty())
}

/// Highlight a shell command line: `system settings set addr=random` → the leading words
/// (the path into the tree) cyan, the last of them (the command) amber, `key=value`
/// violet/green, any other argument green.
pub(crate) fn command(line: &str) -> Vec<Span<'static>> {
    let words: Vec<&str> = line.split(' ').collect();
    let path_len = words.iter().take_while(|w| is_word(w)).count();
    let t = theme();
    let mut spans = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        if word.is_empty() {
            // a run of spaces
        } else if is_assignment(word) {
            let (k, v) = word.split_once('=').unwrap();
            spans.push(Span::styled(k.to_string(), Style::new().fg(t.violet)));
            spans.push(Span::styled("=".to_string(), Style::new().fg(t.muted)));
            spans.push(Span::styled(v.to_string(), Style::new().fg(t.good)));
        } else {
            let col = match i + 1 {
                n if n < path_len => t.cyan,
                n if n == path_len => t.warn,
                _ => t.good,
            };
            spans.push(Span::styled(word.to_string(), Style::new().fg(col)));
        }
    }
    spans
}

/// The command a line of `help` lists, as far as it is typed as it stands: `system settings set `
/// of `system settings set <name>=<value>`. `None` for a line that is none.
pub(crate) fn listed(line: &str) -> Option<&str> {
    let typed = line.split_once('<').map_or(line.trim_end(), |(typed, _)| typed);
    let mut words = typed.split_whitespace().peekable();
    (words.peek().is_some() && words.all(is_word)).then_some(typed)
}

/// Whether a response line reads as a command (an `export` line): a `key=value` argument
/// after nothing but tree words. The one line of `help` that has `<name>=<value>` is no command:
/// coloured among the plain ones it looks selected.
fn looks_like_command(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.iter().position(|w| is_assignment(w) && !w.starts_with('<')) {
        Some(at) => at > 0 && words[..at].iter().all(|w| is_word(w)),
        None => false,
    }
}

/// Highlight a shell-response line: command-syntax lines (`export` output) reuse [`command`];
/// `key: value` / `key = value` lines split into a violet key, dim separator, and green value;
/// anything else renders raw.
pub(crate) fn response(line: &str) -> Line<'static> {
    let t = theme();
    let l = line;
    if looks_like_command(l) {
        return Line::from(command(l));
    }
    if l.starts_with('>') {
        // The local echo of the command the user sent.
        let mut spans = vec![Span::styled("> ".to_string(), Style::new().fg(t.muted))];
        spans.extend(command(l.trim_start_matches("> ")));
        return Line::from(spans);
    }
    for sep in [" = ", ": "] {
        if let Some((k, v)) = l.split_once(sep) {
            // Only treat it as key/value when the key looks like one (single-ish word).
            if !k.is_empty() && k.len() <= 24 && !k.contains("  ") {
                return Line::from(vec![
                    Span::styled(k.to_string(), Style::new().fg(t.violet)),
                    Span::styled(sep.to_string(), Style::new().fg(t.muted)),
                    Span::styled(v.to_string(), Style::new().fg(t.good)),
                ]);
            }
        }
    }
    Line::from(Span::styled(line.to_string(), t.text()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    /// The color of each non-space span of `line` as `command` paints it.
    fn colors(line: &str) -> Vec<(String, Option<Color>)> {
        command(line)
            .into_iter()
            .filter(|s| !s.content.trim().is_empty())
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect()
    }

    #[test]
    fn command_paints_path_command_and_arguments() {
        let joined: String = command("system settings set addr=random")
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(
            joined, "system settings set addr=random",
            "text survives verbatim"
        );
        let c = |s: &str, col| (s.to_string(), Some(col));
        assert_eq!(
            colors("system settings set addr=random"),
            [
                c("system", theme().cyan),
                c("settings", theme().cyan),
                c("set", theme().warn),
                c("addr", theme().violet),
                c("=", theme().muted),
                c("random", theme().good)
            ]
        );
        assert_eq!(
            colors("button simulate 1500"),
            [
                c("button", theme().cyan),
                c("simulate", theme().warn),
                c("1500", theme().good)
            ]
        );
        assert_eq!(colors("export"), [c("export", theme().warn)]);
    }

    /// `export` output reads as commands; prose and `key: value` lines don't.
    #[test]
    fn the_lines_of_help_are_commands() {
        for (line, typed) in [
            ("system resource print", Some("system resource print")),
            ("system settings set <name>=<value>", Some("system settings set ")),
            ("export\r", Some("export")),
            ("system settings set led=on", None),
            ("temperature 21.5", None),
            ("<name>", None),
            ("", None),
        ] {
            assert_eq!(listed(line), typed, "{line}");
        }
    }

    #[test]
    fn response_spots_command_lines() {
        assert!(looks_like_command("system settings set identity=tower"));
        assert!(!looks_like_command("system settings set <name>=<value>"));
        assert!(!looks_like_command("rebooting"));
        assert!(!looks_like_command("therm-period = 60"));
        assert!(!looks_like_command("uid: 01473930-36353931-00340027"));
        assert!(!looks_like_command("x=1"), "a bare assignment is no command");
    }

    #[test]
    fn response_splits_key_value_and_passes_raw() {
        let kv = response("therm-period = 60");
        let txt: String = kv.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(txt, "therm-period = 60");
        assert!(kv.spans.len() >= 3, "key / sep / value");
        // A plain line with no separator survives verbatim as one raw span.
        let raw = response("just some text");
        let txt: String = raw.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(txt, "just some text");
    }
}
