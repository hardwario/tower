//! The shell over the framed console, with TAB completion answered by the device: a command tree that
//! an app extends, and the commands for its [`settings`](mod@crate::settings).
//!
//! [`serve`] ([`app!`](crate::app) calls it) keeps the app's command tree in a static and spawns a
//! small **shell drain task**. The console [`manager`](crate::console::manager) owns the RX half and
//! copies each decoded shell frame into its [`SHELL_RX`](crate::console::SHELL_RX) channel; the
//! drain task dispatches from there (so the console depends only on `tower-protocol`, never
//! calling up into the shell). It handles two request types against one command tree:
//!   * `ShellCommand` → walk the tree → run the command's handler → `ShellResponse`;
//!   * `ShellComplete` → walk the tree **to the cursor** → `ShellCompletions`.
//!
//! Because dispatch runs on its own task (not inline on the RX loop), a slow handler does not
//! stall RX draining, but handlers should still be short, and their
//! `ShellResponse`s go through the bounded console TX ring. Not a place for long-running work.
//!
//! Both use the same tokenizer + [`resolve`] walk, so completion can never suggest
//! something execution won't accept.
//!
//! ## Extending it (apps)
//! App commands merge into the SDK tree **at every level**: drop a command into an
//! existing menu (`system hello`) or grow your own nested subtree (`radio test ping`).
//! ```ignore
//! fn cmd_hi(ctx: &mut shell::Ctx, _args: &[&str]) -> ShellResult {
//!     let _ = writeln!(ctx, "hello");      // Ctx: core::fmt::Write
//!     ShellResult::Ok
//! }
//! use shell::{Args, Entry, ShellResult};
//! static COMMANDS: &[Entry] = &[
//!     Entry::menu("system", &[Entry::cmd("hello", Args::None, cmd_hi)]), // into system
//!     Entry::menu("radio", &[Entry::cmd("status", Args::None, cmd_hi)]), // new subtree
//! ];
//! app!(run, commands: COMMANDS);
//! ```
//!
//! **The form of a reply**, which people read and scripts parse: a status is lines of `key: value`,
//! every line ends with `\n`, and what a command did is one short sentence.

use core::cell::Cell;
use core::fmt::{self, Write};

use critical_section::Mutex;
use embassy_executor::Spawner;
use embassy_time::Instant;
use heapless::string::StringView;
use heapless::{String, Vec};
pub use tower_protocol::msg::ShellResult;
use tower_protocol::msg::{Candidate, CandidateKind, CompletionBudget, ShellCompletions};
use tower_protocol::props;
use tower_protocol::{CONSOLE_TAG, Msg, decode_msg};
use tower_shell::Window;

use crate::console;
use crate::settings::{self, Setting, Type};
use crate::storage::{FLIP_BUDGET, Nv};

const MAX_LINE: usize = 96;
/// Max whitespace-separated tokens a command line may hold. An over-long line is rejected
/// rather than having its tail silently dropped (see [`tokenize`] and the `ShellCommand` handler).
const MAX_TOKENS: usize = 8;

// ---- command tree (extensible; handlers are plain fn pointers) --------------

/// A command handler: write the response with `write!(ctx, …)` and say how it went. One that came over
/// a **remote** transport (the radio, [`remote_page`]) is refused ([`ShellResult::Denied`]) if it is
/// **console-only**: destructive or link-breaking operations (a factory wipe, re-addressing a node)
/// need the cable, never just a queued MQTT command ([`Entry::cmd_console_only`],
/// [`Ctx::is_remote`]).
pub type Handler = fn(&mut Ctx<'_>, &[&str]) -> ShellResult;

/// What completing a command's first argument offers (anti-divergence: the same
/// data the handler will accept).
#[derive(Clone, Copy)]
pub enum Args {
    /// No completable arguments.
    None,
    /// One of a fixed list of values (`strip effect fire`).
    Values(&'static [&'static str]),
    /// The names of settings (for `set`/`get`); `assign` → host appends `=`.
    Settings { assign: bool },
}

/// What a command handler works with. It writes its response with `write!(ctx, …)` (this is
/// [`core::fmt::Write`]).
///
/// A handler always writes its **whole** response, obliviously: the `Ctx` keeps only the one
/// [`Window`] its transport asked for and discards the rest (while still counting the total). Both
/// transports run the handler again with an advancing window to page the whole response out (see
/// [`remote_page`]).
pub struct Ctx<'a> {
    pub kv: Nv,
    out: &'a mut StringView,
    /// The captured window of this run: `feed` keeps only its slice for `out`, and
    /// [`more`](Window::more) says whether the reply goes on past it.
    window: Window,
    /// Which transport the line arrived on (see [`is_remote`](Self::is_remote)).
    origin: Origin,
    reboot: bool,
}

