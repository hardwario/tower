//! The colours of the two TUIs: TOWER Playground's own palette (`gui/src/app.css`), dark and
//! light, so the desktop app and the terminal look like one product.
//!
//! The TUIs paint their own background. A palette chosen for one background is unreadable on the
//! other, and a terminal does not say which it has, so the background is ours and every pair of
//! text and background is known (the contrast is a test below). A terminal without 24-bit colour
//! gets the nearest of the 256 indexed ones. With `NO_COLOR` set there is no colour at all
//! ([`PLAIN`]), which is why nothing is told by colour alone: the focused pane's title is a filled
//! chip (reversed there), the selected row has a mark, a node's state its own sign.

use std::sync::LazyLock;

use ratatui::style::{Color, Modifier, Style};

/// One palette. The names say what a colour is for, not what it looks like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Theme {
    /// Behind the panes.
    pub bg: Color,
    /// The header, the key bar and the dialogs.
    pub surface: Color,
    /// The selected row, a key cap, an input field.
    pub raised: Color,
    /// A pane's frame, and everything behind an open dialog.
    pub line: Color,
    pub text: Color,
    /// Second to the text: labels, titles of panes without the focus.
    pub soft: Color,
    /// Third: units, ages, hints, punctuation.
    pub muted: Color,
    /// The brand's red: the name in the header, the mark of the selected row.
    pub accent: Color,
    /// The text on `accent`.
    pub on_accent: Color,
    /// The focus.
    pub info: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    pub cyan: Color,
    pub violet: Color,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub(crate) const DARK: Theme = Theme {
    bg: rgb(0x121216),
    surface: rgb(0x1f1f27),
    raised: rgb(0x33333f),
    line: rgb(0x474754),
    text: rgb(0xececf1),
    soft: rgb(0xc0c0ca),
    muted: rgb(0x92929e),
    accent: rgb(0xe4002b),
    on_accent: rgb(0xffffff),
    info: rgb(0x6cabf0),
    good: rgb(0x46c55a),
    warn: rgb(0xfab219),
    bad: rgb(0xf07878),
    cyan: rgb(0x5cc8d7),
    violet: rgb(0xc09bf5),
};

pub(crate) const LIGHT: Theme = Theme {
    bg: rgb(0xfcfcfd),
    surface: rgb(0xececf0),
    raised: rgb(0xd9d9e2),
    line: rgb(0xb4b4be),
    text: rgb(0x252532),
    soft: rgb(0x474752),
    muted: rgb(0x62626c),
    accent: rgb(0xd80029),
    on_accent: rgb(0xffffff),
    info: rgb(0x1c5fb0),
    good: rgb(0x066f06),
    warn: rgb(0x835700),
    bad: rgb(0xb82a2a),
    cyan: rgb(0x0b6a78),
    violet: rgb(0x6c35b4),
};

/// `NO_COLOR`: the terminal's own two colours. Everything the palettes tell apart by a filled
/// background is reversed instead ([`Theme::chip`]).
pub(crate) const PLAIN: Theme = Theme {
    bg: Color::Reset,
    surface: Color::Reset,
    raised: Color::Reset,
    line: Color::Reset,
    text: Color::Reset,
    soft: Color::Reset,
    muted: Color::Reset,
    accent: Color::Reset,
    on_accent: Color::Reset,
    info: Color::Reset,
    good: Color::Reset,
    warn: Color::Reset,
    bad: Color::Reset,
    cyan: Color::Reset,
    violet: Color::Reset,
};

/// The names of a palette's colours, for the snapshot tests' legends.
#[cfg(test)]
impl Theme {
    pub(crate) fn name_of(&self, color: Color) -> Option<&'static str> {
        [
            (self.bg, "bg"),
            (self.surface, "surface"),
            (self.raised, "raised"),
            (self.line, "line"),
            (self.text, "text"),
            (self.soft, "soft"),
            (self.muted, "muted"),
            (self.accent, "accent"),
            (self.on_accent, "on-accent"),
            (self.info, "info"),
            (self.good, "good"),
            (self.warn, "warn"),
            (self.bad, "bad"),
            (self.cyan, "cyan"),
            (self.violet, "violet"),
        ]
        .into_iter()
        .find_map(|(c, name)| (c == color).then_some(name))
    }
}

