//! What the two TUIs share: the palette ([`theme`]), the scrolled feeds ([`feed`]) and the parts
//! of a screen, so `tower console` and `tower gateway` look and behave alike.
//!
//! The rules both follow:
//!
//! - The **key bar** at the bottom shows the keys that work where the focus is, as buttons a
//!   click presses; `?` (F1 while typing) lists every key.
//! - A pane's title carries its **number**: that key goes to it. Tab walks through them, but
//!   completes a command that is begun.
//! - Letters are commands everywhere but in a line being typed; what must work there too has a
//!   function key as well.
//! - A thing done is confirmed by a **notice** above the key bar, a thing that cannot be undone
//!   is asked about in a **dialog**.

mod feed;
mod field;
mod prompt;
mod theme;

use std::io::IsTerminal as _;
use std::mem::{Discriminant, discriminant};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, ensure};
use ratatui::crossterm::event::{self, KeyCode, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

pub(crate) use feed::Feed;
pub(crate) use field::Field;
pub(crate) use prompt::{Prompt, ShellLine, Typed, is_goodbye};
pub(crate) use theme::theme;

/// Take the terminal: the screen, the keys, the mouse, a paste as one piece ([`leave`] gives it
/// back). A crash gives it back too, before it prints: a shell left with the mouse reporting on
/// gets a line of codes with every move.
pub(crate) fn enter() -> Result<DefaultTerminal> {
    // Checked first, so that no escape code ends up in a file.
    ensure!(std::io::stdout().is_terminal(), "this screen needs a terminal");
    // Runs after ratatui's own hook, which `try_init` sets over this one.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        release();
        hook(info);
    }));
    let terminal = ratatui::try_init()
        .inspect_err(|_| ratatui::restore()) // whatever of it was done already
        .context("cannot take the terminal")?;
    let _ = execute!(
        std::io::stdout(),
        event::EnableMouseCapture,
        event::EnableBracketedPaste
    );
    Ok(terminal)
}

pub(crate) fn leave() {
    release();
    ratatui::restore();
}

fn release() {
    let _ = execute!(
        std::io::stdout(),
        event::DisableMouseCapture,
        event::DisableBracketedPaste
    );
}

/// What a paste brings into a line being typed: its first line, and whether there was more. (A
/// terminal sends the line ends of a paste as Enter does, a bare `\r`.)
pub(crate) fn pasted(text: &str) -> (String, bool) {
    let mut lines = text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or("").replace('\t', " ");
    (
        first.chars().filter(|c| !c.is_control()).collect(),
        lines.next().is_some(),
    )
}

/// Since when the open dialog has been on the screen. A word meant for the shell can open a dialog
/// and confirm it (`export` and Enter removed a node: X asks, Enter agrees), at once when it was
/// typed ahead or pasted, and also by somebody who types without looking. So an answer counts once
/// the dialog could be read, and a letter it has no use for starts that anew.
pub(crate) struct Seen<M>(Option<(Discriminant<M>, Instant)>);

/// Longer than between two keys of a word, too short to notice the wait.
const READ_AFTER: Duration = Duration::from_millis(400);

impl<M> Seen<M> {
    pub(crate) fn new() -> Self {
        Seen(None)
    }

    /// A frame with `open` was drawn (or it was closed).
    pub(crate) fn drawn(&mut self, open: Option<&M>) {
        let now = open.map(discriminant);
        if self.0.map(|(d, _)| d) != now {
            self.0 = now.map(|d| (d, Instant::now()));
        }
    }

    /// A letter came that the dialog has no use for: somebody is typing something else.
    pub(crate) fn stray(&mut self) {
        if let Some((_, since)) = &mut self.0 {
            *since = Instant::now();
        }
    }

    /// Whether `open` has been there long enough to be answered.
    pub(crate) fn read(&self, open: &M) -> bool {
        self.0
            .is_some_and(|(d, since)| d == discriminant(open) && since.elapsed() >= READ_AFTER)
    }

    /// The tests' reader is fast.
    #[cfg(test)]
    pub(crate) fn read_at_once(&mut self, open: Option<&M>) {
        self.0 = open.map(|m| (discriminant(m), Instant::now() - READ_AFTER));
    }
}

/// A key as the event loop gets it: what a click on a button presses.
pub(crate) type Press = (KeyCode, KeyModifiers);

