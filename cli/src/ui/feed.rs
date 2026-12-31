//! A feed: the newest lines of something that keeps coming (logs, messages, a shell's output),
//! the newest on the last row, with a view that can be scrolled back or held while more arrives.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::theme::theme;

/// The items (at most `cap`, the oldest dropped) and where the view stands in them.
///
/// The view is anchored to an **item**, `back` of them from the newest: while it is scrolled back
/// or held, an item that arrives moves `back` by one and the view stays where it was. Nothing is
/// ever lost by holding: the feed keeps taking.
pub(crate) struct Feed<T> {
    items: VecDeque<T>,
    cap: usize,
    back: usize,
    held: bool,
    /// How many items the last frame showed, less one: a page up keeps a line in sight.
    page: usize,
    /// How many items it had no room for above.
    above: usize,
}

impl<T> Feed<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Feed {
            items: VecDeque::new(),
            cap,
            back: 0,
            held: false,
            page: 10,
            above: 0,
        }
    }

    /// Append `item`. `shown`: whether the view's filter lets it through (an item that is not
    /// drawn must not move an anchored view).
    pub(crate) fn push(&mut self, item: T, shown: bool) {
        if self.items.len() >= self.cap {
            self.items.pop_front();
        }
        self.items.push_back(item);
        if shown && !self.live() {
            self.back += 1;
        }
    }

    /// The newest item, to continue it (a line whose end is still to come).
    pub(crate) fn last_mut(&mut self) -> Option<&mut T> {
        self.items.back_mut()
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
        self.back = 0;
        self.above = 0;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &T> {
        self.items.iter()
    }

    /// Whether the view follows the newest item.
    pub(crate) fn live(&self) -> bool {
        self.back == 0 && !self.held
    }

    pub(crate) fn held(&self) -> bool {
        self.held
    }

    /// Hold the view, or let it go: back to the newest item.
    pub(crate) fn toggle_hold(&mut self) {
        self.held = !self.held;
        if !self.held {
            self.back = 0;
        }
    }

    /// How many items the last frame had no room for above.
    pub(crate) fn above(&self) -> usize {
        self.above
    }

    /// The view's filter changed from `before` to `after`: a view that was scrolled back or held
    /// stays at its item, or at the next older one that is still shown.
    pub(crate) fn refilter(&mut self, before: impl Fn(&T) -> bool, after: impl Fn(&T) -> bool) {
        if self.back == 0 && !self.held {
            return;
        }
        let shown = self
            .items
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, item)| before(item));
        let at = shown.map(|(i, _)| i).nth(self.back);
        self.back = at.map_or(0, |at| {
            self.items.iter().skip(at + 1).filter(|i| after(i)).count()
        });
    }

    /// Follow the newest item (again).
    pub(crate) fn go_live(&mut self) {
        self.back = 0;
        self.held = false;
    }

    /// Scroll towards the older items; the next frame stops it at the oldest one.
    pub(crate) fn up(&mut self, items: usize) {
        self.back = self.back.saturating_add(items);
    }

    pub(crate) fn down(&mut self, items: usize) {
        self.back = self.back.saturating_sub(items);
    }

    /// The keys that move the view.
    pub(crate) fn key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.up(1),
            KeyCode::Down => self.down(1),
            KeyCode::PageUp => self.up(self.page),
            KeyCode::PageDown => self.down(self.page),
            KeyCode::Home => self.back = self.items.len(),
            KeyCode::End => self.go_live(),
            _ => {}
        }
    }

    /// What the pane's lower edge says while the view does not follow: how much is below it.
    pub(crate) fn badge(&self) -> Option<Line<'static>> {
        let t = theme();
        let text = match (self.back, self.held) {
            (0, false) => return None,
            (0, true) => " held ".to_string(),
            (n, false) => format!(" ↓ {n} newer "),
            (n, true) => format!(" held, ↓ {n} newer "),
        };
        Some(Line::from(Span::styled(text, t.filled(Style::new().fg(t.bg).bg(t.warn)))).right_aligned())
    }

    /// Draw the items `shown` lets through as [`Line`]s wrapped in `area`, the view's newest on
    /// the last row. With its line an item gives the column its text begins at: what wraps goes on
    /// under it.
    /// Returns whether there was anything to draw.
    ///
    /// Counted in rows, not in items: a long line takes several, and counting items would push
    /// the newest below the pane. Only the lines in sight are made.
    pub(crate) fn draw(
        &mut self,
        f: &mut Frame,
        area: Rect,
        shown: impl Fn(&T) -> bool,
        to_line: impl Fn(&T) -> (Line<'static>, u16),
    ) -> bool {
        let height = usize::from(area.height);
        let index: Vec<usize> = (0..self.items.len()).filter(|&i| shown(&self.items[i])).collect();
        if index.is_empty() {
            self.back = 0;
            self.above = 0;
            return false;
        }
        if height == 0 || area.width == 0 {
            return true;
        }
        let rows_of = |i: usize| {
            let (line, indent) = to_line(&self.items[index[i]]);
            wrap(line, area.width, indent)
        };
        let mut end = index.len() - self.back.min(index.len() - 1);
        let mut first = end;
        let mut rows: VecDeque<Line<'static>> = VecDeque::new();
        while first > 0 && rows.len() < height {
            first -= 1;
            rows_of(first)
                .into_iter()
                .rev()
                .for_each(|row| rows.push_front(row));
        }
        // Scrolled above the oldest item: fill the pane from there down instead of leaving rows
        // blank, and remember that this is as far as it goes.
        let at_top = rows.len() < height && end < index.len();
        while rows.len() < height && end < index.len() {
            rows.extend(rows_of(end));
            end += 1;
        }
        self.back = index.len() - end;
        self.above = first;
        self.page = (end - first).saturating_sub(1).max(1);
        // The rows too many come off the oldest line, except at the top, which must show it.
        let surplus = if at_top {
            0
        } else {
            rows.len().saturating_sub(height)
        };
        for (row, y) in rows.into_iter().skip(surplus).zip(area.y..area.bottom()) {
            f.render_widget(row, Rect { y, height: 1, ..area });
        }
        true
    }
}

