//! What a front end follows as it comes: numbered lines, the last of which are kept. A front end that missed
//! some sees it by the numbers and reads them again.

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// The lines kept of a log.
pub(crate) const LINES: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Line<T> {
    pub seq: u64,
    pub ts_ms: u64,
    #[serde(flatten)]
    pub what: T,
}

/// The last [`LINES`] of them, oldest first.
pub(crate) struct Lines<T> {
    kept: VecDeque<Line<T>>,
    last: u64,
}

impl<T> Default for Lines<T> {
    fn default() -> Self {
        Self {
            kept: VecDeque::new(),
            last: 0,
        }
    }
}

impl<T: Clone> Lines<T> {
    /// Number and keep what is new, each with its time; answers it as kept.
    pub(crate) fn push(&mut self, new: impl IntoIterator<Item = (u64, T)>) -> Vec<Line<T>> {
        let numbered = new.into_iter().map(|(ts_ms, what)| {
            self.last += 1;
            let line = Line {
                seq: self.last,
                ts_ms,
                what,
            };
            if self.kept.len() == LINES {
                self.kept.pop_front();
            }
            self.kept.push_back(line.clone());
            line
        });
        numbered.collect()
    }

    /// What the newest line that `is` it says.
    pub(crate) fn last(&self, is: impl Fn(&T) -> bool) -> Option<&T> {
        self.kept.iter().rev().map(|l| &l.what).find(|what| is(what))
    }

    /// The lines after number `after` (all with `None`), oldest first.
    pub(crate) fn since(&self, after: Option<u64>) -> Vec<Line<T>> {
        let after = after.unwrap_or(0);
        self.kept.iter().filter(|l| l.seq > after).cloned().collect()
    }
}

/// The time of a line that comes now.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_numbered_and_the_last_are_kept() {
        let mut lines = Lines::default();
        let new = |n: usize| (0..n).map(|i| (i as u64, i));
        let seqs = |lines: &[Line<usize>]| lines.iter().map(|l| l.seq).collect::<Vec<_>>();
        assert_eq!(seqs(&lines.push(new(2))), [1, 2]);
        lines.push(new(LINES));
        assert_eq!(lines.since(None).len(), LINES);
        assert_eq!(seqs(&lines.since(Some(LINES as u64 + 1))), [LINES as u64 + 2]);
    }
}