/// The buttons of the last frame: where each is, and the key it presses.
pub(crate) type Buttons = Vec<(Rect, Press)>;

/// The key under a click, if a button is there.
pub(crate) fn pressed(buttons: &Buttons, column: u16, row: u16) -> Option<Press> {
    buttons
        .iter()
        .rev() // a dialog's buttons are drawn, and listed, over the others
        .find(|(r, _)| contains(*r, column, row))
        .map(|&(_, press)| press)
}

pub(crate) fn contains(r: Rect, column: u16, row: u16) -> bool {
    column >= r.x && column < r.right() && row >= r.y && row < r.bottom()
}

/// One entry of the key bar or of a dialog: the key's cap, what it does, whether that is on now.
#[derive(Debug, Clone)]
pub(crate) struct Key {
    cap: &'static str,
    label: String,
    on: bool,
    press: Press,
}

impl Key {
    pub(crate) fn new(cap: &'static str, label: impl Into<String>, code: KeyCode) -> Key {
        Key {
            cap,
            label: label.into(),
            on: false,
            press: (code, KeyModifiers::NONE),
        }
    }

    /// Lit while `on`: a switch that is on, or the key to press now.
    pub(crate) fn lit(mut self, on: bool) -> Key {
        self.on = on;
        self
    }

    pub(crate) fn with(mut self, mods: KeyModifiers) -> Key {
        self.press.1 = mods;
        self
    }

    fn width(&self) -> u16 {
        (self.cap.chars().count() + self.label.chars().count() + 4) as u16
    }

    fn spans(&self) -> [Span<'static>; 3] {
        let t = theme();
        let (cap, label) = if self.on {
            (
                t.chip(t.warn),
                Style::new().fg(t.warn).add_modifier(Modifier::BOLD),
            )
        } else {
            (t.strong().bg(t.raised), t.soft())
        };
        [
            Span::styled(format!(" {} ", self.cap), cap),
            Span::styled(format!(" {}", self.label), label),
            Span::raw(" "),
        ]
    }
}

/// Lay `keys` out from `x` on; returns the spans and adds each key's place to `buttons`.
fn key_spans(keys: &[Key], mut x: u16, y: u16, buttons: &mut Buttons) -> Vec<Span<'static>> {
    let mut spans = Vec::with_capacity(keys.len() * 3);
    for key in keys {
        // The gap after a key is not part of its button.
        buttons.push((Rect::new(x, y, key.width() - 1, 1), key.press));
        x += key.width();
        spans.extend(key.spans());
    }
    spans
}

/// The key bar: `left` from the left edge, `right` (help and quit) always whole at the right one.
/// Where both do not fit, the last ones of `left` go: the help lists every key.
pub(crate) fn key_bar(f: &mut Frame, area: Rect, left: &[Key], right: &[Key], buttons: &mut Buttons) {
    let t = theme();
    f.render_widget(Block::new().style(Style::new().bg(t.surface)), area);
    let total = |keys: &[Key]| keys.iter().map(Key::width).sum::<u16>();
    let right_width = total(right).min(area.width);
    let mut fits = left.len();
    while fits > 0 && total(&left[..fits]) + right_width + 1 > area.width {
        fits -= 1;
    }
    let left_area = Rect {
        width: area.width - right_width,
        ..area
    };
    let spans = key_spans(&left[..fits], area.x, area.y, buttons);
    f.render_widget(Line::from(spans), left_area);
    let right_area = Rect {
        x: area.right() - right_width,
        width: right_width,
        ..area
    };
    let spans = key_spans(right, right_area.x, area.y, buttons);
    f.render_widget(Line::from(spans), right_area);
}

/// The header: the product's name, which of its screens this is, then `left`; `right` at the
/// right edge. What does not fit is cut from `left`, so the state at the right always shows.
pub(crate) fn header(
    f: &mut Frame,
    area: Rect,
    screen: &str,
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
) {
    let t = theme();
    f.render_widget(Block::new().style(Style::new().bg(t.surface)), area);
    let right = Line::from(right);
    let right_width = (right.width() as u16).min(area.width);
    let mut spans = vec![
        Span::styled(" TOWER ", t.chip(t.accent).fg(t.on_accent)),
        Span::styled(format!(" {screen}  "), t.strong()),
    ];
    spans.extend(left);
    let left_area = Rect {
        width: area.width - right_width,
        ..area
    };
    f.render_widget(Line::from(spans), left_area);
    let right_area = Rect {
        x: area.right() - right_width,
        width: right_width,
        ..area
    };
    f.render_widget(right, right_area);
}

