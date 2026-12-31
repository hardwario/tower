//! Every effect over time, as text: a line is one moment, a word one pixel (`rrggbb`, `.` when it
//! is off). An effect rewritten for speed must still give the same light; accept a wanted change
//! with `INSTA_UPDATE=always cargo test -p tower-strip`.

use tower_strip::color::{BLUE, GREEN, RED, WHITE};
use tower_strip::palette::{LAVA, OCEAN, PARTY};
use tower_strip::{Balls, Fire, Frame, OFF, Rgb, Rng, Segment};

const N: usize = 12;
type Strip = Frame<N>;

/// A strip after each step of `draw`, which gets the frame as the step before left it.
fn film(steps: impl IntoIterator<Item = u32>, mut draw: impl FnMut(&mut Strip, u32)) -> String {
    let mut f = Strip::new();
    let mut out = String::new();
    for t in steps {
        draw(&mut f, t);
        let px = f.pixels().iter().map(|p| match *p {
            OFF => "   .  ".to_string(),
            Rgb { r, g, b } => format!("{r:02x}{g:02x}{b:02x}"),
        });
        let line = format!("{t:>5}: {}", px.collect::<Vec<_>>().join(" "));
        out += line.trim_end();
        out.push('\n');
    }
    out
}

/// A colour whose three parts differ, so that none stands in for another.
const WARM: Rgb = Rgb::new(255, 160, 40);

fn three(f: &mut Strip) {
    f.segments(&[Segment::new(3, RED), Segment::new(1, WARM), Segment::new(2, BLUE)]);
}

#[test]
fn compositions() {
    insta::assert_snapshot!("segments", film(0..1, |f, _| three(f)));
    insta::assert_snapshot!("gradient", film(0..1, |f, _| f.gradient(WARM, BLUE)));
    let at = [0, 100, 255];
    insta::assert_snapshot!("fill_palette", film(at, |f, t| f.fill_palette(&OCEAN, t as u8)));
    // From the same three runs each time.
    let faded = film([0, 1, 128, 254, 255], |f, t| {
        three(f);
        f.fade(t as u8);
    });
    insta::assert_snapshot!("fade", faded);
    let blurred = film([0, 1, 128, 255], |f, t| {
        three(f);
        f.blur(t as u8);
    });
    insta::assert_snapshot!("blur", blurred);
    let mirrored = film(0..1, |f, _| {
        three(f);
        f.mirror();
    });
    insta::assert_snapshot!("mirror", mirrored);
    let levels = [0, 1000, 5461, 5462, 30000, 65535];
    insta::assert_snapshot!("bar", film(levels, |f, t| f.bar(t as u16, GREEN, RED)));
    // Between the pixels, off either end, and over other light.
    let dots = film([0, 128, 700, 1100, 2944, 3072, 4000], |f, t| {
        f.fill(Rgb::new(0, 0, 200));
        f.dot(t as i32, 600, WARM);
        f.dot(1100, 1, WARM);
    });
    insta::assert_snapshot!("dot", dots);
}

#[test]
fn effects_of_one_colour() {
    let n = N as u32;
    insta::assert_snapshot!("color_wipe", film(0..n + 3, |f, t| f.color_wipe(WARM, t)));
    insta::assert_snapshot!("wipe_in_out", film(0..2 * n + 2, |f, t| f.wipe_in_out(WARM, t)));
    insta::assert_snapshot!("curtain", film(0..n + 2, |f, t| f.curtain(WARM, t)));
    insta::assert_snapshot!(
        "theater_chase",
        film([0, 1, 2, 3, 100], |f, t| f.theater_chase(WARM, t))
    );
    let waves = [0, 1, 4, 40, 64];
    insta::assert_snapshot!("running_lights", film(waves, |f, t| f.running_lights(WARM, t)));
    let breath = [0, 60, 128, 255, 256, 384, 511, 512, 572];
    insta::assert_snapshot!("breathe", film(breath, |f, t| f.breathe(WARM, t)));
    insta::assert_snapshot!("scanner", film(0..2 * n, |f, t| f.scanner(WARM, t, 5)));
    insta::assert_snapshot!("scanner_no_tail", film(9..14, |f, t| f.scanner(WARM, t, 0)));
    let moments = || (0..20).map(|t| t * 37);
    insta::assert_snapshot!("twinkle", film(moments(), |f, t| f.twinkle(WARM, t, 200)));
    insta::assert_snapshot!("twinkle_sparse", film(moments(), |f, t| f.twinkle(WARM, t, 20)));
}