/// Where a command line came from: the console cable, or a remote transport (the radio remote
/// shell). Remote lines may not run [console-only](Entry::cmd_console_only) commands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Console,
    Remote,
}

impl<'a> Ctx<'a> {
    /// A context that captures the window starting at byte `skip` of the handler's output into the
    /// (cleared) `out` buffer. The window is as large as `out`, so every captured segment fits; the
    /// `push_str`s below never lose bytes.
    fn new(kv: Nv, out: &'a mut StringView, skip: usize, origin: Origin) -> Self {
        out.clear();
        let window = Window::new(skip, out.capacity());
        Self {
            kv,
            out,
            window,
            origin,
            reboot: false,
        }
    }

    /// Reset the board once the whole response has left.
    pub fn reboot(&mut self) {
        self.reboot = true;
    }

    /// Refuse a line that is not as the command takes it, and say how it does.
    pub fn usage(&mut self, usage: &str) -> ShellResult {
        let _ = writeln!(self, "usage: {usage}");
        ShellResult::BadArgument
    }

    /// Whether this line arrived over a **remote** transport (the radio remote shell) rather than
    /// the console cable. The dispatcher already refuses [console-only](Entry::cmd_console_only)
    /// commands for remote lines; a handler that is only *partly* sensitive (like `settings set`,
    /// which refuses address settings) checks this itself and answers [`ShellResult::Denied`].
    pub fn is_remote(&self) -> bool {
        self.origin == Origin::Remote
    }
}

impl Write for Ctx<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        // Keep only the slice of `s` inside this pass's window; the rest is counted (for
        // `total`/`more`) but dropped. Char-aligned by `feed`, so `out` stays valid UTF-8.
        let _ = self.out.push_str(self.window.feed(s));
        Ok(())
    }
}

/// A node in the command tree: a menu (children) or a command (handler).
pub enum Entry {
    Menu(&'static str, &'static [Entry]),
    Cmd(Command),
}

/// A shell command: its name, what its first arg completes to, and its handler.
pub struct Command {
    pub name: &'static str,
    pub args: Args,
    pub run: Handler,
    /// Refuse the command ([`ShellResult::Denied`]) when the line arrives over a remote transport; set via
    /// [`Entry::cmd_console_only`]. Default `false` ([`Entry::cmd`]).
    pub console_only: bool,
}

impl Entry {
    fn name(&self) -> &'static str {
        match self {
            Entry::Menu(n, _) => n,
            Entry::Cmd(c) => c.name,
        }
    }
    /// Build a command entry (for app trees).
    pub const fn cmd(name: &'static str, args: Args, run: Handler) -> Self {
        Entry::Cmd(Command {
            name,
            args,
            run,
            console_only: false,
        })
    }
    /// Build a **console-only** command entry: it runs only for lines from the console cable;
    /// over the radio remote shell it is refused ([`ShellResult::Denied`]) before its handler runs. For
    /// destructive / link-breaking operations that any client able to queue a downlink (e.g. an
    /// MQTT publisher on the gateway) must not trigger.
    pub const fn cmd_console_only(name: &'static str, args: Args, run: Handler) -> Self {
        Entry::Cmd(Command {
            name,
            args,
            run,
            console_only: true,
        })
    }
    /// Build a menu entry (for app trees).
    pub const fn menu(name: &'static str, children: &'static [Entry]) -> Self {
        Entry::Menu(name, children)
    }
}

/// SDK base command tree (apps add theirs: [`serve`]).
static BASE_ROOT: &[Entry] = &[
    Entry::Menu(
        "system",
        &[
            Entry::cmd("status", Args::None, cmd_status),
            Entry::Menu("stack", &[Entry::cmd("status", Args::None, cmd_stack)]),
            Entry::Menu(
                "eeprom",
                &[
                    Entry::cmd("status", Args::None, cmd_eeprom),
                    // Console-only: a factory reset must never be queueable over the radio.
                    Entry::cmd_console_only("wipe", Args::None, cmd_eeprom_wipe),
                ],
            ),
            Entry::Menu("crash", &[Entry::cmd("status", Args::None, cmd_crash)]),
            #[cfg(all(feature = "bench-unplug", not(feature = "core-module-r1")))]
            Entry::cmd_console_only("unplug", Args::None, cmd_unplug),
            Entry::Menu(
                "settings",
                &[
                    Entry::cmd("print", Args::None, settings_print),
                    Entry::cmd("set", Args::Settings { assign: true }, settings_set),
                    Entry::cmd("get", Args::Settings { assign: false }, settings_get),
                ],
            ),
            // Last: Tab puts the first one into the line.
            Entry::cmd("reboot", Args::None, cmd_reboot),
        ],
    ),
    Entry::cmd("export", Args::None, cmd_export),
    Entry::cmd(HELP, Args::None, cmd_help),
];

/// The command that lists the others. A `?` in its place does the same, and completion goes on
/// behind it as if it were not there (`help system <TAB>`).
const HELP: &str = "help";

