//! Measured values on a screen: a number in large digits, its name and its unit in letters.
//!
//! The digits' font needs `0` to `9`, `-` and `.` only (the 16x32 one on a 128 pixel screen), the
//! letters' ASCII: the degree sign is drawn, which saves that font its Latin-1 block.

use crate::canvas::{Align, Canvas, TextStyle};
use crate::geom::Rect;

/// A value with its name and its unit, as [`row`] shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Value<'a> {
    pub name: &'a str,
    /// The number, in units of its last decimal.
    pub value: i32,
    pub decimals: u8,
    pub unit: &'a str,
}

/// Draw `value` (in units of its last decimal) in digits, its right edge at `right` and its top at `y`.
/// The point's cell is narrowed: a monospaced font leaves most of it blank. Returns the left edge.
pub fn number(c: &mut Canvas<'_>, right: i32, y: i32, value: i32, decimals: u8, style: &TextStyle) -> i32 {
    let style = style.align(Align::Right);
    if decimals == 0 {
        return c.text_fmt(right, y, format_args!("{value}"), &style).x;
    }
    let digit = i32::from(style.font.width);
    let point = digit * 3 / 8;
    let one = 10u32.saturating_pow(u32::from(decimals));
    let (whole, fraction) = (value.unsigned_abs() / one, value.unsigned_abs() % one);
    let width = usize::from(decimals);
    c.text_fmt(right, y, format_args!("{fraction:0width$}"), &style);
    let right = right - i32::from(decimals) * digit;
    c.text(right + (digit - point) / 2, y, ".", &style);
    let sign = if value < 0 { "-" } else { "" };
    c.text_fmt(right - point, y, format_args!("{sign}{whole}"), &style)
        .x
}

/// Draw a unit in letters from `(x, y)`, the degree sign as a ring (the letters may lack it). Returns the
/// right edge.
pub fn unit(c: &mut Canvas<'_>, x: i32, y: i32, unit: &str, style: &TextStyle) -> i32 {
    let (x, rest) = match unit.strip_prefix('°') {
        Some(rest) => {
            c.circle(x + 3, y + i32::from(style.font.height) / 4, 2, style.color);
            (x + 7, rest)
        }
        None => (x, unit),
    };
    c.text(x, y, rest, style).right().max(x)
}

/// Draw `v` into `area`: its number at the right, its name at the top left, its unit under the name.
pub fn row(c: &mut Canvas<'_>, area: Rect, v: &Value<'_>, letters: &TextStyle, digits: &TextStyle) {
    let gap = |h: u8| (area.h - i32::from(h)).max(0) / 2;
    let line = i32::from(letters.font.height);
    let top = area.y + gap(2 * letters.font.height);
    c.text(area.x, top, v.name, letters);
    unit(c, area.x, top + line, v.unit, letters);
    number(
        c,
        area.right(),
        area.y + gap(digits.font.height),
        v.value,
        v.decimals,
        digits,
    );
}