/// Something that is up or not: `● name`, the dot in its colour.
pub(crate) fn lamp(up: bool, text: impl Into<String>) -> [Span<'static>; 2] {
    let t = theme();
    let (dot, dot_style, text_style) = if up {
        ("● ", Style::new().fg(t.good), t.soft())
    } else {
        ("○ ", Style::new().fg(t.bad), Style::new().fg(t.bad))
    };
    [
        Span::styled(dot, dot_style),
        Span::styled(format!("{}  ", text.into()), text_style),
    ]
}

/// A pane's title: its number and name, a filled chip where the focus is.
fn title(number: u8, name: &str, focused: bool) -> Vec<Span<'static>> {
    let t = theme();
    if focused {
        vec![Span::styled(format!(" {number} {name} "), t.chip(t.info))]
    } else {
        vec![
            Span::styled(format!(" {number} "), t.muted()),
            Span::styled(format!("{name} "), t.strong()),
        ]
    }
}

/// The title of an area several panes share: the `(number, name)` of each as a tab, the one it
/// shows standing out (a filled chip where the focus is). With it, where each tab is, for the
/// mouse. An area of one pane has just its title.
pub(crate) fn tabs(
    area: Rect,
    panes: &[(u8, &str)],
    shown: u8,
    focused: bool,
) -> (Vec<Span<'static>>, Vec<(Rect, u8)>) {
    let t = theme();
    let mut spans = Vec::new();
    let mut places = Vec::new();
    let mut x = area.x + 1;
    for &(number, name) in panes {
        let tab = if number != shown {
            vec![Span::styled(format!(" {number} {name} "), t.muted())]
        } else {
            title(number, name, focused)
        };
        let width = tab.iter().map(|s| s.width() as u16).sum::<u16>();
        if panes.len() > 1 && x < area.right() {
            places.push((Rect::new(x, area.y, width.min(area.right() - x), 1), number));
        }
        x += width;
        spans.extend(tab);
    }
    (spans, places)
}

/// A port as the header names it: `/dev/cu.usbserial-2130` is `usbserial-2130`.
pub(crate) fn short_port(port: &str) -> &str {
    let name = port.rsplit('/').next().unwrap_or(port);
    name.strip_prefix("cu.").unwrap_or(name)
}

/// A framed pane: the content one column in from both side borders, the frame in the focus colour
/// where the focus is.
pub(crate) fn pane(title: Vec<Span<'static>>, focused: bool) -> Block<'static> {
    let t = theme();
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { t.info } else { t.line }))
        .title(Line::from(title))
        .padding(Padding::horizontal(1))
}

/// The first of `texts` that fits next to the title of a pane `width` wide, as a note at the right
/// end of its upper edge: a note never covers a tab.
pub(crate) fn aside_beside(
    title: &[Span],
    width: u16,
    texts: impl IntoIterator<Item = String>,
) -> Line<'static> {
    // The corners, and a space each side of the note.
    let taken = title.iter().map(Span::width).sum::<usize>() + 4;
    let room = usize::from(width).saturating_sub(taken);
    texts
        .into_iter()
        .find(|text| Span::raw(text.as_str()).width() <= room)
        .map(aside)
        .unwrap_or_default()
}

/// How many rows of a pane at `area` are out of sight, on its lower edge: `↑ 2, ↓ 5 more`.
pub(crate) fn more(f: &mut Frame, area: Rect, above: usize, below: usize) {
    let text = match (above, below) {
        (0, 0) => return,
        (above, 0) => format!("↑ {above} more"),
        (0, below) => format!("↓ {below} more"),
        (above, below) => format!("↑ {above}, ↓ {below} more"),
    };
    if area.width > 2 && area.height > 1 {
        let edge = Rect::new(area.x + 1, area.bottom() - 1, area.width - 2, 1);
        f.render_widget(aside(text), edge);
    }
}

/// The keys of the bar while a shell's history is searched.
pub(crate) fn search_keys() -> [Key; 3] {
    [
        Key::new("Enter", "Run", KeyCode::Enter),
        Key::new("Esc", "Cancel", KeyCode::Esc),
        Key::new("↑", "Older match", KeyCode::Up),
    ]
}

