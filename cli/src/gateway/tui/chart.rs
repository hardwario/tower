//! The Radio pane: the channel's noise as bars, one per reading, with what was received and sent
//! over them.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Chart, Dataset, GraphType};
use tower_mqtt::engine::RadioSample;

use crate::ui::theme;

/// Readings kept (the visible window is the pane's width, one bar per reading; this only bounds
/// the deques for the widest terminals).
const HISTORY: usize = 600;
/// Bars turn from "floor" to "busy" to "hot" at these levels (dBm).
const BUSY_DBM: f64 = -85.0;
const HOT_DBM: f64 = -70.0;
/// The y range (dBm): every bar rises from this floor to its reading.
const MIN_DBM: f64 = -110.0;
const MAX_DBM: f64 = -30.0;
/// Bar geometry in plot columns: 2 wide + 1 gap, so each reading owns BAR_STRIDE columns.
const BAR_W: usize = 2;
const BAR_STRIDE: usize = BAR_W + 1;

pub(super) struct RadioChart {
    /// Ambient readings, newest last: the chart's shift register. One reading = one bar; the
    /// chart moves only when a reading arrives (no wall clock).
    ambient: VecDeque<f64>,
    /// How many readings ever came (the newest one's number).
    seq: u64,
    /// The measured cadence (EMA, ms); keeps the time labels honest for any `stats-period` of
    /// the device (500 ms by default).
    ema_ms: f64,
    previous: Option<Instant>,
    /// RX/TX marks, each pinned to the reading (its number) it arrived during, so they scroll in
    /// lockstep with the bars.
    rx: VecDeque<(u64, f64)>,
    tx: VecDeque<(u64, f64)>,
    /// The last reading and its channel.
    pub(super) last: Option<(i8, u8)>,
    /// Held: the deques ARE the chart's data, so a held chart takes nothing in.
    pub(super) held: bool,
}

impl Default for RadioChart {
    fn default() -> Self {
        RadioChart {
            ambient: VecDeque::new(),
            seq: 0,
            ema_ms: 500.0,
            previous: None,
            rx: VecDeque::new(),
            tx: VecDeque::new(),
            last: None,
            held: false,
        }
    }
}

fn push<T>(deque: &mut VecDeque<T>, item: T) {
    if deque.len() >= HISTORY {
        deque.pop_front();
    }
    deque.push_back(item);
}

/// What the chart shows, for the pane's lower edge. Each sign says it without its colour too: the
/// noise by its height, a frame sent by its place (`push`).
pub(super) fn legend() -> Line<'static> {
    let t = theme();
    let entries = [
        (t.line, '▂', "quiet"),
        (t.cyan, '▅', "busy"),
        (t.bad, '█', "loud"),
        (t.good, '▪', "received"),
        (t.warn, '▀', "sent (top)"),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (color, sign, name) in entries {
        spans.push(Span::styled(format!("{sign} "), Style::new().fg(color)));
        spans.push(Span::styled(format!("{name} "), t.muted()));
    }
    Line::from(spans)
}

impl RadioChart {
    pub(super) fn push(&mut self, sample: RadioSample) {
        if self.held {
            return;
        }
        match sample {
            RadioSample::Ambient { rssi, channel } => {
                self.last = Some((rssi, channel));
                let now = Instant::now();
                if let Some(previous) = self.previous {
                    let d = now.duration_since(previous).as_millis() as f64;
                    if (50.0..=60_000.0).contains(&d) {
                        self.ema_ms = 0.8 * self.ema_ms + 0.2 * d;
                    }
                }
                self.previous = Some(now);
                self.seq += 1;
                push(&mut self.ambient, f64::from(rssi));
            }
            RadioSample::Rx { rssi, .. } => push(&mut self.rx, (self.seq, f64::from(rssi))),
            // A transmission has no RSSI of its own: its marks sit on a fixed lane, so they read
            // as activity, not as a measurement.
            RadioSample::Tx { .. } => push(&mut self.tx, (self.seq, -35.0)),
        }
    }