impl Theme {
    fn map(self, f: impl Fn(Color) -> Color) -> Theme {
        Theme {
            bg: f(self.bg),
            surface: f(self.surface),
            raised: f(self.raised),
            line: f(self.line),
            text: f(self.text),
            soft: f(self.soft),
            muted: f(self.muted),
            accent: f(self.accent),
            on_accent: f(self.on_accent),
            info: f(self.info),
            good: f(self.good),
            warn: f(self.warn),
            bad: f(self.bad),
            cyan: f(self.cyan),
            violet: f(self.violet),
        }
    }

    /// The palette for this terminal, from its environment: `TOWER_THEME` (`dark` or `light`)
    /// decides; without it the background some terminals announce in `COLORFGBG` does; without
    /// that, dark. `COLORTERM` says whether the terminal takes 24-bit colours.
    fn pick(var: impl Fn(&str) -> Option<String>) -> Theme {
        // Any value but the empty one, as crossterm reads it (https://no-color.org). It leaves the
        // colours out itself, but resets the bold and the reversed text with each one it leaves out.
        if var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return PLAIN;
        }
        let light = match var("TOWER_THEME").as_deref() {
            Some("light") => true,
            Some("dark") => false,
            // `15;0`: the foreground and the background as indexed colours; 7 and 9 to 15 are
            // the light ones.
            _ => var("COLORFGBG")
                .and_then(|v| v.rsplit(';').next().and_then(|b| b.parse::<u8>().ok()))
                .is_some_and(|b| b == 7 || (9..=15).contains(&b)),
        };
        let theme = if light { LIGHT } else { DARK };
        let direct = var("COLORTERM").is_some_and(|v| v == "truecolor" || v == "24bit")
            // Windows Terminal takes 24-bit colours and sets only this.
            || var("WT_SESSION").is_some();
        if direct { theme } else { theme.map(indexed) }
    }

    pub(crate) fn text(&self) -> Style {
        Style::new().fg(self.text)
    }
    pub(crate) fn soft(&self) -> Style {
        Style::new().fg(self.soft)
    }
    pub(crate) fn muted(&self) -> Style {
        Style::new().fg(self.muted)
    }
    pub(crate) fn strong(&self) -> Style {
        Style::new().fg(self.text).add_modifier(Modifier::BOLD)
    }

    /// Without colours ([`PLAIN`]).
    fn plain(&self) -> bool {
        self.text == Color::Reset
    }

    /// Text on a background filled with `color`, to stand out: the focused title, a switch that is
    /// on, a warning in the header.
    pub(crate) fn chip(&self, color: Color) -> Style {
        self.filled(Style::new().bg(color).fg(self.bg).add_modifier(Modifier::BOLD))
    }

    /// The character under the cursor of a line being typed.
    pub(crate) fn cursor(&self) -> Style {
        self.filled(Style::new().fg(self.bg).bg(self.text))
    }

    /// `style`, whose background is what tells: reversed where there are no colours.
    pub(crate) fn filled(&self, style: Style) -> Style {
        if self.plain() {
            style.add_modifier(Modifier::REVERSED)
        } else {
            style
        }
    }

    /// What everything behind an open dialog becomes.
    pub(crate) fn behind(&self) -> Style {
        let style = Style::new()
            .fg(self.line)
            .bg(self.bg)
            .remove_modifier(Modifier::BOLD | Modifier::REVERSED);
        if self.plain() {
            style.add_modifier(Modifier::DIM)
        } else {
            style
        }
    }
}

/// The nearest of the 256 indexed colours: the 6x6x6 cube (16 to 231) or the grey ramp (232 to
/// 255). The first 16 are the user's own and not used.
fn indexed(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| (0..6).min_by_key(|&i| STEPS[i].abs_diff(v)).expect("six steps");
    let distance = |c: (u8, u8, u8)| {
        let d = |a: u8, b: u8| u32::from(a.abs_diff(b)).pow(2);
        d(c.0, r) + d(c.1, g) + d(c.2, b)
    };
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let cube = (STEPS[ri], STEPS[gi], STEPS[bi]);
    let level = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3).saturating_sub(3) / 10;
    let level = level.min(23) as u8;
    let grey = 8 + 10 * level;
    if distance((grey, grey, grey)) < distance(cube) {
        Color::Indexed(232 + level)
    } else {
        Color::Indexed((16 + 36 * ri + 6 * gi + bi) as u8)
    }
}