/// A note at the right end of a pane's upper edge.
pub(crate) fn aside(text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(format!(" {} ", text.into()), theme().muted())).right_aligned()
}

/// Lines in the middle of an empty pane: what to do to fill it.
pub(crate) fn empty(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    let paragraph = Paragraph::new(lines).centered().wrap(Wrap { trim: true });
    let height = (paragraph.line_count(area.width) as u16).min(area.height);
    let area = Rect {
        y: area.y + (area.height - height) / 3,
        height,
        ..area
    };
    f.render_widget(paragraph, area);
}

/// Text with key names in it: `"Press [P] to pair"` draws `P` as a key cap.
pub(crate) fn prose(text: &str) -> Line<'static> {
    let t = theme();
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('[') {
        let Some((cap, tail)) = after.split_once(']') else {
            break;
        };
        spans.push(Span::styled(before.to_string(), t.soft()));
        spans.push(Span::styled(format!(" {cap} "), t.strong().bg(t.raised)));
        rest = tail;
    }
    spans.push(Span::styled(rest.to_string(), t.soft()));
    Line::from(spans)
}

/// How far a wait or a job is: a bar `width` columns wide, `ratio` of it filled.
pub(crate) fn bar(ratio: f64, width: u16) -> Line<'static> {
    let t = theme();
    let filled = (ratio.clamp(0.0, 1.0) * f64::from(width)).round() as usize;
    Line::from(vec![
        Span::styled("━".repeat(filled), Style::new().fg(t.info)),
        Span::styled("─".repeat(usize::from(width) - filled), Style::new().fg(t.line)),
    ])
}

/// The signal of a packet heard at `rssi` dBm: how many of the four bars, and their colour. One
/// bar is within some 10 dB of what the radio still hears.
pub(crate) fn signal(rssi: i16) -> (usize, Color) {
    let t = theme();
    match rssi {
        -65.. => (4, t.good),
        -80.. => (3, t.good),
        -95.. => (2, t.warn),
        _ => (1, t.bad),
    }
}

/// `▂▄▆█ -67`: the bars, then the number.
pub(crate) fn signal_spans(rssi: Option<i16>) -> Vec<Span<'static>> {
    const BARS: [&str; 4] = ["▂", "▄", "▆", "█"];
    let t = theme();
    let (lit, color) = rssi.map_or((0, t.line), signal);
    let mut spans: Vec<Span> = BARS
        .iter()
        .enumerate()
        .map(|(i, b)| Span::styled(*b, Style::new().fg(if i < lit { color } else { t.line })))
        .collect();
    if let Some(rssi) = rssi {
        spans.push(Span::styled(format!(" {rssi}"), t.muted()));
    }
    spans
}

/// `▂▂▃▅▇▆`: how `values` moved, oldest first, a column each. The scale is theirs, but never finer
/// than `least` from bottom to top, so that a value which stands still looks like it.
pub(crate) fn trend(values: impl Iterator<Item = f64> + Clone, least: f64) -> String {
    const LEVELS: [char; 7] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇'];
    let low = values.clone().fold(f64::INFINITY, f64::min);
    let high = values.clone().fold(f64::NEG_INFINITY, f64::max);
    let span = (high - low).max(least).max(f64::MIN_POSITIVE);
    // What does not fill the scale lies in its middle.
    let bottom = (low + high - span) / 2.0;
    values
        .map(|v| {
            let level = ((v - bottom) / span * LEVELS.len() as f64) as usize;
            LEVELS[level.min(LEVELS.len() - 1)]
        })
        .collect()
}

/// Unix time, seconds.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How long ago, in the one unit that matters: `now`, `42 s`, `7 min`, `3 h`, `2 d`.
pub(crate) fn ago(seconds: u64) -> String {
    match seconds {
        0..=1 => "now".into(),
        2..=119 => format!("{seconds} s"),
        120..=7199 => format!("{} min", seconds / 60),
        7200..=172_799 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86_400),
    }
}

/// The frames of a spinner, by a count of frames drawn.
pub(crate) fn spinner(tick: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(tick % 10) as usize]
}

/// How a dialog or a notice is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Info,
    Good,
    Warn,
    Bad,
}

