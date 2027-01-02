//! The climate node's screen on the LCD Module, in page mode: the values the node has, three on a page.
//!
//! ```text
//!  Climate                    1/2      "not paired" in place of the name; the page, if there are more
//!  ---------------------------------
//!  Temp.                 2 1 . 5
//!  °C
//!  Humidity                  4 5
//!  %
//!  CO2                     6 4 0
//!  ppm
//! ```
//!
//! The left and the right button turn the pages. The menu, the node's addresses, the pairing and the
//! factory reset are [`tower::node_pages`]'.

use core::cell::RefCell;

use embassy_executor::Spawner;
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_time::Timer;
use log::warn;
use tower::hmi::fonts::SPLEEN_16X32_NUMERIC;
use tower::hmi::menu::{Item, Menu, Table};
use tower::hmi::value::{self, Value};
use tower::hmi::{Align, Canvas, Color, Rect, TextStyle};
use tower::i2c::I2cBus;
use tower::modules::lcd::{self, Button, Event, Kind, Lcd, Paged};
use tower::node_pages::{self as pages, LEFT, Pages, SMALL};
use tower::taf;

use super::{Last, NEWS, last};

const DIGITS: TextStyle = TextStyle::new(&SPLEEN_16X32_NUMERIC);
/// Values on a page, and the height of each under the status line.
const ROWS: usize = 3;
const ROW: i32 = 36;
const TOP: i32 = 20;

static MENU: Menu = Menu::new(
    "Climate",
    &[pages::PAIR, pages::INFO, pages::RESET, Item::back("Back")],
);

/// What the screen shows, taken over between two shows: a show draws it band by band.
struct View {
    last: Option<Last>,
    /// The Core Module's temperature, for a node without another thermometer.
    system: Option<i32>,
    paired: bool,
    /// The page of values, from 0.
    page: usize,
}

struct Screen {
    view: View,
    pages: Pages,
}

static SCREEN: Mutex<ThreadModeRawMutex, RefCell<Screen>> = Mutex::new(RefCell::new(Screen {
    view: View {
        last: None,
        system: None,
        paired: false,
        page: 0,
    },
    pages: Pages::new(&MENU),
}));

/// `value` in steps of `by`, rounded half away from zero.
fn rounded(value: i32, by: i32) -> i32 {
    (value + value.signum() * by / 2) / by
}

impl View {
    /// The values there are, the most wanted first.
    fn values(&self) -> impl Iterator<Item = Value<'static>> {
        let show = |name, value: Option<i32>, by, decimals, unit| {
            value.map(|value| Value {
                name,
                value: rounded(value, by),
                decimals,
                unit,
            })
        };
        let last = self.last.as_ref();
        let of = |f: fn(&Last) -> Option<i32>| last.and_then(f);
        let temperature = of(|l| {
            let r = &l.readings;
            r.temperature.or(r.hygrometer_temperature).map(i32::from)
        });
        [
            show("Temp.", temperature.or(self.system), 10, 1, "°C"),
            show("Humidity", of(|l| l.readings.humidity.map(i32::from)), 10, 0, "%"),
            show("CO2", of(|l| l.co2.map(i32::from)), 1, 0, "ppm"),
            show("VOC", of(|l| l.tvoc.map(i32::from)), 1, 0, "ppb"),
            show("Press.", of(|l| l.readings.pressure.map(i32::from)), 10, 0, "hPa"),
            show(
                "Light",
                of(|l| l.readings.illuminance.map(|v| v as i32)),
                10,
                0,
                "lx",
            ),
        ]
        .into_iter()
        .flatten()
    }

    fn page_count(&self) -> usize {
        self.values().count().div_ceil(ROWS).max(1)
    }

    fn turn(&mut self, by: usize) {
        let n = self.page_count();
        self.page = (self.page.min(n - 1) + by) % n;
    }

    fn draw(&self, c: &mut Canvas<'_>) {
        c.clear(Color::White);
        c.text(
            LEFT,
            0,
            if self.paired { "Climate" } else { "not paired" },
            &SMALL,
        );
        let n = self.page_count();
        // A sensor that went away may have taken the page with it.
        let page = self.page.min(n - 1);
        if n > 1 {
            let right = SMALL.align(Align::Right);
            c.text_fmt(126, 0, format_args!("{}/{n}", page + 1), &right);
        }
        c.hline(0, 17, 128, Color::Black);
        for (i, v) in self.values().skip(page * ROWS).take(ROWS).enumerate() {
            let area = Rect::new(LEFT, TOP + i as i32 * ROW, 124, ROW);
            value::row(c, area, &v, &SMALL, &DIGITS);
        }
    }
}

/// The page-mode renderer: the whole screen, from [`SCREEN`].
fn render(c: &mut Canvas<'_>) {
    SCREEN.lock(|s| {
        let Screen { view, pages } = &mut *s.borrow_mut();
        if !pages.render(c, &Table::new([]), |_, _| {}) {
            view.draw(c);
        }
    })
}

/// Start the LCD driver in page mode, and the screen's task.
pub async fn start(spawner: Spawner, res: lcd::Resources, bus: I2cBus) {
    match lcd::init_paged(spawner, res, bus, lcd::Config::default(), render).await {
        Ok(lcd) => spawner.spawn(task(lcd).unwrap()),
        Err(_) => warn!(target: "lcd", "not started: the node runs without its screen"),
    }
}

#[embassy_executor::task]
async fn task(lcd: Lcd<Paged>) {
    loop {
        SCREEN.lock(|s| {
            let v = &mut s.borrow_mut().view;
            v.last = Some(last());
            v.system = taf::temperature();
            v.paired = taf::paired();
        });
        lcd.show().await;
        let close = async {
            match SCREEN.lock(|s| s.borrow().pages.deadline()) {
                Some(t) => Timer::at(t).await,
                None => core::future::pending().await,
            }
        };
        match select4(NEWS.wait(), lcd.next_event(), taf::pairing(), close).await {
            Either4::First(()) => {}
            Either4::Second(ev) => {
                if SCREEN.lock(|s| on_event(&mut s.borrow_mut(), ev)) == Some(pages::Ask::Reset) {
                    pages::factory_reset(&lcd).await
                }
            }
            Either4::Third(step) => SCREEN.lock(|s| s.borrow_mut().pages.on_pairing(step)),
            Either4::Fourth(()) => SCREEN.lock(|s| s.borrow_mut().pages.on_timer()),
        }
    }
}

/// A button press: on the values it turns the page or opens the menu.
fn on_event(s: &mut Screen, ev: Event) -> Option<pages::Ask> {
    if !s.pages.is_own() {
        return s.pages.on_event(ev, &mut Table::new([]));
    }
    match ev {
        Event::Button(Button::Left, Kind::Click) => s.view.turn(s.view.page_count() - 1),
        Event::Button(Button::Right, Kind::Click) => s.view.turn(1),
        Event::Button(button, kind) if pages::opens_menu(button, kind) => s.pages.open_menu(),
        _ => {}
    }
    None
}
