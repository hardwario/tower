//! How a measured value moved since the gateway started: the small graph in the Values pane and the
//! chart Enter opens on it.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::{self, theme};

/// The reports kept of a value: ten hours of one a minute.
const KEPT: usize = 600;
/// How many of them the graph in the Values pane shows.
const SHORT: usize = 16;
/// The chart's height in rows; each holds two steps of the scale.
const ROWS: usize = 8;

/// What a measured value was in its reports, oldest first, each with the time it came.
#[derive(Default)]
pub(super) struct Course(VecDeque<(Instant, f64)>);

impl Course {
    pub(super) fn push(&mut self, at: Instant, value: f64) {
        if self.0.len() == KEPT {
            self.0.pop_front();
        }
        self.0.push_back((at, value));
    }

    /// The last reports as a graph one row high, a column each; `""` for too few to show a course.
    pub(super) fn short(&self) -> String {
        let Some((_, last)) = self.0.back().filter(|_| self.0.len() >= 3) else {
            return String::new();
        };
        let values = self.0.iter().skip(self.0.len().saturating_sub(SHORT));
        ui::trend(values.map(|(_, v)| *v), least(*last))
    }

    /// The lowest and the highest value.
    fn range(&self) -> (f64, f64) {
        let values = self.0.iter().map(|(_, v)| *v);
        (
            values.clone().fold(f64::INFINITY, f64::min),
            values.fold(f64::NEG_INFINITY, f64::max),
        )
    }

    /// `21.30 to 21.94 °C in 16 reports, 21.88 °C now`.
    pub(super) fn summary(&self, decimals: usize, unit: &str) -> String {
        let Some((_, last)) = self.0.back() else {
            return "Not reported yet.".into();
        };
        let unit = if unit.is_empty() {
            String::new()
        } else {
            format!(" {unit}")
        };
        let (low, high) = self.range();
        let reports = ui::count(self.0.len(), "report");
        if low == high {
            format!("{last:.decimals$}{unit} in {reports}")
        } else {
            format!("{low:.decimals$} to {high:.decimals$}{unit} in {reports}, {last:.decimals$}{unit} now")
        }
    }

    /// The chart, `width` columns wide: time runs evenly from the first report to `now`, and a value
    /// holds until the next report, as a node reports a change when it happens. The scale is at the
    /// left, the time under it.
    pub(super) fn chart(&self, now: Instant, decimals: usize, width: usize) -> Vec<Line<'static>> {
        let t = theme();
        let Some(&(first, start)) = self.0.front().filter(|_| self.0.len() >= 2) else {
            return Vec::new();
        };
        let (low, high) = self.range();
        // As in the small graph: what does not fill the scale lies in its middle.
        let span = (high - low).max(least(start)).max(f64::MIN_POSITIVE);
        let bottom = (low + high - span) / 2.0;
        let labels = [bottom + span, bottom + span / 2.0, bottom].map(|v| format!("{v:.decimals$}"));
        let gutter = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        let columns = width.saturating_sub(gutter + 2).max(2);

        // What each column goes through, in steps of half a row: from the value it begins with over
        // every report in it, so that no peak is lost.
        let steps = ROWS * 2;
        let step = |v: f64| (((v - bottom) / span * steps as f64) as usize).min(steps - 1);
        let whole = now.saturating_duration_since(first).as_secs_f64().max(0.001);
        let column = |at: Instant| {
            let along = at.saturating_duration_since(first).as_secs_f64() / whole;
            ((along * columns as f64) as usize).min(columns - 1)
        };
        let mut course = Vec::with_capacity(columns);
        let mut reports = self.0.iter().map(|&(at, v)| (column(at), step(v))).peekable();
        let mut held = step(start);
        for i in 0..columns {
            let (mut from, mut to) = (held, held);
            while let Some((_, s)) = reports.next_if(|(c, _)| *c == i) {
                (from, to) = (from.min(s), to.max(s));
                held = s;
            }
            course.push((from, to));
        }

