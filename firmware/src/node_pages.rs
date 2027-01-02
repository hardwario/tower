//! The pages that the screen of every taf node needs beside its own, on the LCD Module: a menu with the
//! pairing, the node's addresses and the factory reset, and how a pairing goes.
//!
//! They are there because of the LCD Module: its buttons share the Core button's line, so its driver
//! takes the button and the runtime's gestures (the 5 s hold that pairs) have to be in a menu. An app
//! keeps a [`Pages`] beside what its own pages show, in the one cell its
//! [page-mode](crate::modules::lcd::init_paged) renderer reads:
//!
//! - its `render` asks [`Pages::render`] first, and draws its own page when that drew none;
//! - a button press goes to [`Pages::on_event`] while [`is_own`](Pages::is_own) says no; on its own page
//!   the app decides what a press does, and opens the menu with [`open_menu`](Pages::open_menu);
//! - its task passes on [`taf::pairing`]'s steps and calls
//!   [`on_timer`](Pages::on_timer) at the [`deadline`](Pages::deadline).
//!
//! The menu is the app's: its own items, then [`PAIR`], [`INFO`] and [`RESET`].

use embassy_time::{Duration, Instant};
use log::{info, warn};
use tower_hmi::fonts::spleen_8x16;
use tower_hmi::menu::{Item, Menu, MenuState, MenuStyle, Outcome, Values};
use tower_hmi::{Align, Canvas, Color, Font, Rect, TextStyle};

use crate::modules::lcd::{self, Button, Event, Kind, Lcd, Paged};
use crate::taf;

/// The menu and the node's addresses go back to the app's page after this long without input.
const IDLE: Duration = Duration::from_secs(30);

// The items' ids, out of the way of an app's own.
const PAIR_ID: u16 = 0xFF00;
const INFO_ID: u16 = 0xFF01;
const RESET_ID: u16 = 0xFF02;

/// The menu item that starts a pairing.
pub const PAIR: Item = Item::action("Pair", PAIR_ID);
/// The menu item that shows the node's addresses.
pub const INFO: Item = Item::action("Info", INFO_ID);
/// The menu item of the factory reset, which asks once more.
pub const RESET: Item = Item::submenu("Reset", &RESET_MENU);

static RESET_MENU: Menu = Menu::new(
    "Factory reset",
    &[Item::back("Cancel"), Item::action("Reset now", RESET_ID)],
);

/// The 8x16 letters, ASCII only (the degree sign is drawn: [`tower_hmi::value::unit`]).
pub static LETTERS: Font = spleen_8x16::with(&[&spleen_8x16::ASCII]);
/// Text in [`LETTERS`].
pub const SMALL: TextStyle = TextStyle::new(&LETTERS);
/// The left margin of text (the letters have no blank column on their left).
pub const LEFT: i32 = 2;
const MENU_STYLE: MenuStyle = MenuStyle::new(&LETTERS);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Own,
    Menu,
    Info,
    Notice(&'static str),
}

/// Which page is open, and the menu (see the [module docs](self)).
pub struct Pages {
    page: Page,
    menu: MenuState,
    /// When the open page gives way to the app's.
    until: Option<Instant>,
}

/// What a button press on one of these pages asks of the app.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// A value of the app's menu was changed (and written through its [`Values`]).
    Changed { id: u16, value: i32 },
    /// An action of the app's own was chosen.
    Action(u16),
    /// The factory reset was confirmed: [`factory_reset`].
    Reset,
}

impl Pages {
    /// The app's page, and `menu` for when it is asked for.
    pub const fn new(menu: &'static Menu) -> Self {
        Self {
            page: Page::Own,
            menu: MenuState::new(menu),
            until: None,
        }
    }

    /// Whether the app's own page is up.
    pub fn is_own(&self) -> bool {
        self.page == Page::Own
    }

    pub fn open_menu(&mut self) {
        self.menu.reset();
        self.open(Page::Menu, Some(IDLE));
    }

    fn open(&mut self, page: Page, for_: Option<Duration>) {
        self.page = page;
        self.until = for_.map(|d| Instant::now() + d);
    }