impl Tone {
    pub(crate) fn color(self) -> Color {
        let t = theme();
        match self {
            Tone::Info => t.info,
            Tone::Good => t.good,
            Tone::Warn => t.warn,
            Tone::Bad => t.bad,
        }
    }

    pub(crate) fn mark(self) -> &'static str {
        match self {
            Tone::Info => "›",
            Tone::Good => "✓",
            Tone::Warn => "!",
            Tone::Bad => "✖",
        }
    }
}

/// A box over the panes that wants an answer.
pub(crate) struct Dialog {
    pub title: String,
    pub tone: Tone,
    pub width: u16,
    pub lines: Vec<Line<'static>>,
    pub keys: Vec<Key>,
}

/// The rows of a dialog around its text: the frame, a blank row at the top, one above the keys,
/// and the keys.
const DIALOG_FRAME: u16 = 5;

/// Draw `d` over `body`, everything behind it dimmed. Returns where its first line is drawn, for
/// a dialog with something to click in it.
pub(crate) fn dialog(f: &mut Frame, body: Rect, d: Dialog, buttons: &mut Buttons) -> Rect {
    let t = theme();
    dim(f, body);
    let width = d.width.min(body.width);
    let paragraph = Paragraph::new(d.lines).wrap(Wrap { trim: false });
    let rows = paragraph.line_count(width.saturating_sub(6)) as u16;
    let area = centered(body, width, rows + DIALOG_FRAME);
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(d.tone.color()))
        .style(t.text().bg(t.surface))
        .title(Line::from(Span::styled(
            format!(" {} ", d.title),
            t.chip(d.tone.color()),
        )))
        .padding(Padding::symmetric(2, 1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let keys_row = area.bottom().saturating_sub(2);
    let text = Rect {
        height: keys_row.saturating_sub(inner.y).saturating_sub(1).min(rows),
        ..inner
    };
    f.render_widget(paragraph, text);
    let row = Rect::new(inner.x, keys_row, inner.width, 1);
    // What is behind the dialog cannot be clicked.
    buttons.clear();
    let spans = key_spans(&d.keys, row.x, row.y, buttons);
    f.render_widget(Line::from(spans), row);
    text
}

/// Take the colour out of what is behind a dialog.
fn dim(f: &mut Frame, area: Rect) {
    f.buffer_mut().set_style(area, theme().behind());
}

pub(crate) fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

/// An entry of a list with one selected: the mark, and the row raised over `width` columns.
pub(crate) fn choice(text: impl Into<String>, selected: bool, width: u16) -> Line<'static> {
    let t = theme();
    if selected {
        let text = format!("{:<1$}", text.into(), usize::from(width).saturating_sub(2));
        Line::from(vec![
            Span::styled("▌ ", Style::new().fg(t.accent).bg(t.raised)),
            Span::styled(text, t.strong().bg(t.raised)),
        ])
    } else {
        Line::from(vec![Span::raw("  "), Span::styled(text.into(), t.text())])
    }
}

/// Every key, by group: the help. Two columns where the terminal is wide enough; where it is not
/// high enough, `scroll` rows down (which is kept to what there is).
pub(crate) fn help(
    f: &mut Frame,
    body: Rect,
    groups: &[(&str, &[(&str, &str)])],
    scroll: &mut u16,
    buttons: &mut Buttons,
) {
    let t = theme();
    let column = |groups: &[(&str, &[(&str, &str)])]| -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (name, keys) in groups {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(Span::styled(
                (*name).to_string(),
                Style::new().fg(t.info).add_modifier(Modifier::BOLD),
            )));
            for (cap, what) in *keys {
                lines.push(Line::from(vec![
                    Span::styled(format!("{cap:<16}"), t.strong()),
                    Span::styled((*what).to_string(), t.soft()),
                ]));
            }
        }
        lines
    };
    let rows = |groups: &[(&str, &[(&str, &str)])]| groups.iter().map(|g| g.1.len() + 2).sum::<usize>();
    // The groups split where the two columns come out the most even.
    let split = (1..groups.len())
        .min_by_key(|&i| rows(&groups[..i]).abs_diff(rows(&groups[i..])))
        .unwrap_or(groups.len());
    let two = body.width >= 100;
    let (left, right) = if two {
        (column(&groups[..split]), column(&groups[split..]))
    } else {
        (column(groups), Vec::new())
    };
    let half = if two { 48 } else { 0 };
    let height = left.len().max(right.len()) as u16;
    let mut keys = vec![Key::new("Esc", "Close", KeyCode::Esc)];
    if height + DIALOG_FRAME > body.height {
        keys.insert(0, Key::new("↑ ↓", "More", KeyCode::PageDown).lit(true));
    }
    let area = dialog(
        f,
        body,
        Dialog {
            title: "Keys".into(),
            tone: Tone::Info,
            width: if two { 104 } else { 62 },
            // The dialog makes the room, the two columns are drawn into it.
            lines: vec![Line::raw(" "); usize::from(height)],
            keys,
        },
        buttons,
    );
    *scroll = (*scroll).min(height.saturating_sub(area.height));
    let left_area = Rect {
        width: if two { half } else { area.width },
        ..area
    };
    f.render_widget(Paragraph::new(left).scroll((*scroll, 0)), left_area);
    if two {
        let right_area = Rect {
            x: area.x + half + 2,
            width: area.width.saturating_sub(half + 2),
            ..area
        };
        f.render_widget(Paragraph::new(right).scroll((*scroll, 0)), right_area);
    }
}

