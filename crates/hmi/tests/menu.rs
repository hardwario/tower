//! What a menu looks like and how it moves, as pictures: one character is two pixels, one above
//! the other. Accept a wanted change with `INSTA_UPDATE=always cargo test -p tower-hmi`.

use tower_hmi::menu::{Item, MAX_DEPTH, Menu, MenuState, MenuStyle, Nav, Outcome, Table, Values};
use tower_hmi::{Color, Frame, Rect, fonts};

const HEAT: u16 = 1;
const TARGET: u16 = 2;
const MODE: u16 = 3;
const OFFSET: u16 = 4;

static MORE: Menu = Menu::new("More", &[Item::toggle("Heat", HEAT), Item::back("Back")]);
static ROOT: Menu = Menu::new(
    "Menu",
    &[
        Item::number("Set", TARGET, 50, 300, 5).decimals(1).unit("C"),
        Item::choice("Mode", MODE, &["off", "eco"]),
        Item::submenu("More", &MORE),
        Item::action("Go", 42),
        Item::number("A long label", OFFSET, -9, 9, 1),
        Item::toggle("Heat", HEAT),
        Item::action("End", 43),
    ],
);

fn values() -> Table<4> {
    Table::new([(HEAT, 1), (TARGET, 215), (MODE, 1), (OFFSET, -3)])
}

type Screen = Frame<9, 72>;

/// The top `h` lines of the screen, two in a row of characters.
fn picture(f: &mut Screen, h: i32) -> String {
    let c = f.canvas();
    let row = |y| {
        let cell = |x| match (c.get_pixel(x, y), c.get_pixel(x, y + 1)) {
            (true, true) => '█',
            (true, false) => '▀',
            (false, true) => '▄',
            (false, false) => ' ',
        };
        (0..72).map(cell).collect::<String>() + "|\n"
    };
    (0..h).step_by(2).map(row).collect()
}

/// `m` drawn over a screen that was all ink: whatever a menu leaves alone shows.
fn drawn(m: &mut MenuState, area: Rect) -> String {
    let mut f = Screen::new();
    f.canvas().clear(Color::Black);
    m.render_in(
        &mut f.canvas(),
        area,
        &values(),
        &MenuStyle::new(&fonts::SPLEEN_5X8),
    );
    picture(&mut f, 72)
}

/// Four of the seven items fit, so there is a scroll bar.
const AREA: Rect = Rect::new(2, 4, 66, 54);

fn after(moves: &[Nav]) -> MenuState {
    let mut m = MenuState::new(&ROOT);
    for nav in moves {
        m.handle(*nav, &mut values());
    }
    m
}

#[test]
fn a_menu_and_its_scroll_bar() {
    insta::assert_snapshot!("menu_top", drawn(&mut after(&[]), AREA));
    // The fourth item is still in view, the fifth scrolls the list by one.
    insta::assert_snapshot!("menu_scrolled", drawn(&mut after(&[Nav::Next; 4]), AREA));
    insta::assert_snapshot!("menu_end", drawn(&mut after(&[Nav::Prev]), AREA));
}

/// The list moves only when the selection would leave it, on either side.
#[test]
fn scrolling_follows_the_selection() {
    let mut m = after(&[]);
    let mut tops = Vec::new();
    for nav in [[Nav::Next; 7], [Nav::Prev; 7]].concat() {
        let before = drawn(&mut m, AREA);
        m.handle(nav, &mut values());
        let after = drawn(&mut m, AREA);
        // The last column of the bar's thumb tells where the list is.
        let bar = |p: &str| p.lines().map(|l| l.chars().nth(64)).collect::<Vec<_>>();
        tops.push((m.selected(), bar(&before) != bar(&after)));
    }
    let moved: Vec<usize> = tops.iter().filter(|t| t.1).map(|t| t.0).collect();
    assert_eq!(moved, [4, 5, 6, 0, 6, 2, 1, 0], "{tops:?}");
}

#[test]
fn a_value_being_edited() {
    let mut m = after(&[Nav::Enter, Nav::Next]);
    assert_eq!(m.editing(), Some(220));
    insta::assert_snapshot!("menu_edit", drawn(&mut m, AREA));
}

