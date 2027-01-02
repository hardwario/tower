//! A user who presses, clicks and pastes anything, for the tests of the two screens (`console`, `gateway::tui`).
//! The numbers follow from the run's, so a run that fails fails again.

use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

pub(crate) struct RandomUser(u64);

impl RandomUser {
    pub(crate) fn new(run: u64) -> Self {
        Self((run + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    pub(crate) fn below(&mut self, n: u16) -> u16 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % u64::from(n)) as u16
    }

    pub(crate) fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[usize::from(self.below(of.len() as u16))]
    }

    pub(crate) fn key(&mut self) -> (KeyCode, KeyModifiers) {
        use KeyCode::{
            BackTab, Backspace, Delete, Down, End, Enter, Esc, Home, Left, PageDown, PageUp, Right, Tab, Up,
        };
        let code = match self.below(5) {
            // Not F9: it switches the mouse of the terminal the tests run in.
            0 => KeyCode::F(self.one(&[1, 2, 3, 4, 5, 6, 7, 8, 10, 11])),
            1 => KeyCode::Char(self.one(&['温', 'ž', '/', '?', ' ', '-', '.', '#'])),
            2 => KeyCode::Char(char::from(b'0' + self.below(75) as u8)),
            _ => self.one(&[
                Enter, Enter, Esc, Tab, BackTab, Up, Down, Left, Right, Home, End, PageUp, PageDown,
                Backspace, Delete,
            ]),
        };
        let none = KeyModifiers::NONE;
        (
            code,
            self.one(&[
                none,
                none,
                none,
                KeyModifiers::SHIFT,
                KeyModifiers::CONTROL,
                KeyModifiers::ALT,
            ]),
        )
    }

    /// Somewhere in `w` by `h`, or just outside.
    pub(crate) fn mouse(&mut self, w: u16, h: u16) -> MouseEvent {
        let (down, up) = (MouseEventKind::ScrollDown, MouseEventKind::ScrollUp);
        MouseEvent {
            kind: self.one(&[MouseEventKind::Down(MouseButton::Left), down, up]),
            column: self.below(w + 2),
            row: self.below(h + 2),
            modifiers: KeyModifiers::NONE,
        }
    }

    pub(crate) fn text(&mut self) -> &'static str {
        self.one(&[
            "",
            "21.5",
            "two\nlines\n",
            "温度温度",
            "\u{1b}[2J\t",
            "a name that is longer than any name may be",
        ])
    }
}