/// A key in the open help: it scrolls, or closes it (`false`).
pub(crate) fn help_key(scroll: &mut u16, code: KeyCode) -> bool {
    *scroll = match code {
        KeyCode::Up => scroll.saturating_sub(1),
        KeyCode::Down => scroll.saturating_add(1),
        KeyCode::PageUp => scroll.saturating_sub(8),
        KeyCode::PageDown => scroll.saturating_add(8),
        KeyCode::Home => 0,
        KeyCode::End => u16::MAX,
        _ => return false,
    };
    true
}

/// A notice: what just happened, for a few seconds above the key bar.
pub(crate) struct Notice {
    pub tone: Tone,
    pub text: String,
    since: Instant,
}

/// How long a notice stays, and one that says something went wrong.
const NOTICE_FOR: Duration = Duration::from_secs(4);
const NOTICE_FOR_TROUBLE: Duration = Duration::from_secs(8);

impl Notice {
    pub(crate) fn new(tone: Tone, text: impl Into<String>) -> Notice {
        Notice {
            tone,
            text: text.into(),
            since: Instant::now(),
        }
    }

    pub(crate) fn over(&self) -> bool {
        let stay = match self.tone {
            Tone::Info | Tone::Good => NOTICE_FOR,
            Tone::Warn | Tone::Bad => NOTICE_FOR_TROUBLE,
        };
        self.since.elapsed() >= stay
    }

    /// Draw it at the lower right of `body`.
    pub(crate) fn draw(&self, f: &mut Frame, body: Rect) {
        let t = theme();
        let width = (self.text.chars().count() as u16 + 8).min(body.width);
        if body.height < 3 {
            return;
        }
        let paragraph = Paragraph::new(Line::from(vec![
            Span::styled(
                format!("{} ", self.tone.mark()),
                Style::new().fg(self.tone.color()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(self.text.clone(), t.text()),
        ]))
        .wrap(Wrap { trim: false });
        let height = (paragraph.line_count(width.saturating_sub(4)) as u16 + 2).min(body.height);
        let area = Rect::new(body.right() - width, body.bottom() - height, width, height);
        f.render_widget(Clear, area);
        f.render_widget(
            paragraph.block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(self.tone.color()))
                    .style(Style::new().bg(t.surface))
                    .padding(Padding::horizontal(1)),
            ),
            area,
        );
    }
}