// ---- tree walk (shared by dispatch + completion) ----------------------------

/// Tokenize on whitespace (words separate the path, the command and its arguments). Capped at
/// [`MAX_TOKENS`]; the `ShellCommand` handler rejects a line with more tokens rather than
/// reaching this cap.
fn tokenize(line: &str) -> Vec<&str, MAX_TOKENS> {
    let mut v = Vec::new();
    for t in line.split_whitespace() {
        let _ = v.push(t);
    }
    v
}

/// Outcome of walking the tree with a token slice. `Menu` carries the two slices that
/// make up the current level (SDK base + the app's same-path entries) so completion
/// can list the merged children; both deeper menus and the root merge the same way.
enum Resolved {
    Menu(&'static [Entry], &'static [Entry]),
    /// Reached a command, plus the index of its first argument token.
    Cmd(&'static Command, usize),
    /// A token matched nothing at its level.
    NoMatch,
}

/// Children of the menu named `name` in `level`, if any.
fn menu_children(level: &'static [Entry], name: &str) -> Option<&'static [Entry]> {
    level.iter().find_map(|e| match e {
        Entry::Menu(n, ch) if *n == name => Some(*ch),
        _ => None,
    })
}

/// The command named `name` across both levels (base searched first).
fn find_cmd<'a>(primary: &'a [Entry], secondary: &'a [Entry], name: &str) -> Option<&'a Command> {
    primary.iter().chain(secondary).find_map(|e| match e {
        Entry::Cmd(c) if c.name == name => Some(c),
        _ => None,
    })
}

/// Walk the tree consuming `toks`, **deep-merging** the SDK base tree with the app's at
/// every level: a token names a menu present in either side (descend into the union of
/// their children) or a command. A menu shadows a same-named command (so menus stay
/// descendable); base is searched before app on a command-name collision.
fn resolve(toks: &[&str], app: &'static [Entry]) -> Resolved {
    let mut primary: &'static [Entry] = BASE_ROOT;
    let mut secondary: &'static [Entry] = app;
    let mut i = 0;
    while i < toks.len() {
        let pc = menu_children(primary, toks[i]);
        let sc = menu_children(secondary, toks[i]);
        if pc.is_some() || sc.is_some() {
            primary = pc.unwrap_or(&[]);
            secondary = sc.unwrap_or(&[]);
            i += 1;
            continue;
        }
        return match find_cmd(primary, secondary, toks[i]) {
            Some(c) => Resolved::Cmd(c, i + 1),
            None => Resolved::NoMatch,
        };
    }
    Resolved::Menu(primary, secondary)
}

// ---- task / dispatch --------------------------------------------------------

/// The store and the app's command tree, from [`serve`]. `None` until a shell is served; an app using
/// `no_shell` leaves it unset, so incoming shell frames are simply ignored. `Nv` and the slice are
/// `Copy`, so a `Cell` suffices.
static SERVED: Mutex<Cell<Option<Served>>> = Mutex::new(Cell::new(None));

type Served = (Nv, &'static [Entry]);

/// Drain the console-owned [`SHELL_RX`](crate::console::SHELL_RX) channel and dispatch each
/// shell frame. Running on its own task (rather than inline on the console RX loop) is what lets
/// the console depend only on `tower-protocol` (it copies frames into the channel and never
/// calls into the shell), and it keeps a slow handler from stalling RX draining.
#[embassy_executor::task]
async fn shell_rx_task() {
    loop {
        let frame = crate::console::SHELL_RX.receive().await;
        dispatch_frame(&frame).await;
    }
}

/// Serve the shell: the (dynamic, USB-gated) console routes `ShellCommand`/`ShellComplete` frames into
/// [`SHELL_RX`](crate::console::SHELL_RX), and [`shell_rx_task`] dispatches them here. `commands` is
/// the app's own tree (`&[]`: none). [`app!`](crate::app) calls it, once.
pub(crate) fn serve(spawner: Spawner, kv: Nv, commands: &'static [Entry]) {
    critical_section::with(|cs| SERVED.borrow(cs).set(Some((kv, commands))));
    spawner.spawn(shell_rx_task().unwrap());
}

fn served() -> Option<(Nv, &'static [Entry])> {
    critical_section::with(|cs| SERVED.borrow(cs).get())
}

/// Act on one decoded shell frame, a `ShellCommand` or a `ShellComplete`.
async fn dispatch_frame(inner: &[u8]) {
    let Some((kv, app)) = served() else { return };
    match decode_msg(inner) {
        Ok((_, Msg::ShellCommand(cmd))) => dispatch(kv, app, cmd.cmd_id, cmd.line).await,
        // `complete` returns only 'static data (tree + settings names), so the frame borrow can end
        // before we await.
        Ok((_, Msg::ShellComplete(req))) => {
            console::shell_completions(complete(app, req.req_id, req.line, req.cursor)).await
        }
        _ => {}
    }
}

/// The part of a console reply that one run of its handler gives ([`page`]): a few frames, held on
/// the stack while they are queued. More than most replies are, as each further run costs what the
/// first did, and some read the whole store (`system eeprom status`).
const CONSOLE_PAGE: usize = 512;

/// Run one console command line and send its reply, page by page ([`page`]).
async fn dispatch(kv: Nv, app: &'static [Entry], cmd_id: u16, line: &str) {
    let mut skip = 0usize;
    let mut chunk = 0u16;
    let reboot = loop {
        // The text is on the stack: its frames go to the console's queue at once, as far as there
        // is room, and only the one that has to wait for it is kept in the task. What comes after
        // that one is asked for again.
        let (frame, end) = {
            let mut text = String::<CONSOLE_PAGE>::new();
            let page = page(kv, app, line, Origin::Console, skip, &mut text);
            let mut rest = text.as_str();
            loop {
                let head = console::clip_str(rest, console::SHELL_CHUNK);
                rest = rest.get(head.len()..).unwrap_or("");
                let last = rest.is_empty() && page.next.is_none();
                let frame = console::ShellFrame::new(cmd_id, chunk, last.then_some(page.result), head);
                skip += head.len();
                chunk = chunk.wrapping_add(1);
                if rest.is_empty() || !frame.try_send() {
                    break (frame, last.then_some(page.reboot));
                }
            }
        };
        frame.send().await;
        if let Some(reboot) = end {
            break reboot;
        }
    };
    if reboot {
        // Wait for the response to actually leave the wire before resetting, instead of a
        // fixed sleep shorter than a full TX queue at 115200 baud (which truncated the
        // reboot response). This runs on the shell's own drain task (`shell_rx_task`), not
        // the console manager's, so a USB unplug in the window no longer cancels it: the
        // response enqueue falls back to drop-newest once the console is down, `flush` is
        // bounded (~1 s), and the reset always happens, which matters for a wipe, whose
        // store stays frozen until this reboot.
        console::flush().await;
        cortex_m::peripheral::SCB::sys_reset();
    }
}

/// One window of a command line's reply, captured by one run of its handler ([`remote_page`]).
pub struct Page {
    /// The command's result: the reply's, on its last page.
    pub result: ShellResult,
    /// The command asks for a reset, once the whole reply is out.
    pub reboot: bool,
    /// Where the next page starts; `None` after the reply's end.
    pub next: Option<usize>,
}

/// Run `line` as it came over a **remote** transport (the radio remote shell) and keep the part of
/// its reply that starts at byte `skip` and fits `out`: page by page, with **no ceiling** on the
/// reply and **no per-command knowledge**. A terse reply (the common case) fits one page and its
/// handler runs exactly once; for a long one (`help`, `export`, `system settings print`) call again
/// with `skip` at the page's [`next`](Page::next) until there is none: the handler runs again and
/// the next window of the same output is kept, which is fine, as those commands are rare.
///
/// The caller sends each page and acts on a [`reboot`](Page::reboot) only after the last one has
/// left (the reply must be on the air before a reset).
///
/// **Purity contract:** a handler whose output can exceed one page runs again for each, so it MUST
/// reproduce the identical byte stream and change nothing in the runs after the first. The SDK's
/// long ones are read-only (`help`, `export`, `system settings print`, `system status`, `system crash
/// status`); the mutating handlers (`set`, `wipe`, `reboot`) emit a few bytes and so never run
/// again. App handlers must follow the same rule. For the same reason **keep the page a few hundred
/// bytes long, not a frame's 56**: a status whose numbers change from one run to the next (`strip
/// status`) reads right only as long as it comes from one run.
///
/// [Console-only](Entry::cmd_console_only) commands (`system eeprom wipe`) and `settings set` of an
/// address setting (`addr`) are refused ([`ShellResult::Denied`]); everything else (including `system
/// reboot`) runs as on the console.
pub fn remote_page(line: &str, skip: usize, out: &mut StringView) -> Page {
    let Some((kv, app)) = served() else {
        out.clear();
        let _ = out.push_str("no shell served");
        return Page {
            result: ShellResult::NotFound,
            reboot: false,
            next: None,
        };
    };
    page(kv, app, line, Origin::Remote, skip, out)
}

/// One run of `line` for either transport (`origin` decides what a remote line may not do). The
/// line is parsed anew in each run, so nothing of it outlives the call (RAM: the callers are
/// futures). `skip` is char-aligned (a previous page's [`next`](Page::next)) as long as the handler
/// reproduces its output; if a concurrent change drifted it between runs (the radio is awaited
/// between pages), the Window skips the partial char instead of panicking and paging still
/// terminates.
fn page(
    kv: Nv,
    app: &'static [Entry],
    line: &str,
    origin: Origin,
    skip: usize,
    out: &mut StringView,
) -> Page {
    let mut ctx = Ctx::new(kv, out, skip, origin);
    let result = run_line(&mut ctx, app, line);
    Page {
        result,
        reboot: ctx.reboot,
        next: ctx.window.more().then(|| skip + ctx.window.consumed()),
    }
}

/// Parse `line` and run its command, or say what is wrong with it.
fn run_line(ctx: &mut Ctx<'_>, app: &'static [Entry], line: &str) -> ShellResult {
    let mut refuse = |text: &str, result: ShellResult| {
        let _ = writeln!(ctx, "{text}");
        result
    };
    // Reject an over-long line or too many tokens rather than run a silently truncated one.
    if line.len() > MAX_LINE {
        return refuse("line too long", ShellResult::BadArgument);
    }
    if line.split_whitespace().count() > MAX_TOKENS {
        return refuse("too many arguments", ShellResult::BadArgument);
    }
    let mut toks = tokenize(line);
    if let Some(first) = toks.first_mut()
        && *first == "?"
    {
        *first = HELP;
    }
    let Resolved::Cmd(cmd, arg_start) = resolve(&toks, app) else {
        return refuse("no such command (help lists them)", ShellResult::NotFound);
    };
    if cmd.console_only && ctx.is_remote() {
        let _ = writeln!(ctx, "{DENIED_MSG}");
        return ShellResult::Denied;
    }
    (cmd.run)(ctx, &toks[arg_start..])
}

/// Reply text for a [console-only](Entry::cmd_console_only) command refused over a remote link.
const DENIED_MSG: &str = "only on the cable, not over the radio";

// ---- built-in command handlers ----------------------------------------------

fn cmd_reboot(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let _ = writeln!(ctx, "rebooting");
    ctx.reboot();
    ShellResult::Ok
}

/// `system unplug <seconds>` (bench builds): sleep as on batteries, with the cable in.
#[cfg(all(feature = "bench-unplug", not(feature = "core-module-r1")))]
fn cmd_unplug(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let Some(secs) = args
        .first()
        .and_then(|a| a.parse().ok())
        .filter(|s| (1..=86_400).contains(s))
    else {
        return ctx.usage("system unplug <seconds>");
    };
    crate::rt::power::unplug(secs);
    let _ = writeln!(ctx, "unplugged for {secs} s");
    ShellResult::Ok
}

fn cmd_help(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let app = served().map_or(&[][..], |(_, app)| app);
    let mut path = Vec::new();
    // Both are walked, whichever has something.
    let found = help_level(ctx, BASE_ROOT, args, &mut path) | help_level(ctx, app, args, &mut path);
    if !found {
        let _ = writeln!(ctx, "no such command");
        return ShellResult::NotFound;
    }
    ShellResult::Ok
}

/// List the commands of `level`, which is at `path`, and below it: each whole, on a line of its
/// own. Only what `want`, the words after `help`, leads to; a command named in full lists the
/// settings it takes, too. Returns whether there was any.
fn help_level(
    ctx: &mut Ctx<'_>,
    level: &'static [Entry],
    want: &[&str],
    path: &mut Vec<&'static str, MAX_TOKENS>,
) -> bool {
    let mut any = false;
    for e in level {
        if want.get(path.len()).is_some_and(|w| *w != e.name()) || path.push(e.name()).is_err() {
            continue;
        }
        match e {
            Entry::Menu(_, children) => any |= help_level(ctx, children, want, path),
            // More words than the command has.
            Entry::Cmd(_) if path.len() < want.len() => {}
            // It would only be refused: say so to someone who asks for it.
            Entry::Cmd(c) if c.console_only && ctx.is_remote() => {
                if path.len() == want.len() {
                    any = true;
                    let _ = writeln!(ctx, "{DENIED_MSG}");
                }
            }
            Entry::Cmd(c) => {
                any = true;
                for (i, word) in path.iter().enumerate() {
                    let _ = write!(ctx, "{}{word}", if i == 0 { "" } else { " " });
                }
                let _ = ctx.write_str(match c.args {
                    Args::None => "\n",
                    Args::Values(_) => " ...\n",
                    Args::Settings { assign: true } => " <name>=<value>\n",
                    Args::Settings { assign: false } => " <name>\n",
                });
                if path.len() == want.len() {
                    help_args(ctx, c.args);
                }
            }
        }
        path.pop();
    }
    any
}

/// What a command takes after its name: the settings with what each allows, or the fixed values.
fn help_args(ctx: &mut Ctx<'_>, args: Args) {
    match args {
        Args::None => {}
        Args::Values(values) => {
            for value in values {
                let _ = writeln!(ctx, "  {value}");
            }
        }
        Args::Settings { .. } => {
            for s in settings::all() {
                let _ = writeln!(ctx, "  {}: {}", s.name, s.range());
            }
        }
    }
}

fn cmd_status(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let us = Instant::now().as_micros();
    // "firmware:" reports the app/example NAME + version and the per-boot session id: the exact
    // fields the boot `Hello` carries and `tower` prints on connect (they must agree). The name
    // is per-app; the version is the release line's; the session bumps once per boot. "wire:"
    // is the schema tags this image was built with (the console tag every frame header carries,
    // the radio tag every radio envelope leads with): a host or node built from another checkout
    // shows other values. Multi-line summary (spans more than one wire frame, which exercises
    // chunking).
    // Lines kept terse: 251 B at worst case (a 32-char firmware name + 10-digit session + the
    // 35-byte wire line + a 9-digit uptime in seconds (31 years) + the one-line MCU summary +
    // `uid:`, the MCU's 96-bit factory ID (`board::UniqueId`) + the longest `rng:` label), and the
    // uptime, the one value that differs from one run of the handler to the next, on the first page
    // of either transport (`remote_page`). `rng:` names the source behind `addr=random` and the
    // pairing ephemerals: the hardware TRNG, or the non-cryptographic fallback if the TRNG failed to
    // come up (`rng::rand_source`; probes once if nothing has drawn yet, then stays cached).
    let _ = write!(
        ctx,
        "firmware: {} {}\n\
         session: {}\n\
         wire: console {:#06x} radio {:#06x}\n\
         uptime: {}.{:03} s\n\
         mcu: STM32L083CZ @ 16 MHz, LSE RTC, 192K flash, 20K RAM, 6K EEPROM\n\
         uid: {}\n\
         rng: {}\n",
        console::firmware_name(),
        console::firmware_version(),
        console::session_id(),
        CONSOLE_TAG,
        tower_protocol::radio::RADIO_TAG,
        us / 1_000_000,
        (us % 1_000_000) / 1000,
        crate::board::UniqueId::read(),
        crate::rng::rand_source().as_str(),
    );
    ShellResult::Ok
}

fn cmd_eeprom(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    // Wear gauge: the KV compaction-flip count (the persisted superblock generation; a pure read,
    // no added wear) vs the conservative flip budget (FLIP_BUDGET), plus the store's occupancy
    // (live/free) and the background-maintenance pre-blank state. All pure reads. See
    // docs/firmware/storage.md.
    let nv = ctx.kv;
    let flips = nv.flip_generation();
    // Per-mille of budget in integer math (no FPU on the M0+): rendered as X.X%.
    let permille = ((flips as u64) * 1000 / FLIP_BUDGET as u64) as u32;
    let _ = write!(
        ctx,
        "flips: {} of {} ({}.{} %)\n\
         live: {} B\n\
         free: {} B\n\
         dead half blank: {}\n\
         fast resets: {}\n",
        flips,
        FLIP_BUDGET,
        permille / 10,
        permille % 10,
        nv.live_bytes(),
        nv.free_bytes(),
        if nv.dead_half_blank() { "yes" } else { "no" },
        crate::rt::bootguard::consecutive_resets(),
    );
    ShellResult::Ok
}

fn cmd_stack(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    // Measured stack high-water: the boot painter (`stack::paint`) filled the free stack with a
    // sentinel; this reports how much has since been overwritten: the deepest the call graph +
    // ISR frames ever reached. Weigh `used` against the 8 KB budget floor (docs/firmware/gateway.md); a
    // small `free` is a near-overflow warning on this 20 KB part. All pure reads.
    let total = crate::rt::stack::total();
    let used = crate::rt::stack::used();
    let free = crate::rt::stack::free();
    // Per-mille in integer math (no FPU on the M0+), rendered X.X%.
    let permille = if total > 0 {
        (used as u64 * 1000 / total as u64) as u32
    } else {
        0
    };
    let layout = if crate::rt::stack::flip_link_layout() {
        "RAM bottom, flip-link"
    } else {
        "above statics, no flip-link"
    };
    let _ = write!(
        ctx,
        "total: {total} B ({layout})\n\
         used: {used} B at the most ({}.{} %)\n\
         free: {free} B then\n",
        permille / 10,
        permille % 10,
    );
    // The run that ended in the last software/IWDG reset; its paint survived in RAM.
    if let Some(prev) = crate::rt::stack::previous_used() {
        let _ = writeln!(ctx, "previous boot: {prev} B used at the most");
    }
    ShellResult::Ok
}

fn cmd_crash(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    // The crash the reset-surviving breadcrumb recovered at THIS boot (cleared by the read, so
    // it reflects the most recent fault since power-on; a brown-out that lost RAM reads clean).
    match crate::rt::crashlog::last() {
        Some(c) => {
            let _ = writeln!(ctx, "last crash: {}\nmessage: {}", c.kind.as_str(), c.message());
        }
        None => {
            let _ = writeln!(ctx, "last crash: none since power-on");
        }
    }
    ShellResult::Ok
}

fn cmd_eeprom_wipe(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    // Factory reset. Destroys EVERYTHING the store holds (pairing keys, peer tables, replay
    // lanes, the TX watermark, settings, the session counter), so it demands the literal
    // `confirm` argument (which completion never offers) rather than firing on a bare line.
    // Console-only (`Entry::cmd_console_only`): never reachable over the radio remote shell.
    if args != ["confirm"] {
        return ctx
            .usage("system eeprom wipe confirm\nerases the WHOLE store (keys, peers, settings) and reboots");
    }
    // A flip to an empty store (`storage::factory_wipe`): ~2.6-5.2 s CPU stall (docs/firmware/storage.md),
    // atomic and power-loss-safe. The store is then frozen (every other task's write fails), so
    // nothing re-populates it from pre-wipe RAM state before the reboot. Reboot on failure too:
    // a failed wipe still leaves a consistent store (old or empty), but this boot's store is
    // frozen and its subsystems' RAM state can't be trusted against it.
    ctx.reboot();
    match ctx.kv.wipe() {
        Ok(()) => {
            let _ = writeln!(ctx, "eeprom wiped, rebooting");
            ShellResult::Ok
        }
        Err(e) => {
            let _ = writeln!(ctx, "wipe failed ({e}), the store is whole or empty, rebooting");
            ShellResult::Storage
        }
    }
}

// ---- the settings' commands -------------------------------------------------

fn settings_print(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    for s in settings::all() {
        let _ = writeln!(ctx, "{}: {}", s.name, s.show(settings::get(s.key)));
    }
    ShellResult::Ok
}

/// The settings as the commands that make them: what a replay on another board takes.
fn cmd_export(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    for s in settings::all() {
        let value = settings::get(s.key);
        let _ = write!(ctx, "system settings set {}=", s.name);
        // An address that is not pinned shows as the one that comes from the chip's ID, but exporting
        // that literal would pin it on whatever device replays the export (two nodes sharing one radio
        // address share a replay lane: the lower-counter one goes silently dead).
        let _ = if matches!(s.ty, Type::Address) && value == 0 {
            writeln!(ctx, "auto")
        } else {
            writeln!(ctx, "{}", s.show(value))
        };
    }
    ShellResult::Ok
}

/// The setting `name`, or the reply that there is none.
fn named(ctx: &mut Ctx<'_>, name: &str) -> Result<&'static Setting, ShellResult> {
    settings::find(name).ok_or_else(|| {
        let _ = writeln!(ctx, "no such setting: {name}");
        ShellResult::NotFound
    })
}

fn settings_get(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let &[name] = args else {
        return ctx.usage("system settings get <name>");
    };
    let s = match named(ctx, name) {
        Ok(s) => s,
        Err(result) => return result,
    };
    let _ = writeln!(
        ctx,
        "{}: {}\nrange: {}\ndefault: {}",
        s.name,
        s.show(settings::get(s.key)),
        s.range(),
        s.show(s.default)
    );
    ShellResult::Ok
}

fn settings_set(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    // `name=value` or `name value`. No value has a space in it, so more words are a mistake: storing
    // the first of them and answering `ok` would hide it.
    let (name, value) = match *args {
        [pair] if pair.contains('=') => pair.split_once('=').unwrap_or((pair, "")),
        [name, value] if !name.contains('=') => (name, value),
        _ => return ctx.usage("system settings set <name>=<value>"),
    };
    let s = match named(ctx, name) {
        Ok(s) => s,
        Err(result) => return result,
    };
    // Another address or band would cut the very link the command arrived on (and an address can bring
    // two nodes onto one replay lane).
    if ctx.is_remote() && s.local {
        let _ = writeln!(ctx, "{DENIED_MSG}");
        return ShellResult::Denied;
    }
    let random = matches!(s.ty, Type::Address) && value.eq_ignore_ascii_case("random");
    let parsed = if random {
        Some(crate::rng::rand_u32().max(1) as i32)
    } else {
        s.parse(value)
    };
    let stored = match parsed {
        Some(value) => settings::set(s.key, value),
        None => Err(settings::Error::BadValue),
    };
    match stored {
        Ok(()) => {
            let _ = write!(ctx, "{}: {}", s.name, s.show(settings::get(s.key)));
            if random {
                // Name the entropy source, so a TRNG that failed to start (and fell back to the
                // non-cryptographic PRNG) is visible right where it matters.
                let _ = write!(ctx, " ({})", crate::rng::rand_source().as_str());
            }
            let _ = ctx.write_str(if s.at_start {
                ", from the next start on\n"
            } else {
                "\n"
            });
            ShellResult::Ok
        }
        Err(settings::Error::Storage) => {
            let _ = writeln!(ctx, "storage error");
            ShellResult::Storage
        }
        Err(_) => {
            let _ = writeln!(ctx, "{name} takes {}", s.range());
            ShellResult::BadArgument
        }
    }
}

// ---- completion -------------------------------------------------------------

/// Largest byte offset ≤ `max` that is a char boundary of `s` (never splits UTF-8).
fn clip_idx(s: &str, max: usize) -> usize {
    let mut end = s.len().min(max);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Walk the tree to the cursor and enumerate candidates. Returns only 'static data
/// (tree names + setting names), so it never borrows the request line.
fn complete(app: &'static [Entry], req_id: u16, line: &str, cursor: u16) -> ShellCompletions<'static> {
    let cur = clip_idx(line, cursor as usize);
    let upto = line.get(..cur).unwrap_or(line);
    // The token being completed = from the last separator to the cursor (empty if the
    // cursor sits right after a separator → "list everything here").
    let partial_start = upto.rfind([' ', '\t']).map(|i| i + 1).unwrap_or(0);
    let partial = upto.get(partial_start..).unwrap_or("");
    let prefix_toks = tokenize(upto.get(..partial_start).unwrap_or(""));
    // `help` takes a path as its arguments.
    let (help, path) = match prefix_toks.split_first() {
        Some((&(HELP | "?"), rest)) => (true, rest),
        _ => (false, &prefix_toks[..]),
    };

    let mut candidates: Vec<Candidate<'static>, 16> = Vec::new();
    // The reply must fit ONE frame (the host matches it by req_id): stop admitting candidates
    // before the encoded payload would exceed it, and flag `more`: long app setting / enum
    // names (16 × ~20 B) would otherwise fail to encode and the host's TAB would just time out.
    let mut budget = CompletionBudget::new();
    let mut push = |cands: &mut Vec<Candidate<'static>, 16>, c: Candidate<'static>| -> bool {
        cands.len() < cands.capacity() && budget.try_add(c.text.len()) && cands.push(c).is_ok()
    };
    let mut more = false;
    // The offset the host will replace from: normally the partial's start, but for
    // `set name=<value>` completion it moves to just after the `=`.
    let mut token_start = partial_start;

    match resolve(path, app) {
        // In a menu → complete child menu/command names (base ⧺ app, deduped by name).
        Resolved::Menu(a, b) => {
            for e in a.iter().chain(b) {
                let name = e.name();
                if name.starts_with(partial) && !candidates.iter().any(|c| c.text == name) {
                    let kind = match e {
                        Entry::Menu(..) => CandidateKind::Menu,
                        Entry::Cmd(..) => CandidateKind::Command,
                    };
                    if !push(&mut candidates, Candidate { text: name, kind }) {
                        more = true;
                        break;
                    }
                }
            }
        }
        // `help` knows commands, not what they take.
        Resolved::Cmd(..) if help => {}
        // Past a command → complete its argument names, or setting names / values.
        Resolved::Cmd(cmd, _) => match cmd.args {
            Args::None => {}
            Args::Values(values) => {
                for v in values {
                    if v.starts_with(partial)
                        && !push(
                            &mut candidates,
                            Candidate {
                                text: v,
                                kind: CandidateKind::Value,
                            },
                        )
                    {
                        more = true;
                        break;
                    }
                }
            }
            // `set name=<TAB>` → complete the value (enum choices / bool); else the name.
            Args::Settings { assign } if assign && partial.contains('=') => {
                let (name, vpart) = partial.split_once('=').unwrap_or((partial, ""));
                token_start = partial_start + name.len() + 1;
                if let Some(s) = settings::find(name) {
                    let vals: &[&'static str] = match s.ty {
                        Type::Value(props::Type::Enum(names)) => names,
                        Type::Value(props::Type::Bool) => &["on", "off"],
                        Type::Address => &["auto", "random"],
                        Type::Value(_) => &[],
                    };
                    for &v in vals {
                        if v.starts_with(vpart)
                            && !push(
                                &mut candidates,
                                Candidate {
                                    text: v,
                                    kind: CandidateKind::Value,
                                },
                            )
                        {
                            more = true;
                            break;
                        }
                    }
                }
            }
            Args::Settings { assign } => {
                let kind = if assign {
                    CandidateKind::Arg
                } else {
                    CandidateKind::Value
                };
                for s in settings::all() {
                    if s.name.starts_with(partial) && !push(&mut candidates, Candidate { text: s.name, kind })
                    {
                        more = true;
                        break;
                    }
                }
            }
        },
        Resolved::NoMatch => {}
    }

    ShellCompletions {
        req_id,
        token_start: token_start as u16,
        // Char-safe: app enum values may be non-ASCII, and a byte-wise prefix sliced mid-char
        // would panic on TAB (host-tested in `tower_shell::common_prefix`).
        common_prefix: tower_shell::common_prefix(candidates.iter().map(|c| c.text)),
        candidates,
        more,
    }
}
