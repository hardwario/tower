//! A field in a dialog: a name or a number being typed.

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::text::{Line, Span};

use super::prompt::is_chord;
use super::theme::theme;

/// The text of a field. What it opens with is selected as a whole, as in any other program: the
/// first character typed replaces it (`60` and a typed `30` is 30, never 6030), an arrow key keeps
/// it to go on from its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Field {
    text: String,
    selected: bool,
}

impl Field {
    pub(crate) fn new(text: impl Into<String>) -> Field {
        let text = text.into();
        Field {
            selected: !text.is_empty(),
            text,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Whether the next character replaces the text.
    pub(crate) fn selected(&self) -> bool {
        self.selected
    }

    /// A key in the field, which takes at most `limit` bytes. What is no key of it does nothing.
    pub(crate) fn key(&mut self, code: KeyCode, mods: KeyModifiers, limit: usize) {
        if is_chord(code, mods) {
            if code == KeyCode::Char('u') {
                self.clear();
            }
            return;
        }
        match code {
            KeyCode::Char(c) if !c.is_control() => {
                if self.selected {
                    self.clear();
                }
                if self.text.len() + c.len_utf8() <= limit {
                    self.text.push(c);
                }
            }
            KeyCode::Backspace | KeyCode::Delete if self.selected => self.clear(),
            KeyCode::Backspace => {
                self.text.pop();
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End => self.selected = false,
            _ => {}
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.selected = false;
    }

    /// The field in a strip `width` wide: the cursor at the end of the text, or over all of it
    /// while it is selected.
    pub(crate) fn draw(&self, width: usize) -> Line<'static> {
        let t = theme();
        let strip = t.strong().bg(t.raised);
        let rest = |used: usize| Span::styled(" ".repeat(width.saturating_sub(used)), strip);
        let long = self.text.chars().count();
        if self.selected {
            return Line::from(vec![
                Span::styled(" ", strip),
                Span::styled(self.text.clone(), t.cursor()),
                rest(long + 1),
            ]);
        }
        Line::from(vec![
            Span::styled(format!(" {}", self.text), strip),
            Span::styled(" ", t.cursor()),
            rest(long + 2),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(f: &mut Field, code: KeyCode) {
        f.key(code, KeyModifiers::NONE, 8);
    }

    fn type_in(f: &mut Field, text: &str) {
        text.chars().for_each(|c| press(f, KeyCode::Char(c)));
    }

    #[test]
    fn typing_replaces_what_the_field_opened_with() {
        let mut f = Field::new("60");
        assert!(f.selected());
        type_in(&mut f, "30");
        assert_eq!((f.text(), f.selected()), ("30", false));
        // Kept with an arrow key, and gone on from its end.
        for keep in [KeyCode::Left, KeyCode::Right, KeyCode::Home, KeyCode::End] {
            let mut f = Field::new("60");
            press(&mut f, keep);
            type_in(&mut f, "0");
            assert_eq!(f.text(), "600");
            press(&mut f, KeyCode::Backspace);
            assert_eq!(f.text(), "60");
        }
        for erase in [KeyCode::Backspace, KeyCode::Delete] {
            let mut f = Field::new("60");
            press(&mut f, erase);
            assert_eq!((f.text(), f.selected()), ("", false));
        }
        assert!(!Field::new("").selected(), "nothing to replace");
    }

    #[test]
    fn chords_are_never_text_and_the_limit_is_in_bytes() {
        let mut f = Field::new("");
        type_in(&mut f, "páté 12345");
        assert_eq!(f.text(), "páté 1", "8 bytes");
        f.key(KeyCode::Char('x'), KeyModifiers::CONTROL, 8);
        assert_eq!(f.text(), "páté 1");
        f.key(KeyCode::Char('u'), KeyModifiers::CONTROL, 8);
        assert_eq!(f.text(), "", "Ctrl-U empties it, as in the shell");
        f.key(KeyCode::Char('@'), KeyModifiers::CONTROL | KeyModifiers::ALT, 8);
        assert_eq!(f.text(), "@", "AltGr");
    }

    /// The strip keeps its width, and the selection shows on every character of the text.
    #[test]
    fn it_draws_the_selection() {
        let (mut f, cursor) = (Field::new("60"), theme().cursor());
        let line = f.draw(10);
        assert_eq!(line.width(), 10);
        let on: String = line
            .spans
            .iter()
            .filter(|s| s.style == cursor)
            .map(|s| &*s.content)
            .collect();
        assert_eq!(on, "60");
        press(&mut f, KeyCode::End);
        let line = f.draw(10);
        assert_eq!((line.width(), line.to_string().trim_end()), (10, " 60"));
        let on: String = line
            .spans
            .iter()
            .filter(|s| s.style == cursor)
            .map(|s| &*s.content)
            .collect();
        assert_eq!(on, " ");
    }
}