/// `1 node`, `3 nodes`.
pub(crate) fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// The time of day, the stamp of a line in a feed.
pub(crate) fn clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn row(width: u16, draw: impl FnOnce(&mut Frame)) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal.draw(draw).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    fn key(cap: &'static str, label: &str) -> Key {
        Key::new(cap, label, KeyCode::Char(cap.chars().next().unwrap()))
    }

    /// A narrow terminal loses the keys at the end of the left group, never help or quit, and
    /// every key still drawn is a button in its place.
    #[test]
    fn the_key_bar_keeps_help_and_quit() {
        let left = [key("P", "Pair"), key("R", "Rename"), key("X", "Remove")];
        let right = [key("?", "Help"), key("Q", "Quit")];
        let mut buttons = Buttons::new();
        let wide = row(60, |f| key_bar(f, f.area(), &left, &right, &mut buttons));
        assert!(
            wide.contains(" P  Pair") && wide.contains(" X  Remove"),
            "{wide:?}"
        );
        assert!(wide.trim_end().ends_with("Q  Quit"), "{wide:?}");
        assert_eq!(buttons.len(), 5);
        for (r, press) in &buttons {
            let KeyCode::Char(c) = press.0 else { panic!() };
            assert_eq!(wide.chars().nth(usize::from(r.x) + 1), Some(c));
        }
        let mut buttons = Buttons::new();
        let narrow = row(30, |f| key_bar(f, f.area(), &left, &right, &mut buttons));
        assert!(
            narrow.contains("P  Pair") && !narrow.contains("Rename"),
            "{narrow:?}"
        );
        assert!(
            narrow.contains("?  Help") && narrow.contains("Q  Quit"),
            "{narrow:?}"
        );
        assert_eq!(buttons.len(), 3);
    }

    #[test]
    fn a_click_presses_the_button_on_top() {
        let below = (KeyCode::Char('a'), KeyModifiers::NONE);
        let above = (KeyCode::Char('b'), KeyModifiers::NONE);
        let buttons = vec![(Rect::new(0, 0, 9, 1), below), (Rect::new(4, 0, 2, 1), above)];
        assert_eq!(pressed(&buttons, 5, 0), Some(above));
        assert_eq!(pressed(&buttons, 6, 0), Some(below));
        assert_eq!(pressed(&buttons, 9, 0), None);
        assert_eq!(pressed(&buttons, 5, 1), None);
    }

    #[test]
    fn a_trend_fills_its_scale_and_no_more() {
        let of = |values: &[f64], least| trend(values.iter().copied(), least);
        assert_eq!(of(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 1.0), "▁▂▃▄▅▆▇");
        assert_eq!(of(&[-7.0, 0.0], 1.0), "▁▇");
        // Standing still, or as good as: a flat line in the middle.
        assert_eq!(of(&[21.5, 21.5, 21.5], 0.2), "▄▄▄");
        assert_eq!(of(&[0.0, 0.0], 0.0), "▄▄");
        assert_eq!(of(&[21.5, 21.6], 1.0), "▄▄");
        assert_eq!(of(&[], 1.0), "");
    }

    #[test]
    fn ages_and_signals_read_at_a_glance() {
        let ages: Vec<String> = [0, 42, 119, 120, 7199, 7200, 172_800].map(ago).into();
        assert_eq!(ages, ["now", "42 s", "119 s", "2 min", "119 min", "2 h", "2 d"]);
        let bars: Vec<usize> = [-40, -65, -66, -80, -95, -96, -120].map(|r| signal(r).0).into();
        assert_eq!(bars, [4, 4, 3, 3, 2, 1, 1]);
        let text: String = signal_spans(Some(-67))
            .iter()
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(text, "▂▄▆█ -67");
    }

    #[test]
    fn prose_draws_key_caps() {
        let line = prose("Press [P] to pair, [?] for help");
        assert_eq!(line.to_string(), "Press  P  to pair,  ?  for help");
        assert_eq!(
            prose("no keys, one [ bracket").to_string(),
            "no keys, one [ bracket"
        );
    }

    #[test]
    fn a_bar_fills_by_its_ratio() {
        assert_eq!(bar(0.5, 4).to_string(), "━━──");
        assert_eq!(bar(0.0, 2).to_string(), "──");
        assert_eq!(bar(7.0, 2).to_string(), "━━", "clamped");
    }

    /// The two columns of the help hold every group, and one column does in a narrow terminal.
    #[test]
    fn the_help_shows_every_key() {
        let groups: [(&str, &[(&str, &str)]); 3] = [
            ("Everywhere", &[("Tab", "next pane"), ("Q", "quit")]),
            ("Nodes", &[("P", "pair a node")]),
            ("Shell", &[("Enter", "run")]),
        ];
        for (w, h) in [(120, 30), (80, 30)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut buttons = Buttons::new();
            terminal
                .draw(|f| help(f, f.area(), &groups, &mut 0, &mut buttons))
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            for (name, keys) in groups {
                assert!(screen.contains(name), "{w}: {name}");
                assert!(keys.iter().all(|(_, what)| screen.contains(what)), "{w}: {name}");
            }
        }
    }
}
