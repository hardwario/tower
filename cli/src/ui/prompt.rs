//! The command line of both screens' shells (editing, the history, its search) and the lines of
//! what a shell said.

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tower_protocol::msg::ShellResult;

use super::theme::theme;
use crate::history::{History, Search, SearchStep};

/// Whether a key is a chord (with Ctrl or Alt) and not text.
///
/// AltGr is text, not a command. Windows reports it as Ctrl+Alt, so on CZ/DE/PL/... layouts
/// `@ { } [ ] \ | ~ €` all arrive with both modifiers set. AltGr yields a printable character that
/// is never a plain ASCII letter or digit (a real Ctrl+Alt+<key> chord reports the bare key), which
/// tells the two apart.
pub(super) fn is_chord(code: KeyCode, mods: KeyModifiers) -> bool {
    let altgr = mods.contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && matches!(code, KeyCode::Char(c) if !c.is_control() && !c.is_ascii_alphanumeric());
    mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) && !altgr
}

/// Whether a line asks for the end of a shell. The boards have no such command; it is the screen's
/// to answer.
pub(crate) fn is_goodbye(line: &str) -> bool {
    matches!(line, "exit" | "quit" | "logout")
}

/// What a key did to the [`Prompt`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// The line changed, or the cursor in it.
    Taken,
    /// Enter: run the line.
    Run,
    /// Not a key of the line: the screen's own.
    Other,
}

/// A line being typed. The cursor is a byte offset, always on a character's boundary.
pub(crate) struct Prompt {
    pub line: String,
    pub cursor: usize,
    /// The command history, shared by both screens and `tower shell` and kept across sessions
    /// (`crate::history`).
    pub history: History,
    /// Ctrl-R: the incremental history search in progress, if any (the prompt shows it).
    pub search: Option<Search>,
}

impl Prompt {
    pub(crate) fn new(history: History) -> Prompt {
        Prompt {
            line: String::new(),
            cursor: 0,
            history,
            search: None,
        }
    }

    /// The command was sent: it goes to the history, the line starts anew.
    pub(crate) fn sent(&mut self, command: &str) {
        self.history.push(command);
        self.line.clear();
        self.cursor = 0;
    }

    /// Replace what is between `start` and the cursor.
    pub(crate) fn replace(&mut self, start: usize, text: &str) {
        self.line.replace_range(start..self.cursor, text);
        self.cursor = start + text.len();
    }