/// Just as many items as rows: no scroll bar, and a label without a value has the whole row. The
/// last row is edited, so nothing is drawn over what would reach below it.
#[test]
fn a_menu_that_just_fits() {
    static FULL: Menu = Menu::new(
        "Full",
        &[
            Item::action("Restart node", 1),
            Item::toggle("Off", 9),
            Item::action("Go", 2),
            Item::number("Zero", 9, -9, 9, 1).decimals(1),
        ],
    );
    let mut m = MenuState::new(&FULL);
    insta::assert_snapshot!("menu_fits", drawn(&mut m, AREA));
    m.handle(Nav::Prev, &mut values());
    m.handle(Nav::Enter, &mut values());
    assert_eq!(m.editing(), Some(0));
    insta::assert_snapshot!("menu_fits_edit", drawn(&mut m, AREA));
}

/// Everything fits: no scroll bar; one level down, so the title has its back marker.
#[test]
fn a_submenu() {
    let mut m = after(&[Nav::Next, Nav::Next, Nav::Enter, Nav::Next]);
    assert_eq!((m.depth(), m.selected()), (2, 1));
    let mut f = Screen::new();
    let style = MenuStyle::new(&fonts::SPLEEN_5X8)
        .title_font(&fonts::SPLEEN_6X12)
        .row_gap(4);
    m.render(&mut f.canvas(), &values(), &style);
    insta::assert_snapshot!("menu_submenu", picture(&mut f, 48));

    m.reset();
    assert_eq!((m.depth(), m.selected(), m.menu().title), (1, 0, "Menu"));
    // Neither the selection, nor the place in the list, nor an edit survives a reset.
    for mut m in [after(&[Nav::Prev]), after(&[Nav::Enter])] {
        drawn(&mut m, AREA);
        m.reset();
        assert_eq!(m.editing(), None);
        assert_eq!(drawn(&mut m, AREA), drawn(&mut after(&[]), AREA));
    }
}

/// A menu that opens itself stops at the deepest level instead of running over its stack.
#[test]
fn nesting_has_an_end() {
    static LOOP: Menu = Menu::new("Loop", &[Item::submenu("Again", &LOOP)]);
    let mut m = MenuState::new(&LOOP);
    for depth in 2..=MAX_DEPTH + 3 {
        assert_eq!(m.handle(Nav::Enter, &mut values()), None);
        assert_eq!(m.depth(), depth.min(MAX_DEPTH));
    }
    for depth in (1..MAX_DEPTH).rev() {
        assert_eq!(m.handle(Nav::Back, &mut values()), None);
        assert_eq!(m.depth(), depth);
    }
    assert_eq!(m.handle(Nav::Back, &mut values()), Some(Outcome::Exit));
}

/// A menu without items can only be left, and nothing in it draws or divides by zero.
#[test]
fn an_empty_menu() {
    static EMPTY: Menu = Menu::new("Empty", &[]);
    let mut m = MenuState::new(&EMPTY);
    for nav in [Nav::Prev, Nav::Next, Nav::Enter] {
        assert_eq!(m.handle(nav, &mut values()), None);
    }
    drawn(&mut m, AREA);
    assert_eq!(m.handle(Nav::Back, &mut values()), Some(Outcome::Exit));
}

/// What isn't in range is put there when its editing begins, and a choice the application
/// stored wrongly shows as unknown.
#[test]
fn values_out_of_range() {
    let mut v = Table::new([(TARGET, 5000), (MODE, 7)]);
    let mut m = MenuState::new(&ROOT);
    m.handle(Nav::Enter, &mut v);
    assert_eq!(m.editing(), Some(300));
    m.handle(Nav::Back, &mut v);
    m.handle(Nav::Next, &mut v);
    m.handle(Nav::Enter, &mut v);
    assert_eq!(m.editing(), Some(1));
    m.handle(Nav::Next, &mut v);
    assert_eq!(m.editing(), Some(0), "around the end");
    assert_eq!(
        m.handle(Nav::Enter, &mut v),
        Some(Outcome::Changed { id: MODE, value: 0 })
    );
    assert_eq!((v.get(MODE), v.get(TARGET), v.get(99)), (0, 5000, 0));
}
