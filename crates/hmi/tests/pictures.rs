//! What the drawing primitives draw, as pictures.

use tower_hmi::{Color, Frame, Rect, Rotation, TextStyle, fonts};

/// Draw on a 24 x 12 corner of a frame; `#` is ink.
fn picture(draw: impl FnOnce(&mut tower_hmi::Canvas<'_>)) -> String {
    let mut frame: Frame<4, 16> = Frame::new();
    let mut c = frame.canvas();
    draw(&mut c);
    (0..12)
        .map(|y| {
            let row: String = (0..24)
                .map(|x| if c.get_pixel(x, y) { '#' } else { '.' })
                .collect();
            format!("{}\n", row.trim_end_matches('.'))
        })
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Both ends included, steep and flat, drawn from either end.
#[test]
fn lines_in_every_direction() {
    let got = picture(|c| {
        c.line(0, 0, 9, 3, Color::Black);
        c.line(23, 0, 14, 3, Color::Black);
        c.line(0, 11, 3, 4, Color::Black);
        c.line(8, 4, 5, 11, Color::Black);
        c.line(12, 10, 12, 5, Color::Black);
        c.line(22, 6, 15, 6, Color::Black);
        c.line(15, 11, 18, 8, Color::Black);
        c.line(20, 9, 20, 9, Color::Black);
    });
    let want = [
        "##....................##",
        "..###..............###",
        ".....###........###",
        "........##....##",
        "...#....#",
        "...#....#...#",
        "..#....#....#..########",
        "..#....#....#",
        ".#....#.....#.....#",
        ".#....#.....#....#..#",
        "#....#......#...#",
        "#....#.........#",
    ];
    assert_eq!(got, want.join("\n"), "\n{got}");
}

/// A radius too large is the largest that fits.
#[test]
fn rectangles_and_rounded_corners() {
    let got = picture(|c| {
        c.rect(Rect::new(0, 0, 7, 5), Color::Black);
        c.round_rect(Rect::new(9, 0, 9, 7), 2, Color::Black);
        c.round_rect(Rect::new(0, 7, 8, 5), 9, Color::Black);
        c.rect(Rect::new(20, 1, 1, 1), Color::Black);
        c.rect(Rect::new(22, 0, 2, 3), Color::Black);
        c.fill_round_rect(Rect::new(10, 8, 9, 4), 1, Color::Black);
        c.vline(21, 6, 4, Color::Black);
    });
    let want = [
        "#######...#######.....##",
        "#.....#..#.......#..#.##",
        "#.....#..#.......#....##",
        "#.....#..#.......#",
        "#######..#.......#",
        ".........#.......#",
        "..........#######....#",
        ".######..............#",
        "#......#..#########..#",
        "#......#..#########..#",
        "#......#..#########",
        ".######...#########",
    ];
    assert_eq!(got, want.join("\n"), "\n{got}");
}

/// The largest radius that fits a side of even length, and of odd.
#[test]
fn the_largest_radius() {
    let got = picture(|c| {
        c.round_rect(Rect::new(0, 0, 7, 6), 99, Color::Black);
        c.round_rect(Rect::new(8, 0, 7, 7), 99, Color::Black);
        c.fill_round_rect(Rect::new(16, 0, 7, 6), 99, Color::Black);
    });
    let want = [
        ".#####....###....#####",
        "#.....#..#...#..#######",
        "#.....#.#.....#.#######",
        "#.....#.#.....#.#######",
        "#.....#.#.....#.#######",
        ".#####...#...#...#####",
        "..........###",
    ];
    assert_eq!(got, want.join("\n"), "\n{got}");
}

/// A radius of 0 is one pixel, a negative one is nothing.
#[test]
fn circles() {
    let got = picture(|c| {
        c.circle(5, 5, 5, Color::Black);
        c.fill_circle(15, 4, 4, Color::Black);
        c.invert_rect(Rect::new(14, 3, 3, 3));
        c.circle(21, 2, 1, Color::Black);
        c.circle(21, 6, 0, Color::Black);
        c.fill_circle(21, 9, 2, Color::Black);
        c.circle(12, 11, -1, Color::Black);
    });
    let want = [
        "...#####.....#####",
        "..#.....#...#######.###",
        ".#.......#.##########.#",
        "#.........####...######",
        "#.........####...###",
        "#.........####...###",
        "#.........##########.#",
        "#.........#.#######.###",
        ".#.......#...#####.#####",
        "..#.....#..........#####",
        "...#####...........#####",
        "....................###",
    ];
    assert_eq!(got, want.join("\n"), "\n{got}");
}

/// Width and height swap with a quarter turn, on a panel that is not square; a drawing reads back the
/// same in every rotation.
#[test]
fn a_panel_that_is_not_square_turns_too() {
    let draw = |rot| {
        let mut frame: Frame<4, 16> = Frame::new();
        frame.set_rotation(rot);
        let mut c = frame.canvas();
        assert_eq!(c.rotation(), rot);
        // The rightmost column and the bottom row exist, the ones after them do not.
        let (w, h) = (c.width(), c.height());
        assert_eq!(c.bounds(), Rect::new(0, 0, w, h));
        c.rect(c.bounds(), Color::Black);
        assert!(c.get_pixel(w - 1, h - 1) && !c.get_pixel(w, h - 1) && !c.get_pixel(w - 1, h));
        c.clear(Color::White);
        c.text(1, 2, "7", &TextStyle::new(&fonts::SPLEEN_5X8));
        c.fill_rect(Rect::new(9, 1, 5, 10), Color::Black);
        let read: Vec<bool> = (0..16 * 16).map(|i| c.get_pixel(i % 16, i / 16)).collect();
        ((w, h), read)
    };
    let (size, upright) = draw(Rotation::R0);
    assert_eq!(size, (32, 16));
    for (rot, want) in [
        (Rotation::R90, (16, 32)),
        (Rotation::R180, (32, 16)),
        (Rotation::R270, (16, 32)),
    ] {
        let (size, turned) = draw(rot);
        assert_eq!(size, want, "{rot:?}");
        assert!(turned == upright, "{rot:?}");
    }
}

/// A row is marked for the driver when any of its bytes changed, the first, a middle or the last one,
/// and not when none did.
#[test]
fn a_change_in_any_byte_marks_the_row() {
    let bar = Rect::new(4, 3, 24, 1); // the bytes 0 to 3 of row 3
    for changed in [Some(5), Some(12), Some(20), Some(27), None] {
        let mut frame: Frame<4, 16> = Frame::new();
        frame.canvas().fill_rect(bar, Color::Black);
        if let Some(x) = changed {
            frame.canvas().pixel(x, 3, Color::White);
        }
        frame.clear_all_dirty();
        frame.canvas().fill_rect(bar, Color::Black);
        assert_eq!(frame.any_dirty(), changed.is_some(), "a hole at {changed:?}");
    }
    let mut frame: Frame<4, 16> = Frame::new();
    frame.canvas().fill_rect(Rect::new(9, 5, 3, 1), Color::Black);
    assert_eq!(frame.dirty_rows().collect::<Vec<_>>(), [5], "inside one byte");
}

/// Text and images go to the frame a byte at a time where they can; a clip narrower than the image
/// holds also where the image starts at its left edge.
#[test]
fn an_image_wider_than_the_clip_stays_inside() {
    static WIDE: tower_hmi::Image = tower_hmi::Image::new(16, 2, &[0xFF; 4]);
    for x in [0, 1, 5] {
        let got = picture(|c| {
            let clip = Rect::new(x, 0, 6, 2);
            c.with_clip(clip, |c| c.image(x, 0, &WIDE, Color::Black, None));
        });
        let row = format!("{}######", ".".repeat(x as usize));
        assert_eq!(got, format!("{row}\n{row}"), "from column {x}");
    }
}

/// A character that changed in one of its two bytes only is still sent to the display.
#[test]
fn text_that_changed_in_one_byte_marks_its_rows() {
    let opaque = TextStyle::new(&fonts::SPLEEN_8X16).opaque();
    for hole in [5, 11] {
        let mut frame: Frame<4, 16> = Frame::new();
        frame.canvas().text(4, 0, "\u{0023}", &opaque);
        let row = (0..16)
            .find(|&y| {
                let c = frame.canvas();
                (4..8).any(|x| c.get_pixel(x, y)) && (8..12).any(|x| c.get_pixel(x, y))
            })
            .expect("a row with ink in both bytes");
        frame.canvas().pixel(hole, row, Color::Invert);
        frame.clear_all_dirty();
        frame.canvas().text(4, 0, "\u{0023}", &opaque);
        assert!(frame.any_dirty(), "column {hole}");
    }
}