    /// Put `text` in at the cursor (or into the search that runs), as if it were typed.
    pub(crate) fn paste(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c), KeyModifiers::NONE);
        }
    }

    pub(crate) fn key(&mut self, code: KeyCode, mods: KeyModifiers) -> Typed {
        let ctrl = is_chord(code, mods);
        if self.search.is_some() {
            return self.search_key(code, ctrl);
        }
        if ctrl {
            // The rest of the Ctrl chords are the screen's, or nobody's: never text.
            match code {
                KeyCode::Char('r') => self.search = Some(Search::new(&self.line, self.cursor)),
                KeyCode::Char('u') => {
                    self.history.stop_browsing();
                    self.replace(0, "");
                }
                KeyCode::Char('w') => {
                    self.history.stop_browsing();
                    let start = self.word_start();
                    self.replace(start, "");
                }
                KeyCode::Char('a') => self.cursor = 0,
                KeyCode::Char('e') => self.cursor = self.line.len(),
                _ => return Typed::Other,
            }
            return Typed::Taken;
        }
        match code {
            KeyCode::Char(c) => {
                self.history.stop_browsing();
                self.line.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            KeyCode::Backspace => {
                self.history.stop_browsing();
                self.replace(self.before(self.cursor), "");
            }
            KeyCode::Delete => {
                if self.cursor < self.line.len() {
                    self.history.stop_browsing();
                    self.line.remove(self.cursor);
                }
            }
            KeyCode::Left => self.cursor = self.before(self.cursor),
            KeyCode::Right => {
                self.cursor += self.line[self.cursor..].chars().next().map_or(0, char::len_utf8);
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.line.len(),
            KeyCode::Up => {
                if let Some(line) = self.history.up(&self.line) {
                    self.line = line.to_string();
                    self.cursor = self.line.len();
                }
            }
            KeyCode::Down => {
                if let Some(line) = self.history.down() {
                    self.line = line;
                    self.cursor = self.line.len();
                }
            }
            KeyCode::Enter => return Typed::Run,
            _ => return Typed::Other,
        }
        Typed::Taken
    }

    /// Ctrl-C: end the search, or else empty the line. Whether there was either.
    pub(crate) fn interrupt(&mut self) -> bool {
        if self.search.is_some() {
            self.key(KeyCode::Esc, KeyModifiers::NONE);
            return true;
        }
        let any = !self.line.is_empty();
        self.history.stop_browsing();
        self.line.clear();
        self.cursor = 0;
        any
    }

    /// Take the newest command run before that begins with the line. Whether there is one.
    pub(crate) fn complete(&mut self) -> bool {
        let Some(line) = self.history.starting(&self.line) else {
            return false;
        };
        self.take(line.to_string());
        true
    }

    /// Make `line` the line, the cursor at its end.
    pub(crate) fn take(&mut self, line: String) {
        self.line = line;
        self.cursor = self.line.len();
        self.history.stop_browsing();
    }

    /// A key while the history search runs (see [`Search::key`]).
    fn search_key(&mut self, code: KeyCode, ctrl: bool) -> Typed {
        let Some(mut search) = self.search.take() else {
            return Typed::Other;
        };
        let step = search.key(&self.history, code, ctrl);
        if step == SearchStep::Continue {
            self.search = Some(search);
            return Typed::Taken;
        }
        (self.line, self.cursor) = match step {
            SearchStep::Cancel => (search.original, search.original_cursor),
            _ => search.finish(&self.history),
        };
        self.history.stop_browsing();
        match step {
            SearchStep::Run => Typed::Run,
            SearchStep::Edit(Some(key)) => self.key(key, KeyModifiers::NONE),
            _ => Typed::Taken,
        }
    }

    /// The start of the character before `at`.
    fn before(&self, at: usize) -> usize {
        self.line[..at].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    /// The start of the word before the cursor, over the blanks between the two.
    fn word_start(&self) -> usize {
        let head = self.line[..self.cursor].trim_end();
        head.char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8())
    }

    /// The prompt as drawn: the line, coloured, with a block cursor on the character at the
    /// cursor (or after the line's end); `example` while it is empty. Without the focus there is
    /// no cursor. A line longer than `width` shows the part around the cursor.
    pub(crate) fn draw(&self, focused: bool, example: &str, width: u16) -> Line<'static> {
        let t = theme();
        if let Some(search) = &self.search {
            return Line::from(search.prompt(&self.history));
        }
        let sign = Style::new()
            .fg(if focused { t.info } else { t.muted })
            .add_modifier(Modifier::BOLD);
        let mut spans = vec![Span::styled("❯ ", sign)];
        let block = t.cursor();
        if self.line.is_empty() {
            if focused {
                spans.push(Span::styled(" ", block));
            }
            spans.push(Span::styled(example.to_string(), t.muted()));
            return Line::from(spans);
        }
        // One character at a time, each in its colour, so the cursor can lie on any of them.
        let mut chars: Vec<(char, Style)> = crate::highlight::command(&self.line)
            .iter()
            .flat_map(|s| s.content.chars().map(|c| (c, s.style)).collect::<Vec<_>>())
            .collect();
        chars.push((' ', Style::new()));
        let at = self.line[..self.cursor].chars().count();
        if focused {
            chars[at].1 = block;
        }
        let room = usize::from(width).saturating_sub(2).max(1);
        let first = if chars.len() <= room {
            0
        } else {
            (at + 1).saturating_sub(room).min(chars.len() - room)
        };
        for chunk in chars[first..].chunk_by(|a, b| a.1 == b.1) {
            spans.push(Span::styled(
                chunk.iter().map(|c| c.0).collect::<String>(),
                chunk[0].1,
            ));
        }
        Line::from(spans)
    }
}