static THEME: LazyLock<Theme> = LazyLock::new(|| Theme::pick(|name| std::env::var(name).ok()));

/// The palette in use.
#[cfg(not(test))]
pub(crate) fn theme() -> &'static Theme {
    &THEME
}

#[cfg(test)]
thread_local! {
    /// The tests' palette: the dark one whatever the terminal they run in, or the one a test set.
    pub(crate) static TEST_THEME: std::cell::Cell<&'static Theme> = const { std::cell::Cell::new(&DARK) };
}

#[cfg(test)]
pub(crate) fn theme() -> &'static Theme {
    let _ = &THEME;
    TEST_THEME.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channels(c: Color) -> (u8, u8, u8) {
        match c {
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Indexed(i @ 16..=231) => {
                const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let i = usize::from(i - 16);
                (STEPS[i / 36], STEPS[i / 6 % 6], STEPS[i % 6])
            }
            Color::Indexed(i @ 232..) => {
                let v = 8 + 10 * (i - 232);
                (v, v, v)
            }
            other => panic!("{other:?} is not a palette colour"),
        }
    }

    /// The WCAG contrast ratio.
    fn contrast(a: Color, b: Color) -> f64 {
        let luminance = |c: Color| {
            let (r, g, b) = channels(c);
            let lin = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every text colour reads on every background it is drawn on, in both palettes and in what
    /// a 256-colour terminal makes of them.
    #[test]
    fn every_text_reads_on_its_background() {
        for (name, t) in [
            ("dark", DARK),
            ("light", LIGHT),
            ("dark/256", DARK.map(indexed)),
            ("light/256", LIGHT.map(indexed)),
        ] {
            let inks = [
                ("text", t.text),
                ("soft", t.soft),
                ("muted", t.muted),
                ("info", t.info),
                ("good", t.good),
                ("warn", t.warn),
                ("bad", t.bad),
                ("cyan", t.cyan),
                ("violet", t.violet),
            ];
            for (ink, color) in inks {
                for (ground, on, least) in [
                    ("bg", t.bg, 4.5),
                    ("surface", t.surface, 4.5),
                    ("raised", t.raised, 3.4),
                ] {
                    let c = contrast(color, on);
                    assert!(c >= least, "{name}: {ink} on {ground} is {c:.2}, under {least}");
                }
            }
            assert!(contrast(t.on_accent, t.accent) >= 4.5, "{name}: the brand chip");
            assert!(contrast(t.bg, t.info) >= 4.5, "{name}: the focused title's chip");
            assert!(contrast(t.bg, t.warn) >= 4.5, "{name}: a warning chip");
        }
    }

    #[test]
    fn the_environment_picks_the_palette() {
        let pick = |vars: &[(&str, &str)]| {
            Theme::pick(|name| {
                vars.iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| (*v).to_string())
            })
        };
        let direct = ("COLORTERM", "truecolor");
        assert_eq!(pick(&[direct]), DARK, "dark without a hint");
        assert_eq!(pick(&[direct, ("TOWER_THEME", "light")]), LIGHT);
        assert_eq!(
            pick(&[direct, ("COLORFGBG", "0;15")]),
            LIGHT,
            "a light terminal says so"
        );
        assert_eq!(pick(&[direct, ("COLORFGBG", "15;default;0")]), DARK);
        assert_eq!(
            pick(&[direct, ("COLORFGBG", "0;15"), ("TOWER_THEME", "dark")]),
            DARK,
            "TOWER_THEME decides"
        );
        assert_eq!(pick(&[]), DARK.map(indexed), "256 colours unless told otherwise");
        assert_eq!(pick(&[("WT_SESSION", "x")]), DARK);
        assert_eq!(pick(&[direct, ("NO_COLOR", "1")]), PLAIN);
        assert_eq!(pick(&[direct, ("NO_COLOR", "")]), DARK, "empty is not set");
    }
}