        let line = Style::new().fg(t.line);
        let mut lines = Vec::with_capacity(ROWS + 2);
        for row in (0..ROWS).rev() {
            let label = match row {
                _ if row == ROWS - 1 => &labels[0],
                _ if row == ROWS / 2 => &labels[1],
                0 => &labels[2],
                _ => "",
            };
            let cells = course.iter().map(|&(from, to)| {
                let on = |s: usize| (from..=to).contains(&s);
                match (on(row * 2 + 1), on(row * 2)) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                }
            });
            lines.push(Line::from(vec![
                Span::styled(format!("{label:>gutter$} "), t.muted()),
                Span::styled("│", line),
                Span::styled(cells.collect::<String>(), Style::new().fg(t.info)),
            ]));
        }
        lines.push(Line::from(vec![
            Span::raw(" ".repeat(gutter + 1)),
            Span::styled(format!("└{}", "─".repeat(columns)), line),
        ]));
        let begin = format!("{} ago", ui::ago(whole as u64)).replace("now ago", "now");
        let gap = columns.saturating_sub(begin.chars().count() + 3);
        lines.push(Line::from(Span::styled(
            format!("{}{begin}{}now", " ".repeat(gutter + 2), " ".repeat(gap)),
            t.muted(),
        )));
        lines
    }
}

/// The least the scale spans, by the size of the value: one per cent, less is noise.
fn least(value: f64) -> f64 {
    value.abs() / 100.0
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Reports of `values` a minute apart, the last one half a minute before `now`.
    fn course(now: Instant, values: &[f64]) -> Course {
        let mut course = Course::default();
        for (i, v) in values.iter().rev().enumerate().rev() {
            course.push(now - Duration::from_secs(i as u64 * 60 + 30), *v);
        }
        course
    }

    fn text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.to_string().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_value_holds_until_its_next_report() {
        let now = Instant::now();
        let c = course(now, &[20.0, 20.0, 24.0, 22.0]);
        assert_eq!(
            text(&c.chart(now, 1, 27)),
            "\
24.0 │            █▀▀▀▀▀█
     │            █     █
     │            █     █
22.0 │            █     █▄▄
     │            █
     │            █
     │            █
20.0 │▄▄▄▄▄▄▄▄▄▄▄▄█
     └─────────────────────
      3 min ago         now"
        );
        assert_eq!(c.summary(1, "°C"), "20.0 to 24.0 °C in 4 reports, 22.0 °C now");
        assert_eq!(c.short(), "▁▁▇▄");
    }

    /// A peak shorter than a column is still there, a value that stands still is a flat line in the
    /// middle, and one report is no course.
    #[test]
    fn no_peak_is_lost() {
        let now = Instant::now();
        let mut values = vec![5.0; 200];
        values[100] = 9.0;
        let chart = text(&course(now, &values).chart(now, 0, 40));
        assert!(chart.lines().next().unwrap().contains('█'), "{chart}");
        let flat = text(&course(now, &[21.5; 5]).chart(now, 1, 40));
        let drawn: Vec<&str> = flat.lines().filter(|l| l.contains(['█', '▀', '▄'])).collect();
        assert_eq!(drawn.len(), 1, "{flat}");
        assert!(flat.contains("21.5 │"), "{flat}");
        assert!(course(now, &[1.0]).chart(now, 0, 40).is_empty());
        assert_eq!(course(now, &[1.0]).summary(0, "lx"), "1 lx in 1 report");
        assert_eq!(Course::default().summary(0, ""), "Not reported yet.");
    }

    #[test]
    fn the_oldest_reports_go() {
        let now = Instant::now();
        let mut c = Course::default();
        (0..=KEPT).for_each(|i| c.push(now, i as f64));
        assert_eq!((c.0.len(), c.range()), (KEPT, (1.0, KEPT as f64)));
        assert_eq!(c.short().chars().count(), SHORT);
    }
}