/// `line` as rows at most `width` wide, broken at a blank or after a comma; where that would leave
/// more than half of a row empty (a long word, a JSON payload) in the middle of the word. The rows
/// after the first start `indent` columns in. In a pane too narrow for the
/// indent they start at the edge.
fn wrap(line: Line<'static>, width: u16, indent: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    if line.width() <= width {
        return vec![line];
    }
    let indent = if usize::from(indent) * 2 > width {
        0
    } else {
        usize::from(indent)
    };
    let cells: Vec<(char, Style, usize)> = line
        .spans
        .iter()
        .flat_map(|s| s.content.chars().map(|c| (c, s.style)))
        .map(|(c, style)| (c, style, Span::raw(c.to_string()).width()))
        .collect();
    let mut rows = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        let pad = if rows.is_empty() { 0 } else { indent };
        // As many as fit.
        let mut end = start;
        let mut used = pad;
        while end < cells.len() && used + cells[end].2 <= width {
            used += cells[end].2;
            end += 1;
        }
        let mut next = end;
        if end < cells.len() {
            end = end.max(start + 1); // a character wider than the pane still makes progress
            next = end;
            let least = start + (end - start) / 2;
            // That one character may have been the last.
            let at = (least..=end.min(cells.len() - 1))
                .rev()
                .find(|&i| cells[i].0 == ' ' || (i > start && cells[i - 1].0 == ','));
            if let Some(at) = at {
                (end, next) = (at, at + usize::from(cells[at].0 == ' '));
            }
        }
        let mut spans = Vec::new();
        if pad > 0 {
            spans.push(Span::raw(" ".repeat(pad)));
        }
        for run in cells[start..end].chunk_by(|a, b| a.1 == b.1) {
            spans.push(Span::styled(
                run.iter().map(|c| c.0).collect::<String>(),
                run[0].1,
            ));
        }
        rows.push(Line::from(spans).style(line.style));
        start = next;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn rows(feed: &mut Feed<String>, w: u16, h: u16, shown: impl Fn(&String) -> bool) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|f| {
                feed.draw(f, f.area(), &shown, |s| (Line::raw(s.clone()), 0));
            })
            .unwrap();
        let cells = terminal.backend().buffer().content().to_vec();
        cells
            .chunks(usize::from(w))
            .map(|r| {
                r.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn counted(n: usize) -> Feed<String> {
        let mut feed = Feed::new(100);
        for i in 1..=n {
            feed.push(i.to_string(), true);
        }
        feed
    }

    #[test]
    fn the_newest_line_is_on_the_last_row_when_lines_wrap() {
        let mut feed = Feed::new(100);
        for s in ["one", "a line of many words that wraps", "last"] {
            feed.push(s.to_string(), true);
        }
        let got = rows(&mut feed, 10, 3, |_| true);
        assert_eq!(got.last().unwrap(), "last", "{got:?}");
        assert!(!got.concat().contains("one"), "{got:?}");
    }

    #[test]
    fn a_long_line_breaks_at_blanks_and_hangs_under_its_text() {
        let texts = |line: Line<'static>, width, indent| -> Vec<String> {
            wrap(line, width, indent).iter().map(Line::to_string).collect()
        };
        let line = || {
            Line::from(vec![
                Span::raw("12:34 "),
                Span::styled("one two three", Style::new().bold()),
            ])
        };
        assert_eq!(texts(line(), 40, 6), ["12:34 one two three"]);
        assert_eq!(texts(line(), 14, 6), ["12:34 one two", "      three"]);
        assert_eq!(
            texts(line(), 13, 6),
            ["12:34 one two", "      three"],
            "the blank falls on the edge"
        );
        assert_eq!(
            texts(line(), 9, 6),
            ["12:34 one", "two three"],
            "too narrow for the indent"
        );
        assert_eq!(texts(Line::raw("abcdefgh ij"), 4, 0), ["abcd", "efgh", "ij"]);
        assert_eq!(
            texts(Line::raw(r#"a {"b":1,"c":22222}"#), 12, 2),
            [r#"a {"b":1,"#, r#"  "c":22222}"#]
        );
        assert_eq!(
            texts(Line::raw(r#"a {"bbbbbbbbbbbb"}"#), 8, 2),
            [r#"a {"bbbb"#, "  bbbbbb", r#"  bb"}"#]
        );
        assert_eq!(texts(Line::raw("žluťoučký kůň"), 9, 0), ["žluťoučký", "kůň"]);
        assert_eq!(
            texts(Line::raw("温度温度"), 5, 0),
            ["温度", "温度"],
            "two columns each"
        );
        let rows = wrap(line(), 14, 6);
        assert!(rows[1].spans[1].style == Style::new().bold(), "the style goes on");
    }

    #[test]
    fn a_scrolled_view_stays_while_items_arrive() {
        let mut feed = counted(10);
        feed.up(3);
        assert_eq!(rows(&mut feed, 5, 3, |_| true), ["5", "6", "7"]);
        feed.push("11".into(), true);
        feed.push("hidden".into(), false);
        assert_eq!(rows(&mut feed, 5, 3, |s| s != "hidden"), ["5", "6", "7"]);
        assert!(feed.badge().unwrap().to_string().contains("4 newer"));
        feed.go_live();
        assert_eq!(rows(&mut feed, 5, 3, |s| s != "hidden"), ["9", "10", "11"]);
        assert!(feed.badge().is_none());
    }

    #[test]
    fn holding_keeps_the_view_and_loses_nothing() {
        let mut feed = counted(3);
        feed.toggle_hold();
        feed.push("4".into(), true);
        assert_eq!(rows(&mut feed, 5, 2, |_| true), ["2", "3"]);
        feed.toggle_hold();
        assert_eq!(rows(&mut feed, 5, 2, |_| true), ["3", "4"]);
    }

    /// Another filter keeps a held view where it was, not at the newest item.
    #[test]
    fn a_held_view_stays_when_the_filter_changes() {
        let even = |s: &String| s.parse::<u32>().unwrap().is_multiple_of(2);
        let mut feed = counted(20);
        feed.toggle_hold();
        feed.up(9);
        assert_eq!(rows(&mut feed, 5, 3, |_| true), ["9", "10", "11"]);
        feed.refilter(|_| true, even);
        assert_eq!(rows(&mut feed, 5, 3, even), ["6", "8", "10"]);
        assert!(feed.held() && feed.badge().unwrap().to_string().contains("5 newer"));
        feed.refilter(even, |_| true);
        assert_eq!(rows(&mut feed, 5, 3, |_| true), ["8", "9", "10"]);
        assert_eq!(feed.above(), 7);
        feed.go_live();
        feed.refilter(|_| true, even);
        assert!(feed.live());
        assert_eq!(rows(&mut feed, 5, 2, even), ["18", "20"]);
        // Nothing was shown before: from the newest on.
        feed.toggle_hold();
        feed.refilter(|_| false, |_| true);
        assert_eq!(rows(&mut feed, 5, 2, |_| true), ["19", "20"]);
    }

    /// Scrolling past the oldest item shows it on the first row and does not count on: one step
    /// down moves the view at once, however long Page Up was held.
    #[test]
    fn scrolling_stops_at_the_oldest_item() {
        let mut feed = counted(10);
        feed.up(500);
        assert_eq!(rows(&mut feed, 5, 3, |_| true), ["1", "2", "3"]);
        feed.down(1);
        assert_eq!(rows(&mut feed, 5, 3, |_| true), ["2", "3", "4"]);
        feed.key(KeyCode::Home);
        assert_eq!(rows(&mut feed, 5, 3, |_| true), ["1", "2", "3"]);
        feed.key(KeyCode::PageDown);
        assert_eq!(
            rows(&mut feed, 5, 3, |_| true),
            ["3", "4", "5"],
            "a page keeps a line in sight"
        );
    }

    #[test]
    fn a_short_feed_starts_at_the_top_of_its_pane() {
        assert_eq!(rows(&mut counted(2), 5, 4, |_| true), ["1", "2", "", ""]);
        assert_eq!(rows(&mut counted(0), 5, 2, |_| true), ["", ""]);
    }

    #[test]
    fn the_oldest_item_is_dropped_at_the_cap() {
        let mut feed = Feed::new(3);
        for i in 0..5 {
            feed.push(i, true);
        }
        assert_eq!(feed.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!((feed.iter().count(), feed.is_empty()), (3, false));
        assert_eq!(feed.last_mut().copied(), Some(4));
    }
}
