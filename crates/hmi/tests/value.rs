//! What a screen of measured values looks like, as pictures: one character is two pixels, one above
//! the other. Accept a wanted change with `INSTA_UPDATE=always cargo test -p tower-hmi`.

use tower_hmi::value::{self, Value};
use tower_hmi::{Canvas, Color, Frame, Rect, TextStyle, fonts};

const LETTERS: TextStyle = TextStyle::new(&fonts::SPLEEN_8X16);
const DIGITS: TextStyle = TextStyle::new(&fonts::SPLEEN_16X32_NUMERIC);

type Screen = Frame<16, 128>;

/// The top `h` lines of the screen, two in a row of characters.
fn picture(h: i32, draw: impl FnOnce(&mut Canvas<'_>)) -> String {
    let mut f = Screen::new();
    draw(&mut f.canvas());
    let c = f.canvas();
    let row = |y| {
        let cell = |x| match (c.get_pixel(x, y), c.get_pixel(x, y + 1)) {
            (true, true) => '█',
            (true, false) => '▀',
            (false, true) => '▄',
            (false, false) => ' ',
        };
        (0..128).map(cell).collect::<String>().trim_end().to_string() + "\n"
    };
    (0..h).step_by(2).map(row).collect()
}

/// The widest number of each kind stays clear of its name and its unit.
#[test]
fn rows_of_values() {
    let rows = [
        ("Temp", -123, 1, "°C"),
        ("Light", 83_865, 0, "lx"),
        ("TVOC", 7, 0, "ppb"),
    ];
    let got = picture(108, |c| {
        for (i, (name, value, decimals, unit)) in rows.into_iter().enumerate() {
            let area = Rect::new(2, 36 * i as i32, 124, 36);
            let v = Value {
                name,
                value,
                decimals,
                unit,
            };
            value::row(c, area, &v, &LETTERS, &DIGITS);
        }
    });
    insta::assert_snapshot!("rows", got);
}

/// The point's cell is narrow, the zeros after the point stay, and the sign is there without a whole part.
#[test]
fn numbers_with_decimals() {
    let got = picture(64, |c| {
        let left = value::number(c, 126, 0, 2105, 2, &DIGITS);
        assert_eq!(left, 126 - 4 * 16 - 6);
        let left = value::number(c, 126, 32, -5, 2, &DIGITS);
        assert_eq!(left, 126 - 4 * 16 - 6);
    });
    insta::assert_snapshot!("numbers", got);
}

/// In the style's color: on a dark field nothing of it is missing.
#[test]
fn the_degree_sign_is_drawn_in_the_style() {
    let light = picture(16, |c| {
        value::unit(c, 0, 0, "°C", &LETTERS);
    });
    let dark = picture(16, |c| {
        c.clear(Color::Black);
        let right = value::unit(c, 0, 0, "°C", &LETTERS.color(Color::White));
        assert_eq!(right, 15);
        c.fill_rect(Rect::new(0, 0, 128, 16), Color::Invert);
    });
    assert_eq!(light, dark);
    assert!(light.contains('█'));
}