#[test]
fn effects_of_many_colours() {
    let scroll = [0, 1, 21, 256, 300];
    insta::assert_snapshot!("rainbow", film(scroll, |f, t| f.rainbow(t)));
    insta::assert_snapshot!("palette_scroll", film(scroll, |f, t| f.palette_scroll(&PARTY, t)));
    let moments = || (0..12).map(|t| t * t * 3);
    insta::assert_snapshot!("candle", film(moments(), |f, t| f.candle(t)));
    insta::assert_snapshot!("plasma", film(moments(), |f, t| f.plasma(&LAVA, t)));
    let night = (0..=16).map(|t| t * 4095);
    insta::assert_snapshot!("sunrise", film(night, |f, t| f.sunrise(t as u16)));
}

/// The hands move smoothly over twelve faint hour marks; a line for each colour of light.
#[test]
fn clock_face() {
    let times = [
        (0, 0, 0),
        (3, 0, 0),
        (9, 30, 15),
        (15, 0, 59),
        (23, 59, 59),
        (25, 61, 62),
    ];
    let mut f = Frame::<36>::new();
    let mut out = String::new();
    for (h, m, s) in times {
        f.clock(h, m, s);
        out += &format!("{h}:{m:02}:{s:02}\n");
        for (i, name) in ["red", "green", "blue"].iter().enumerate() {
            let row = f.pixels().iter().map(|p| format!("{:02x}", [p.r, p.g, p.b][i]));
            out += &format!("{name:>6} {}\n", row.collect::<Vec<_>>().join(" "));
        }
    }
    insta::assert_snapshot!("clock", out);
}

#[test]
fn effects_that_keep_their_trail() {
    let mut rng = Rng::new(1);
    insta::assert_snapshot!("sparkle", film(0..12, |f, _| f.sparkle(WARM, &mut rng)));
    let mut rng = Rng::new(1);
    insta::assert_snapshot!("meteor", film(0..20, |f, t| f.meteor(WHITE, t, 3, &mut rng)));
    let mut rng = Rng::new(1);
    insta::assert_snapshot!(
        "meteor_smallest",
        film(0..3, |f, t| f.meteor(WHITE, t, 0, &mut rng))
    );
}

#[test]
fn effects_with_a_state() {
    let (mut fire, mut rng) = (Fire::<N>::new(), Rng::new(1));
    let burning = film(0..24, |f, _| {
        fire.step(&mut rng);
        fire.draw(f);
    });
    insta::assert_snapshot!("fire", burning);

    // Two balls, 40 ms a line: up, back on the floor, and the bounce after it.
    let mut balls = Balls::new(N, 400, [RED, GREEN]);
    let bouncing = film(0..45, |f, t| {
        balls.step(if t == 0 { 0 } else { 40 });
        balls.draw(f);
    });
    insta::assert_snapshot!("balls", bouncing);
}

/// A stall of any length counts as 100 ms, so no ball falls through the floor.
#[test]
fn balls_outlive_a_stall() {
    let balls = || Balls::new(N, 5000, [RED, GREEN]);
    let (mut stalled, mut stepped) = (balls(), balls());
    for _ in 0..200 {
        stalled.step(60_000);
        stepped.step(100);
        for k in 0..2 {
            assert_eq!(stalled.height_256(k), stepped.height_256(k));
        }
    }
}