    pub(super) fn clear(&mut self) {
        self.ambient.clear();
        self.rx.clear();
        self.tx.clear();
    }

    /// Fill the chart with `readings`, and with marks on the readings they name, without the
    /// clock the event path measures.
    #[cfg(test)]
    pub(super) fn fill(&mut self, readings: impl Iterator<Item = f64>, rx: &[(u64, f64)], tx: &[(u64, f64)]) {
        self.ambient.extend(readings);
        self.seq = self.ambient.len() as u64;
        self.last = self.ambient.back().map(|v| (*v as i8, 3));
        self.rx.extend(rx);
        self.tx.extend(tx);
    }

    /// Draw it in `area` (the inside of its pane).
    pub(super) fn draw(&self, f: &mut Frame, area: Rect) {
        let t = theme();
        // The x axis is the READING INDEX (newest = 0), not wall-clock time. Clock-based
        // placement re-quantized jittery sample timestamps into columns differently as the
        // window slid, so history appeared to blend and jump. Indexed slots give every reading
        // one stable bar for its whole life, the level stays pixel-identical while it scrolls,
        // and the chart moves exactly one bar per reading; nothing animates between readings.
        //
        // Slots = the plot's column count; each reading owns BAR_STRIDE columns of it (bar +
        // gap), newest at the right edge. MUST equal the Chart's graph width EXACTLY: the canvas
        // maps x to a column as round((x−left)·(width−1)/span), which is 1:1 only when the
        // bounds span slots−1 units over exactly `slots` columns; one column off and the
        // rounding drifts, rendering ragged bars and gaps (seen 2026-07-13). ratatui-widgets 0.3
        // layout: left gutter = max(y-label width, first-x-label width − 1) + 1 for the axis
        // line (both terms held at 4 here: "-110" is 4 chars; the time labels are clamped to 5
        // below). The x-label and axis rows cost height only, never columns.
        let slots = usize::from(area.width.saturating_sub(5)).max(2);
        // Bar `back` fills columns x = -(back·BAR_STRIDE) .. and BAR_W-1 more to the left; only
        // bars whose left column still fits inside the plot are drawn.
        let bars = (slots + BAR_STRIDE - BAR_W) / BAR_STRIDE;
        let visible = self.ambient.len().min(bars);
        // Bottom-up bars: each reading's column pair is FILLED from the noise floor to its level
        // (stacked half-block points ~1 dBm apart), split into level buckets so channel energy
        // is readable as color, not just height (one style per dataset). Scatter on a Chart
        // rather than ratatui's BarChart: the Chart keeps the dBm axis, the measured time labels
        // and the rx/tx overlay.
        let mut quiet: Vec<(f64, f64)> = Vec::new();
        let mut busy: Vec<(f64, f64)> = Vec::new();
        let mut hot: Vec<(f64, f64)> = Vec::new();
        for (back, v) in self.ambient.iter().rev().take(visible).enumerate() {
            let bucket = if *v <= BUSY_DBM {
                &mut quiet
            } else if *v <= HOT_DBM {
                &mut busy
            } else {
                &mut hot
            };
            let top = v.clamp(MIN_DBM, MAX_DBM);
            for dx in 0..BAR_W {
                let x = -((back * BAR_STRIDE + dx) as f64);
                let mut y = MIN_DBM;
                while y < top {
                    bucket.push((x, y));
                    y += 1.0;
                }
                bucket.push((x, top)); // the exact top, wherever the 1 dBm steps landed
            }
        }
        // Marks ride the reading they arrived during, widened to the bar's columns so they cap
        // the bar they belong to.
        let newest = self.seq;
        let marks = |points: &VecDeque<(u64, f64)>| -> Vec<(f64, f64)> {
            points
                .iter()
                .filter(|(seq, _)| newest - seq < bars as u64)
                .flat_map(|(seq, v)| {
                    let back = (newest - seq) as usize;
                    (0..BAR_W).map(move |dx| (-((back * BAR_STRIDE + dx) as f64), *v))
                })
                .collect()
        };
        let rx = marks(&self.rx);
        let tx = marks(&self.tx);
        // Unnamed: the legend is on the pane's edge (`legend`), where it covers nothing.
        fn trace(data: &[(f64, f64)], color: Color) -> Dataset<'_> {
            Dataset::default()
                .marker(symbols::Marker::HalfBlock)
                .graph_type(GraphType::Scatter)
                .style(Style::new().fg(color))
                .data(data)
        }
        let mark = |color: Color| Style::new().fg(color).add_modifier(Modifier::BOLD);
        let datasets = vec![
            trace(&quiet, t.line),
            trace(&busy, t.cyan),
            trace(&hot, t.bad),
            trace(&rx, t.good).style(mark(t.good)),
            trace(&tx, t.warn).style(mark(t.warn)),
        ];
        let dim = |s: String| Span::styled(s, t.muted());
        // One reading per BAR_STRIDE columns; the time labels come from the MEASURED cadence, so
        // they stay honest for any device stats-period. Clamped to 5 characters: the FIRST x
        // label's width sets the chart's left gutter, and a wider one would break the exact
        // column mapping `slots` relies on.
        let window_s = (slots - 1) as f64 * self.ema_ms / (BAR_STRIDE as f64 * 1000.0);
        let ago = |s: f64| -> String {
            if s < 1000.0 {
                format!("-{s:.0}s")
            } else if s < 36_000.0 {
                format!("-{:.0}m", s / 60.0)
            } else {
                format!("-{:.0}h", s / 3600.0)
            }
        };
        let chart = Chart::new(datasets)
            .legend_position(None)
            .x_axis(
                Axis::default()
                    .style(Style::new().fg(t.line))
                    .bounds([-((slots - 1) as f64), 0.0])
                    .labels([dim(ago(window_s)), dim(ago(window_s / 2.0)), dim("now".into())]),
            )
            .y_axis(
                Axis::default()
                    .style(Style::new().fg(t.line))
                    .bounds([MIN_DBM, MAX_DBM])
                    .labels([dim("-110".into()), dim("-70".into()), dim("-30".into())]),
            );
        f.render_widget(chart, area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn plot(chart: &RadioChart, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| chart.draw(f, f.area())).unwrap();
        let cells = terminal.backend().buffer().content().to_vec();
        cells
            .chunks(usize::from(w))
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Equal readings make bars of two full columns with one between them, across the whole plot
    /// at any width: a lone `█`, a run of three or a double gap means the columns drifted (the
    /// plot is not as wide as `slots` says).
    #[test]
    fn bars_are_filled_and_evenly_spaced() {
        let mut chart = RadioChart::default();
        for _ in 0..80 {
            chart.push(RadioSample::Ambient {
                rssi: -60,
                channel: 5,
            });
        }
        for width in 40..80 {
            let plot = plot(&chart, width, 12);
            let row = plot.lines().rfind(|l| l.contains('█')).expect("a bar row");
            let start = row.find('█').unwrap();
            let end = row.rfind('█').unwrap() + '█'.len_utf8();
            let bars: Vec<&str> = row[start..end].split(' ').collect();
            assert!(bars.len() > 5, "{width}: {row:?}");
            assert!(bars.iter().all(|s| *s == "██"), "{width}: {row:?}");
        }
    }

    #[test]
    fn a_held_chart_takes_nothing_in() {
        let mut chart = RadioChart::default();
        chart.push(RadioSample::Ambient {
            rssi: -60,
            channel: 5,
        });
        chart.held = true;
        chart.push(RadioSample::Ambient {
            rssi: -50,
            channel: 5,
        });
        chart.push(RadioSample::Rx { node: 1, rssi: -60 });
        assert_eq!(
            (chart.ambient.len(), chart.rx.len(), chart.last),
            (1, 0, Some((-60, 5)))
        );
        chart.held = false;
        chart.push(RadioSample::Ambient {
            rssi: -50,
            channel: 5,
        });
        assert_eq!(chart.ambient.len(), 2);
        chart.clear();
        assert!(chart.ambient.is_empty());
    }
}
