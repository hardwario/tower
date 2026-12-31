//! Snapshots of the two TUIs (test only): a frame drawn into ratatui's `TestBackend`, written
//! out as text for `insta` to compare with the `.snap` file committed next to the TUI's source.
//!
//! A snapshot has three parts. The **screen**: the cells as a terminal shows them, row by row.
//! The **style map**: the same grid with one letter per cell for its colours and attributes
//! (`.` for an unstyled cell), so a chip that lost its highlight or a border that lost its focus
//! colour shows as a changed letter even though the text did not move. The **legend**: what each
//! letter stands for, in order of first appearance. Rows are right-trimmed (trailing blanks and
//! unstyled cells carry nothing), so the files stay clean under any editor.
//!
//! The snapshots are what the layout looked like when a human last approved it: the truncated
//! response pane, the missing margins and the unreadable zoom and pause chips were all found by
//! eye, after the fact. A change to them is reviewed like a change to the code:
//!
//! ```sh
//! cargo test -p tower-cli                       # a changed frame fails, and leaves <name>.snap.new
//! INSTA_UPDATE=always cargo test -p tower-cli   # accept every changed frame, then review `git diff`
//! ```

use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;

/// The letters of the style map, in order of first use.
const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// Draw one frame at `width` x `height` and write it out (module docs).
pub(crate) fn shoot(width: u16, height: u16, draw: impl FnOnce(&mut Frame)) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
    terminal.draw(draw).expect("the frame draws");
    let mut out = format!("{width}x{height}");
    out.push('\n');

    let buf = terminal.backend().buffer();
    let mut styles: Vec<(Color, Color, Modifier)> = Vec::new();
    let mut screen = String::new();
    let mut map = String::new();
    for y in 0..buf.area.height {
        let mut row = String::new();
        let mut row_map = String::new();
        // A wide glyph takes two columns: the cell after it holds nothing of its own.
        let mut covered = 0;
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            if covered > 0 {
                covered -= 1;
            } else {
                row.push_str(cell.symbol());
                covered = Line::raw(cell.symbol()).width().saturating_sub(1);
            }
            let style = (cell.fg, cell.bg, cell.modifier);
            if style == (Color::Reset, Color::Reset, Modifier::empty()) {
                row_map.push('.');
                continue;
            }
            let index = styles.iter().position(|s| *s == style).unwrap_or_else(|| {
                styles.push(style);
                styles.len() - 1
            });
            row_map.push(char::from(*LETTERS.get(index).expect("more styles than letters")));
        }
        screen.push_str(row.trim_end());
        screen.push('\n');
        map.push_str(row_map.trim_end_matches('.'));
        map.push('\n');
    }

    out.push_str("--- screen ---\n");
    out.push_str(&screen);
    out.push_str("--- styles ---\n");
    out.push_str(&map);
    out.push_str("--- legend ---\n");
    for (index, (fg, bg, modifier)) in styles.iter().enumerate() {
        out.push_str(&format!("{}:", char::from(LETTERS[index])));
        // The palette's colours by their names there, so a colour that is tuned changes the
        // theme and no snapshot.
        let name = |c: &Color| {
            crate::ui::theme()
                .name_of(*c)
                .map_or_else(|| format!("{c:?}"), Into::into)
        };
        if *fg != Color::Reset {
            out.push_str(&format!(" {}", name(fg)));
        }
        if *bg != Color::Reset {
            out.push_str(&format!(" on {}", name(bg)));
        }
        if !modifier.is_empty() {
            out.push_str(&format!(" {modifier:?}"));
        }
        out.push('\n');
    }
    out
}

/// The frame as an SVG picture, for the documentation: `docs/cli/img/*.svg` are written by the
/// `pictures` tests (see [`picture`]).
pub(crate) fn svg(width: u16, height: u16, draw: impl FnOnce(&mut Frame)) -> String {
    use std::fmt::Write;
    /// One cell, in the units of the picture.
    const CELL: (f64, f64) = (8.4, 18.0);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
    terminal.draw(draw).expect("the frame draws");
    let buf = terminal.backend().buffer();
    let theme = crate::ui::theme();
    let hex = |c: Color, unset: Color| match if c == Color::Reset { unset } else { c } {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        other => panic!("{other:?} is not of the palette"),
    };
    let (w, h) = (f64::from(width) * CELL.0, f64::from(height) * CELL.1);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w:.0} {h:.0}\" font-size=\"14\" \
         font-family=\"ui-monospace, 'SF Mono', Menlo, Consolas, 'DejaVu Sans Mono', monospace\">\n\
         <rect width=\"100%\" height=\"100%\" fill=\"{}\"/>\n",
        hex(theme.bg, theme.bg)
    );
    for y in 0..height {
        let top = f64::from(y) * CELL.1;
        // Cells of one style that follow each other are one rectangle and one text.
        let mut x = 0;
        while x < width {
            let style = |x: u16| {
                let c = &buf[(x, y)];
                let (fg, bg) = (hex(c.fg, theme.text), hex(c.bg, theme.bg));
                let swap = c.modifier.contains(Modifier::REVERSED);
                (if swap { (bg, fg) } else { (fg, bg) }, c.modifier)
            };
            let ((fg, bg), modifier) = style(x);
            let start = x;
            let mut text = String::new();
            while x < width && style(x) == ((fg.clone(), bg.clone()), modifier) {
                text.push_str(buf[(x, y)].symbol());
                x += 1;
            }
            let left = f64::from(start) * CELL.0;
            let long = f64::from(x - start) * CELL.0;
            if bg != hex(theme.bg, theme.bg) {
                let _ = writeln!(
                    out,
                    "<rect x=\"{left:.1}\" y=\"{top:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{bg}\"/>",
                    long + 0.3,
                    CELL.1 + 0.3
                );
            }
            if text.trim().is_empty() {
                continue;
            }
            let text = text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let bold = if modifier.contains(Modifier::BOLD) {
                " font-weight=\"bold\""
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "<text x=\"{left:.1}\" y=\"{:.1}\" fill=\"{fg}\"{bold} textLength=\"{long:.1}\" \
                 xml:space=\"preserve\">{text}</text>",
                top + 13.5
            );
        }
    }
    out.push_str("</svg>\n");
    out
}

/// Write a picture of a screen for the documentation, when asked to (`TOWER_PICTURES=1 cargo test
/// -p tower-cli pictures`, run from anywhere in the repository): the pictures show what the code
/// draws, but a changed screen fails its snapshot, not them.
pub(crate) fn picture(name: &str, (width, height): (u16, u16), draw: impl FnOnce(&mut Frame)) {
    let picture = svg(width, height, draw);
    if let Some(dir) = std::env::var_os("TOWER_PICTURES") {
        let dir = match dir.to_str() {
            Some("1") => std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/cli/img"),
            _ => dir.into(),
        };
        std::fs::create_dir_all(&dir).expect("the pictures' folder");
        std::fs::write(dir.join(format!("{name}.svg")), picture).expect("the picture is written");
    }
}