/// One line of a shell's output.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ShellLine {
    /// The command, as it was sent.
    Sent(String),
    Text(String),
    /// It did not work, on the way to the device or on it: why, for a person.
    Trouble(String),
    /// The command ended with this result.
    Done(ShellResult),
}

impl ShellLine {
    pub(crate) fn draw(&self) -> Line<'static> {
        let t = theme();
        let bad = Style::new().fg(t.bad);
        match self {
            ShellLine::Sent(s) => {
                let mut spans = vec![Span::styled("❯ ", t.muted())];
                spans.extend(crate::highlight::command(s));
                Line::from(spans)
            }
            ShellLine::Text(s) => crate::highlight::response(s),
            ShellLine::Trouble(s) => Line::from(Span::styled(format!("✖ {s}"), bad)),
            ShellLine::Done(ShellResult::Ok) => Line::from(Span::styled("✓ done", Style::new().fg(t.good))),
            ShellLine::Done(r) => {
                let tag = tower_host::session::result_tag(*r);
                Line::from(Span::styled(format!("✖ {}", tag.trim_matches(['[', ']'])), bad))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(history: &[&str]) -> Prompt {
        Prompt::new(History::in_memory(
            history.iter().map(|s| (*s).to_string()).collect(),
        ))
    }

    fn press(p: &mut Prompt, code: KeyCode) -> Typed {
        p.key(code, KeyModifiers::NONE)
    }

    fn type_in(p: &mut Prompt, text: &str) {
        for c in text.chars() {
            assert_eq!(press(p, KeyCode::Char(c)), Typed::Taken);
        }
    }

    #[test]
    fn the_cursor_stays_on_character_boundaries() {
        let mut p = prompt(&[]);
        type_in(&mut p, "über→π");
        assert_eq!((p.line.as_str(), p.cursor), ("über→π", "über→π".len()));
        press(&mut p, KeyCode::Left);
        press(&mut p, KeyCode::Backspace);
        assert_eq!(p.line, "überπ");
        press(&mut p, KeyCode::Home);
        press(&mut p, KeyCode::Delete);
        press(&mut p, KeyCode::Backspace); // nothing before the cursor
        press(&mut p, KeyCode::Right);
        type_in(&mut p, "x");
        assert_eq!(p.line, "bxerπ");
        press(&mut p, KeyCode::End);
        press(&mut p, KeyCode::Delete); // nothing under it
        assert_eq!(p.cursor, p.line.len());
    }

    #[test]
    fn ctrl_keys_edit_the_line_and_are_never_text() {
        let mut p = prompt(&[]);
        let ctrl = |p: &mut Prompt, c| p.key(KeyCode::Char(c), KeyModifiers::CONTROL);
        type_in(&mut p, "system  rádio  ");
        ctrl(&mut p, 'w');
        assert_eq!(p.line, "system  ");
        ctrl(&mut p, 'w');
        assert_eq!((p.line.as_str(), p.cursor), ("", 0));
        ctrl(&mut p, 'w'); // on an empty line
        type_in(&mut p, "led on");
        ctrl(&mut p, 'a');
        type_in(&mut p, "x");
        ctrl(&mut p, 'u');
        assert_eq!((p.line.as_str(), p.cursor), ("led on", 0));
        ctrl(&mut p, 'e');
        assert_eq!(p.cursor, 6);
        assert_eq!(ctrl(&mut p, 'x'), Typed::Other);
        assert_eq!(p.line, "led on");
    }

    /// AltGr, which Windows reports as Ctrl+Alt, types its character; a chord with a letter does not.
    #[test]
    fn altgr_characters_are_typed() {
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let mut p = prompt(&[]);
        for c in ['@', '{', '[', '|', '\\', '~', '€'] {
            p.key(KeyCode::Char(c), altgr);
        }
        p.key(KeyCode::Char('}'), altgr | KeyModifiers::SHIFT);
        assert_eq!(p.line, "@{[|\\~€}");
        p.key(KeyCode::Char('u'), altgr);
        assert_eq!(p.line, "", "Ctrl+Alt+U is a chord");
    }

    /// Up recalls (the newest first, Down gives the line being typed back), Ctrl-R finds a
    /// command by its words, → takes it into the line, Esc gives back the line from before.
    #[test]
    fn the_history_and_its_search() {
        let mut p = prompt(&["export", "system status"]);
        type_in(&mut p, "/sy");
        press(&mut p, KeyCode::Up);
        assert_eq!(p.line, "system status");
        press(&mut p, KeyCode::Down);
        assert_eq!((p.line.as_str(), p.cursor), ("/sy", 3), "the draft is back");

        p.key(KeyCode::Char('r'), KeyModifiers::CONTROL);
        type_in(&mut p, "exp");
        let shown = p.draw(true, "", 60).to_string();
        assert!(
            shown.contains("search: exp") && shown.contains("export"),
            "{shown}"
        );
        assert_eq!(p.line, "/sy", "the line is untouched while searching");
        press(&mut p, KeyCode::Esc);
        assert_eq!((p.line.as_str(), p.cursor), ("/sy", 3));

        p.key(KeyCode::Char('r'), KeyModifiers::CONTROL);
        type_in(&mut p, "STATUS");
        press(&mut p, KeyCode::Left);
        assert_eq!(p.line, "system status", "taken into the line");
        assert_eq!(p.cursor, p.line.len() - 1, "and the Left applied");
        assert!(p.search.is_none());

        p.key(KeyCode::Char('r'), KeyModifiers::CONTROL);
        type_in(&mut p, "exp");
        assert_eq!(press(&mut p, KeyCode::Enter), Typed::Run);
        assert_eq!(p.line, "export");
    }

    #[test]
    fn a_line_is_completed_from_the_history() {
        let mut p = prompt(&["relay set on", "relay pulse", "led on"]);
        type_in(&mut p, "rel");
        press(&mut p, KeyCode::Home);
        assert!(p.complete());
        assert_eq!((p.line.as_str(), p.cursor), ("relay pulse", 11), "the newest");
        assert!(!p.complete(), "nothing longer");
        p.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
        type_in(&mut p, "relay s");
        assert!(p.complete());
        assert_eq!(p.line, "relay set on");
        type_in(&mut p, "x");
        assert!(!p.complete());
        assert_eq!(p.line, "relay set onx", "left as it was");
    }

    /// The cursor is a block on its character; a line longer than its row shows the part the
    /// cursor is in.
    #[test]
    fn a_long_line_shows_the_part_around_the_cursor() {
        let mut p = prompt(&[]);
        type_in(&mut p, "0123456789");
        let cursor = |line: &Line| {
            let on = |s: &&Span| s.style.bg == Some(theme().text);
            line.spans.iter().find(on).map(|s| s.content.to_string())
        };
        let whole = p.draw(true, "", 40);
        assert_eq!(
            (whole.to_string().as_str(), cursor(&whole)),
            ("❯ 0123456789 ", Some(" ".into()))
        );
        let end = p.draw(true, "", 7);
        assert_eq!(
            (end.to_string().as_str(), cursor(&end)),
            ("❯ 6789 ", Some(" ".into()))
        );
        press(&mut p, KeyCode::Home);
        let start = p.draw(true, "", 7);
        assert!(start.to_string().starts_with("❯ 01234"), "{start}");
        assert_eq!(cursor(&start), Some("0".into()));
        assert_eq!(cursor(&p.draw(false, "", 7)), None, "no cursor without the focus");
        p.sent("0123456789");
        assert_eq!(p.draw(false, "an example", 40).to_string(), "❯ an example");
    }

    #[test]
    fn a_result_is_told_by_name() {
        assert_eq!(ShellLine::Done(ShellResult::Ok).draw().to_string(), "✓ done");
        assert_eq!(
            ShellLine::Done(ShellResult::NotFound).draw().to_string(),
            "✖ not found"
        );
        assert_eq!(ShellLine::Sent("led on".into()).draw().to_string(), "❯ led on");
    }
}