    /// When [`on_timer`](Self::on_timer) has something to do.
    pub fn deadline(&self) -> Option<Instant> {
        self.until
    }

    /// Close a page whose time is up.
    pub fn on_timer(&mut self) {
        if self.until.is_some_and(|t| t <= Instant::now()) {
            self.open(Page::Own, None);
        }
    }

    /// A pairing started or ended, whoever started it (the menu, `node pair`, the host over the cable): its
    /// page over whatever is open. "pairing" stays until the runtime reports the end (it always does), the
    /// outcome until a press or its time is up.
    pub fn on_pairing(&mut self, step: taf::Pairing) {
        match step {
            taf::Pairing::Started => self.open(Page::Notice("pairing"), None),
            taf::Pairing::Paired => self.open(Page::Notice("paired"), Some(IDLE)),
            taf::Pairing::Failed => self.open(Page::Notice("pairing failed"), Some(IDLE)),
        }
    }

    /// A button press on one of these pages.
    pub fn on_event(&mut self, ev: Event, values: &mut impl Values) -> Option<Ask> {
        if self.page != Page::Menu {
            if let Event::Button(_, Kind::Click | Kind::Hold) = ev {
                self.open(Page::Own, None);
            }
            return None;
        }
        let nav = lcd::default_nav(ev)?;
        self.until = Some(Instant::now() + IDLE);
        match self.menu.handle(nav, values)? {
            Outcome::Changed { id, value } => Some(Ask::Changed { id, value }),
            Outcome::Action(PAIR_ID) => {
                info!(target: "node", "pairing from the menu");
                taf::request_pairing();
                // At once; the runtime's steps follow (`on_pairing`).
                self.on_pairing(taf::Pairing::Started);
                None
            }
            Outcome::Action(INFO_ID) => {
                self.open(Page::Info, Some(IDLE));
                None
            }
            Outcome::Action(RESET_ID) => {
                self.open(Page::Notice("factory reset"), None);
                Some(Ask::Reset)
            }
            Outcome::Action(id) => Some(Ask::Action(id)),
            Outcome::Exit => {
                self.open(Page::Own, None);
                None
            }
        }
    }

    /// Draw the open page; `false`: it is the app's own, and nothing was drawn. `more` adds the app's lines
    /// to the page of the node's addresses, from the height it is given.
    pub fn render(
        &mut self,
        c: &mut Canvas<'_>,
        values: &impl Values,
        more: impl FnOnce(&mut Canvas<'_>, i32),
    ) -> bool {
        match self.page {
            Page::Own => return false,
            Page::Menu => self.menu.render(c, values, &MENU_STYLE),
            Page::Info => info_page(c, more),
            Page::Notice(text) => {
                c.clear(Color::White);
                c.text(64, 56, text, &SMALL.align(Align::Center));
            }
        }
        true
    }
}

/// Whether a press on an app's own page is the one that opens the menu: a hold, both buttons, or the Core
/// button.
pub fn opens_menu(button: Button, kind: Kind) -> bool {
    matches!(
        (button, kind),
        (_, Kind::Hold) | (Button::Both | Button::Core, Kind::Click)
    )
}

/// The height of a line on the page of the node's addresses.
pub const LINE: i32 = 18;

fn info_page(c: &mut Canvas<'_>, more: impl FnOnce(&mut Canvas<'_>, i32)) {
    c.clear(Color::White);
    c.fill_rect(Rect::new(0, 0, 128, 18), Color::Black);
    c.text(64, 1, "Info", &SMALL.inverted().align(Align::Center));
    c.text_fmt(LEFT, 24, format_args!("addr {:08x}", taf::addr()), &SMALL);
    match taf::gateway() {
        Some(gw) => c.text_fmt(LEFT, 24 + LINE, format_args!("gw   {gw:08x}"), &SMALL),
        None => c.text(LEFT, 24 + LINE, "not paired", &SMALL),
    };
    more(c, 24 + 2 * LINE);
}

/// [`Ask::Reset`]: show that it happens, then the reset (it ends in a reboot).
pub async fn factory_reset(lcd: &Lcd<Paged>) -> ! {
    warn!(target: "node", "factory reset from the menu, rebooting");
    lcd.show().await;
    taf::factory_reset().await
}
