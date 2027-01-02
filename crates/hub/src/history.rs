//! What the nodes said, kept on disk: every value of a property and every event, in `history.db` of the
//! data folder (SQLite), for the charts, the lists and the export. The settings say for how many days
//! (`retention_days`).
//!
//! One thread has the file. The hub thread sends it the samples and never waits for the disk; a question
//! runs on it too, between two samples, so it sees everything said before it and nothing locks anything
//! out. What came within a second is written at once, in one transaction.
//!
//! A sample is known by its property and its time, so the retained values, which every connection to the
//! broker brings again, add nothing.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::types::{ToSql, Value as Sql};
use rusqlite::{Connection, ErrorCode, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower_mqtt::payload;

use crate::error::Error;
use crate::files;
use crate::past::Past;
use crate::radio;
use crate::state::{EventSample, StateSample};

/// What the tables below are, in the file's `user_version`: a file with another one is set aside, as a
/// damaged one is.
const VERSION: i64 = 1;

/// A property's text, yes or no, or number is kept as what it is: yes is the integer 1, so a mean of it is
/// the share of time, more or less, and a text is never a number of a chart.
const TABLES: &str = "
    CREATE TABLE series (
        id INTEGER PRIMARY KEY, addr INTEGER NOT NULL, prop TEXT NOT NULL,
        UNIQUE (addr, prop)
    );
    CREATE TABLE value (
        series INTEGER NOT NULL, ts INTEGER NOT NULL, value NOT NULL,
        PRIMARY KEY (series, ts)
    ) WITHOUT ROWID;
    CREATE TABLE event (
        id INTEGER PRIMARY KEY, series INTEGER NOT NULL, ts INTEGER NOT NULL,
        value TEXT NOT NULL, count INTEGER NOT NULL, counter INTEGER NOT NULL,
        UNIQUE (series, ts, counter)
    );
    CREATE INDEX event_ts ON event (ts);
";

/// How long samples wait for others to be written with.
const WRITE_EVERY: Duration = Duration::from_secs(1);
/// How often what is too old goes.
const PRUNE_EVERY: Duration = Duration::from_secs(3600);
/// The most points a series is answered with, and the most events.
pub const MAX_POINTS: u32 = 2000;
pub const MAX_EVENTS: u32 = 1000;

/// A property of a node.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Series {
    pub addr: u32,
    pub prop: String,
}

/// Which values: some properties from a time (Unix seconds) to another, in about `points` points at most.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ValuesQuery {
    pub series: Vec<Series>,
    pub from_ts: u64,
    pub to_ts: u64,
    pub points: u32,
}

impl ValuesQuery {
    /// From, to, and the length of a stretch: rounded up, so that there are not more of them than asked for.
    fn stretches(&self) -> (i64, i64, i64) {
        let (from, to) = (signed(self.from_ts), signed(self.to_ts));
        let points = i64::from(self.points.clamp(1, MAX_POINTS));
        (from, to, ((to - from).max(1) + points - 1) / points)
    }
}

/// The values of a property, oldest first. A point is what was said in one stretch of the time asked for.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Values {
    #[serde(flatten)]
    pub series: Series,
    /// The last value from before, which still held when the time asked for began.
    pub before: Option<f64>,
    pub points: Vec<Point>,
}

/// The mean time, the mean value, the least and the greatest: `[ts, mean, min, max]` in JSON.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Point(pub u64, pub f64, pub f64, pub f64);

/// How often something happened at a node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Activity {
    #[serde(flatten)]
    pub series: Series,
    /// The length of a stretch of the time asked for (seconds).
    pub stretch: u64,
    /// The stretches with events: when each begins, and how many there are in it.
    pub counts: Vec<(u64, u32)>,
}

/// Which events: the newest `limit` of some nodes', of a property's, of all, those older than the event
/// `before` (the next page).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct EventsQuery {
    #[serde(default)]
    pub addrs: Option<Vec<u32>>,
    #[serde(default)]
    pub prop: Option<String>,
    #[serde(default)]
    pub from_ts: Option<u64>,
    #[serde(default)]
    pub to_ts: Option<u64>,
    #[serde(default)]
    pub before: Option<i64>,
    pub limit: u32,
}

/// An event that was kept, `id` being its place in the order in which they came.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EventRecord {
    pub id: i64,
    #[serde(flatten)]
    pub event: EventSample,
}

/// What there is.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HistoryInfo {
    /// The time of the oldest value or event.
    pub oldest_ts: Option<u64>,
    /// The size of the file.
    pub bytes: u64,
    /// The properties with values, and those with events.
    pub values: Vec<Series>,
    pub events: Vec<Series>,
}

/// What to write to a file, and how its nodes and properties are called there.
#[derive(Clone, Debug)]
pub struct Export {
    pub path: PathBuf,
    pub from_ts: u64,
    pub to_ts: u64,
    /// Some properties; all without it.
    pub series: Option<Vec<Series>>,
    /// The nodes' names and the properties' units, where they are known.
    pub names: BTreeMap<u32, String>,
    pub units: BTreeMap<Series, String>,
}

type Question = Box<dyn FnOnce(&mut Result<Store, String>) + Send>;

enum Msg {
    Value(StateSample),
    Event(EventSample),
    Keep { days: u32 },
    Ask(Question),
    End,
}

/// The history of one run of the service.
pub(crate) struct History {
    tx: Sender<Msg>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl History {
    /// Open the file, on a thread of its own. A file that cannot be opened leaves the service without a
    /// history: every question answers why.
    pub(crate) fn start(path: PathBuf, days: u32) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("history".into())
            .spawn(move || run(&rx, &path, days));
        if let Err(e) = &thread {
            tracing::warn!("no history is kept: {e}");
        }
        Self {
            tx,
            thread: Mutex::new(thread.ok()),
        }
    }

    pub(crate) fn value(&self, sample: &StateSample) {
        let _ = self.tx.send(Msg::Value(sample.clone()));
    }

    pub(crate) fn event(&self, sample: &EventSample) {
        let _ = self.tx.send(Msg::Event(sample.clone()));
    }

    /// Keep what is not older than this from now on.
    pub(crate) fn keep(&self, days: u32) {
        let _ = self.tx.send(Msg::Keep { days });
    }

    /// Write what is not written yet and close the file; waits for it.
    pub(crate) fn end(&self) {
        let _ = self.tx.send(Msg::End);
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    fn ask<T: Send + 'static>(
        &self,
        question: impl FnOnce(&mut Store) -> Result<T, rusqlite::Error> + Send + 'static,
    ) -> Result<T, Error> {
        let (reply, answer) = mpsc::channel();
        let ask = move |store: &mut Result<Store, String>| {
            let _ = reply.send(match store {
                Ok(store) => question(store).map_err(|e| Error::Io(format!("the history: {e}"))),
                Err(why) => Err(Error::Io(format!("the history: {why}"))),
            });
        };
        self.tx
            .send(Msg::Ask(Box::new(ask)))
            .map_err(|_| Error::Stopped)?;
        answer.recv().unwrap_or(Err(Error::Stopped))
    }

    pub(crate) fn values(&self, query: ValuesQuery) -> Result<Vec<Values>, Error> {
        self.ask(move |store| store.values(&query))
    }

    pub(crate) fn events(&self, query: EventsQuery) -> Result<Vec<EventRecord>, Error> {
        self.ask(move |store| store.events(&query))
    }

    pub(crate) fn activity(&self, query: ValuesQuery) -> Result<Vec<Activity>, Error> {
        self.ask(move |store| store.activity(&query))
    }

    /// What each node said last; how it was heard is not among it.
    pub(crate) fn last(&self) -> Result<BTreeMap<u32, BTreeMap<String, payload::State>>, Error> {
        self.ask(|store| store.last())
    }

    pub(crate) fn info(&self) -> Result<HistoryInfo, Error> {
        self.ask(|store| store.info())
    }

    /// Forget everything, and begin with this.
    pub(crate) fn replace(&self, past: Past) {
        if let Err(e) = self.forget(None) {
            tracing::warn!("the history: {e}");
        }
        past.values.iter().for_each(|sample| self.value(sample));
        past.events.iter().for_each(|sample| self.event(sample));
    }

    /// Forget a node, or everything.
    pub(crate) fn forget(&self, addr: Option<u32>) -> Result<(), Error> {
        self.ask(move |store| store.forget(addr))
    }

    /// Write the values and events to a file; how many lines.
    pub(crate) fn export(&self, export: Export) -> Result<u64, Error> {
        self.ask(move |store| Ok(store.export(&export)))?
            .map_err(|e| Error::Io(format!("the export: {e}")))
    }
}

fn run(rx: &Receiver<Msg>, path: &Path, days: u32) {
    let mut store = Store::open(path);
    if let Err(why) = &store {
        tracing::warn!("no history is kept: {}: {why}", path.display());
    }
    let mut days = days;
    let mut pruned: Option<Instant> = None;
    let mut writing: Option<Instant> = None;
    loop {
        // Between two batches, so that it does not hold up one.
        if writing.is_none() && pruned.is_none_or(|at| at.elapsed() >= PRUNE_EVERY) {
            pruned = Some(Instant::now());
            log(&store, "what is too old", |s| s.prune(now(), days));
        }
        let wait = writing.map_or(PRUNE_EVERY, |since| WRITE_EVERY.saturating_sub(since.elapsed()));
        let msg = rx.recv_timeout(wait);
        // Anything but a sample ends the batch: a question may delete, which is a transaction of its own.
        let sample = matches!(msg, Ok(Msg::Value(_) | Msg::Event(_)));
        if writing.is_some_and(|since| !sample || since.elapsed() >= WRITE_EVERY) {
            writing = None;
            log(&store, "a batch", |s| s.db.execute_batch("COMMIT"));
        }
        if sample && writing.is_none() {
            writing = Some(Instant::now());
            log(&store, "a batch", |s| s.db.execute_batch("BEGIN"));
        }
        match msg {
            Ok(Msg::Value(sample)) => log(&store, "a value", |s| s.value(&sample)),
            Ok(Msg::Event(sample)) => log(&store, "an event", |s| s.event(&sample)),
            Ok(Msg::Keep { days: keep }) => (days, pruned) = (keep, None),
            Ok(Msg::Ask(question)) => question(&mut store),
            Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Do something with the file and say when it does not work (a full disk): the history has a hole then, and
/// the service goes on.
fn log(store: &Result<Store, String>, what: &str, work: impl FnOnce(&Store) -> Result<(), rusqlite::Error>) {
    if let Ok(store) = store
        && let Err(e) = work(store)
    {
        tracing::warn!("the history: {what}: {e}");
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// SQLite's integers are signed.
fn signed(ts: u64) -> i64 {
    i64::try_from(ts).unwrap_or(i64::MAX)
}

/// The open file.
struct Store {
    db: Connection,
}

impl Store {
    /// The file at `path`, made when there is none. One that is damaged, or that another version of the
    /// program made, is set aside (`history.db.old`) and a new one begun; one that only cannot be read now
    /// stays where it is.
    fn open(path: &Path) -> Result<Self, String> {
        let why = match Self::at(path) {
            Ok(Some(store)) => return Ok(store),
            Ok(None) => "made by another version of the program".into(),
            Err(e) => match e.sqlite_error_code() {
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => e.to_string(),
                _ => return Err(e.to_string()),
            },
        };
        tracing::warn!("{}: {why}; set aside as history.db.old", path.display());
        // What was not written into it yet goes along.
        for rest in ["", "-wal", "-shm"] {
            let at = |ending: &str| path.with_extension(format!("{ending}{rest}"));
            let moved = std::fs::rename(at("db"), at("db.old"));
            if rest.is_empty() {
                moved.map_err(|e| e.to_string())?;
            }
        }
        (Self::at(path).map_err(|e| e.to_string())?).ok_or_else(|| "cannot begin a new one".into())
    }

    /// `None`: another version of the program made it.
    fn at(path: &Path) -> Result<Option<Self>, rusqlite::Error> {
        // When somebody was at home is nobody else's business, and SQLite would let all users of the computer
        // read it. (Why a file cannot be made, it says itself.)
        let _ = files::private().append(true).open(path);
        let db = Connection::open(path)?;
        // A power cut may lose the last seconds, never the file.
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let tables: i64 = db.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
        if tables == 0 {
            db.execute_batch(&format!(
                "BEGIN; {TABLES} PRAGMA user_version = {VERSION}; COMMIT"
            ))?;
        }
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok((version == VERSION).then_some(Self { db }))
    }

    fn series(&self, addr: u32, prop: &str) -> Result<i64, rusqlite::Error> {
        if let Some(id) = self.known_series(addr, prop)? {
            return Ok(id);
        }
        self.db
            .prepare_cached("INSERT INTO series (addr, prop) VALUES (?1, ?2)")?
            .insert(params![addr, prop])
    }

    fn known_series(&self, addr: u32, prop: &str) -> Result<Option<i64>, rusqlite::Error> {
        self.db
            .prepare_cached("SELECT id FROM series WHERE addr = ?1 AND prop = ?2")?
            .query_row(params![addr, prop], |row| row.get(0))
            .optional()
    }

    fn value(&self, sample: &StateSample) -> Result<(), rusqlite::Error> {
        let value = match &sample.value {
            Value::Bool(yes) => Sql::Integer((*yes).into()),
            Value::Number(n) => Sql::Real(n.as_f64().unwrap_or_default()),
            Value::String(text) => Sql::Text(text.clone()),
            // No property has such a value.
            Value::Null | Value::Array(_) | Value::Object(_) => return Ok(()),
        };
        let series = self.series(sample.addr, &sample.prop)?;
        self.db
            .prepare_cached("INSERT OR REPLACE INTO value (series, ts, value) VALUES (?1, ?2, ?3)")?
            .execute(params![series, signed(sample.ts), value])?;
        Ok(())
    }

    fn event(&self, event: &EventSample) -> Result<(), rusqlite::Error> {
        let series = self.series(event.addr, &event.prop)?;
        self.db
            .prepare_cached(
                "INSERT OR IGNORE INTO event (series, ts, value, count, counter) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                series,
                signed(event.ts),
                event.value.to_string(),
                event.count,
                event.counter
            ])?;
        Ok(())
    }

    fn last(&self) -> Result<BTreeMap<u32, BTreeMap<String, payload::State>>, rusqlite::Error> {
        // (A cross join is run as it is written: a search for each series, and not through all values.)
        let mut query = self.db.prepare(
            "SELECT addr, prop, ts, value FROM series CROSS JOIN value
             ON series = id AND ts = (SELECT max(ts) FROM value WHERE series = id)
             WHERE prop NOT IN (?1, ?2)",
        )?;
        let mut rows = query.query([radio::SIGNAL, radio::NOISE])?;
        let mut nodes: BTreeMap<u32, BTreeMap<String, payload::State>> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let value = match row.get(3)? {
                Sql::Integer(yes) => json!(yes != 0),
                Sql::Real(n) if n.fract() == 0.0 && n.abs() < 1e15 => json!(n as i64),
                Sql::Real(n) => json!(n),
                Sql::Text(text) => json!(text),
                Sql::Null | Sql::Blob(_) => continue,
            };
            let ts = row.get::<_, i64>(2)?.unsigned_abs();
            (nodes.entry(row.get(0)?).or_default()).insert(row.get(1)?, payload::State { value, ts });
        }
        Ok(nodes)
    }

    fn values(&self, query: &ValuesQuery) -> Result<Vec<Values>, rusqlite::Error> {
        let (from, to, stretch) = query.stretches();
        let mut before = self.db.prepare_cached(
            "SELECT value FROM value WHERE series = ?1 AND ts < ?2 AND typeof(value) != 'text'
             ORDER BY ts DESC LIMIT 1",
        )?;
        let mut stretches = self.db.prepare_cached(
            "SELECT CAST(avg(ts) AS INTEGER), avg(value), min(value), max(value) FROM value
             WHERE series = ?1 AND ts >= ?2 AND ts < ?3 AND typeof(value) != 'text'
             GROUP BY (ts - ?2) / ?4 ORDER BY 1",
        )?;
        let mut all = Vec::with_capacity(query.series.len());
        for series in &query.series {
            let mut values = Values {
                series: series.clone(),
                before: None,
                points: Vec::new(),
            };
            if let Some(id) = self.known_series(series.addr, &series.prop)? {
                values.before = before.query_row(params![id, from], |row| row.get(0)).optional()?;
                values.points = stretches
                    .query_map(params![id, from, to, stretch], |row| {
                        let ts: i64 = row.get(0)?;
                        Ok(Point(ts.unsigned_abs(), row.get(1)?, row.get(2)?, row.get(3)?))
                    })?
                    .collect::<Result<_, _>>()?;
            }
            all.push(values);
        }
        Ok(all)
    }

    fn activity(&self, query: &ValuesQuery) -> Result<Vec<Activity>, rusqlite::Error> {
        let (from, to, stretch) = query.stretches();
        let mut counted = self.db.prepare_cached(
            "SELECT ?2 + (ts - ?2) / ?4 * ?4, count(*) FROM event
             WHERE series = ?1 AND ts >= ?2 AND ts < ?3 GROUP BY 1 ORDER BY 1",
        )?;
        let mut all = Vec::with_capacity(query.series.len());
        for series in &query.series {
            let counts = match self.known_series(series.addr, &series.prop)? {
                Some(id) => counted
                    .query_map(params![id, from, to, stretch], |row| {
                        let begin: i64 = row.get(0)?;
                        Ok((begin.unsigned_abs(), row.get(1)?))
                    })?
                    .collect::<Result<_, _>>()?,
                None => Vec::new(),
            };
            all.push(Activity {
                series: series.clone(),
                stretch: stretch.unsigned_abs(),
                counts,
            });
        }
        Ok(all)
    }

    fn events(&self, query: &EventsQuery) -> Result<Vec<EventRecord>, rusqlite::Error> {
        let mut conditions = Vec::new();
        let mut given: Vec<Box<dyn ToSql>> = Vec::new();
        let mut only = |condition: &str, value: Box<dyn ToSql>| {
            given.push(value);
            conditions.push(condition.replace('?', &format!("?{}", given.len())));
        };
        if let Some(addrs) = &query.addrs {
            let list = Value::from(addrs.clone()).to_string();
            only("s.addr IN (SELECT value FROM json_each(?))", Box::new(list));
        }
        if let Some(prop) = &query.prop {
            only("s.prop = ?", Box::new(prop.clone()));
        }
        if let Some(from) = query.from_ts {
            only("e.ts >= ?", Box::new(signed(from)));
        }
        if let Some(to) = query.to_ts {
            only("e.ts < ?", Box::new(signed(to)));
        }
        if let Some(before) = query.before {
            only("e.id < ?", Box::new(before));
        }
        let filter = match conditions.is_empty() {
            true => String::new(),
            false => format!("WHERE {}", conditions.join(" AND ")),
        };
        self.db
            .prepare(&format!(
                "SELECT e.id, s.addr, s.prop, e.value, e.count, e.counter, e.ts
                 FROM event e JOIN series s ON s.id = e.series {filter} ORDER BY e.id DESC LIMIT {}",
                query.limit.min(MAX_EVENTS)
            ))?
            .query_map(
                rusqlite::params_from_iter(given.iter().map(|v| v.as_ref())),
                |row| {
                    let value: String = row.get(3)?;
                    let ts: i64 = row.get(6)?;
                    Ok(EventRecord {
                        id: row.get(0)?,
                        event: EventSample {
                            addr: row.get(1)?,
                            prop: row.get(2)?,
                            value: serde_json::from_str(&value).unwrap_or(Value::String(value)),
                            count: row.get(4)?,
                            counter: row.get(5)?,
                            ts: ts.unsigned_abs(),
                        },
                    })
                },
            )?
            .collect()
    }

    fn info(&self) -> Result<HistoryInfo, rusqlite::Error> {
        let with = |table: &str| -> Result<Vec<Series>, rusqlite::Error> {
            self.db
                .prepare_cached(&format!(
                    "SELECT addr, prop FROM series s
                     WHERE EXISTS (SELECT 1 FROM {table} WHERE series = s.id) ORDER BY addr, prop"
                ))?
                .query_map([], |row| {
                    Ok(Series {
                        addr: row.get(0)?,
                        prop: row.get(1)?,
                    })
                })?
                .collect()
        };
        // The first of each series is found at once; the first of the table is not.
        let oldest: Option<i64> = self.db.query_row(
            "SELECT min(ts) FROM (
                SELECT (SELECT ts FROM value WHERE series = s.id ORDER BY ts LIMIT 1) AS ts FROM series s
                UNION ALL SELECT min(ts) FROM event)",
            [],
            |row| row.get(0),
        )?;
        let pages: i64 = self.db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let free: i64 = self.db.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
        let page: i64 = self.db.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        Ok(HistoryInfo {
            oldest_ts: oldest.map(i64::unsigned_abs),
            bytes: ((pages - free) * page).unsigned_abs(),
            values: with("value")?,
            events: with("event")?,
        })
    }

    /// Delete what is older than `days`; the last value of a property stays, as it may still hold. The age is
    /// that by the newest entry, if that is less: a computer whose clock is years ahead loses nothing.
    fn prune(&self, now: u64, days: u32) -> Result<(), rusqlite::Error> {
        let newest: Option<i64> = self.db.query_row(
            "SELECT max(ts) FROM (SELECT max(ts) AS ts FROM value UNION ALL SELECT max(ts) FROM event)",
            [],
            |row| row.get(0),
        )?;
        let now = newest.map_or(signed(now), |newest| newest.min(signed(now)));
        let oldest = now - i64::from(days) * 86_400;
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM value WHERE ts < ?1
             AND ts < (SELECT max(ts) FROM value last WHERE last.series = value.series)",
            [oldest],
        )?;
        tx.execute("DELETE FROM event WHERE ts < ?1", [oldest])?;
        tx.commit()
    }

    fn forget(&self, addr: Option<u32>) -> Result<(), rusqlite::Error> {
        let of = "series IN (SELECT id FROM series WHERE ?1 IS NULL OR addr = ?1)";
        let tx = self.db.unchecked_transaction()?;
        tx.execute(&format!("DELETE FROM value WHERE {of}"), [addr])?;
        tx.execute(&format!("DELETE FROM event WHERE {of}"), [addr])?;
        tx.execute("DELETE FROM series WHERE ?1 IS NULL OR addr = ?1", [addr])?;
        tx.commit()?;
        // Give the room back: what is deleted here is often nearly all of it. It is deleted all the same when
        // the disk has no room for that.
        if let Err(e) = self.db.execute_batch("VACUUM") {
            tracing::warn!("the history's file stays as large as it was: {e}");
        }
        Ok(())
    }

    /// A line for each value and event, oldest first, as comma-separated values (RFC 4180): what a
    /// spreadsheet and a script read alike. A failed write leaves no file behind.
    fn export(&self, export: &Export) -> std::io::Result<u64> {
        let part = export.path.with_extension("part");
        let written = self
            .write_csv(export, &part)
            .and_then(|lines| std::fs::rename(&part, &export.path).map(|()| lines));
        if written.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        written
    }

    fn write_csv(&self, export: &Export, path: &Path) -> std::io::Result<u64> {
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        write!(file, "time,node,name,property,value,unit\r\n")?;
        let mut rows = self
            .db
            .prepare(
                "SELECT ts, addr, prop, value FROM (
                    SELECT ts, series, value FROM value WHERE ts >= ?1 AND ts < ?2
                    UNION ALL SELECT ts, series, value FROM event WHERE ts >= ?1 AND ts < ?2
                 ) said JOIN series ON series.id = said.series ORDER BY ts, addr, prop",
            )
            .map_err(std::io::Error::other)?;
        let mut rows = rows
            .query(params![signed(export.from_ts), signed(export.to_ts)])
            .map_err(std::io::Error::other)?;
        let mut lines = 0;
        while let Some(row) = rows.next().map_err(std::io::Error::other)? {
            let read = || Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
            let (ts, addr, prop, value): (i64, u32, String, Sql) =
                read().map_err(|e: rusqlite::Error| std::io::Error::other(e))?;
            let series = Series { addr, prop };
            if export.series.as_ref().is_some_and(|only| !only.contains(&series)) {
                continue;
            }
            let value = match value {
                Sql::Integer(n) => n.to_string(),
                // As the property has it: `21.3` is stored as the nearest number to it, which reads back
                // as `21.3`.
                Sql::Real(x) => x.to_string(),
                // An event's is JSON.
                Sql::Text(text) => match serde_json::from_str(&text) {
                    Ok(Value::String(text)) => text,
                    _ => text,
                },
                Sql::Null | Sql::Blob(_) => String::new(),
            };
            let name = export.names.get(&addr).map_or("", String::as_str);
            let unit = export.units.get(&series).map_or("", String::as_str);
            write!(
                file,
                "{},{},{},{},{},{}\r\n",
                local_time(ts),
                tower_mqtt::topics::node_hex(addr),
                quoted(name),
                quoted(&series.prop),
                quoted(&value),
                quoted(unit),
            )?;
            lines += 1;
        }
        file.flush()?;
        Ok(lines)
    }
}

/// `2027-01-01 22:10:05`, the computer's time: what spreadsheets take for a date and a time.
fn local_time(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map_or_else(
        || ts.to_string(),
        |t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        },
    )
}

/// A field as it is, in quotes where it needs them. A text that a spreadsheet would run as a formula (a
/// node says what it likes) gets an apostrophe in front, which makes it a text there.
fn quoted(field: &str) -> String {
    let formula = field.starts_with(['=', '@', '\t', '\r'])
        || (field.starts_with(['+', '-']) && field.parse::<f64>().is_err());
    let field = if formula {
        format!("'{field}")
    } else {
        field.to_string()
    };
    if field.contains(['"', ',', '\r', '\n']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample(addr: u32, prop: &str, ts: u64, value: Value) -> StateSample {
        StateSample {
            addr,
            prop: prop.into(),
            value,
            ts,
        }
    }

    fn event(addr: u32, prop: &str, ts: u64, counter: u32) -> EventSample {
        EventSample {
            addr,
            prop: prop.into(),
            value: json!("click"),
            count: 1,
            counter,
            ts,
        }
    }

    fn series(addr: u32, prop: &str) -> Series {
        Series {
            addr,
            prop: prop.into(),
        }
    }

    fn query(addr: u32, prop: &str, from_ts: u64, to_ts: u64, points: u32) -> ValuesQuery {
        ValuesQuery {
            series: vec![series(addr, prop)],
            from_ts,
            to_ts,
            points,
        }
    }

    fn start(dir: &Path) -> History {
        // Nothing of the tests is too old: their times are near the epoch.
        History::start(dir.join("history.db"), u32::MAX)
    }

    #[test]
    fn values_come_back_as_they_were_and_in_stretches() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        for i in 0..100 {
            history.value(&sample(
                7,
                "temperature/climate",
                1000 + i * 10,
                json!(i as f64 / 10.0),
            ));
        }
        // One by one when there is room for them.
        let all = history
            .values(query(7, "temperature/climate", 1100, 2000, 1000))
            .unwrap();
        assert_eq!(all[0].before, Some(0.9));
        assert_eq!(all[0].points.len(), 90);
        assert_eq!(all[0].points[0], Point(1100, 1.0, 1.0, 1.0));
        // Five stretches of 20 values.
        let all = history
            .values(query(7, "temperature/climate", 1000, 2000, 5))
            .unwrap();
        assert_eq!(all[0].before, None);
        assert_eq!(all[0].points.len(), 5);
        let Point(ts, mean, min, max) = all[0].points[1];
        assert_eq!((ts, min, max), (1295, 2.0, 3.9));
        assert!((mean - 2.95).abs() < 1e-9);
        // A property nobody heard of.
        let none = history.values(query(8, "humidity", 0, 2000, 5)).unwrap();
        assert!(none[0].points.is_empty());
    }

    #[test]
    fn a_value_said_again_adds_nothing_and_a_text_is_no_number() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        for _ in 0..3 {
            history.value(&sample(7, "power-relay", 100, json!(true)));
            history.value(&sample(7, "strip-effect", 100, json!("fire")));
            history.event(&event(7, "button", 100, 5));
        }
        history.value(&sample(7, "power-relay", 110, json!(false)));
        let relay = history.values(query(7, "power-relay", 0, 1000, 1)).unwrap();
        assert_eq!(relay[0].points, [Point(105, 0.5, 0.0, 1.0)]);
        let effect = history.values(query(7, "strip-effect", 0, 1000, 1)).unwrap();
        assert!(effect[0].points.is_empty());
        let events = EventsQuery {
            limit: 10,
            ..EventsQuery::default()
        };
        assert_eq!(history.events(events).unwrap().len(), 1);
    }

    #[test]
    fn events_come_newest_first_by_page_and_by_what_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        for i in 0..5 {
            history.event(&event(7, "button", 100 + i, i as u32));
            history.event(&event(8, "motion", 100 + i, i as u32));
        }
        let page = |before| {
            let query = EventsQuery {
                addrs: Some(vec![7]),
                before,
                limit: 2,
                ..EventsQuery::default()
            };
            history.events(query).unwrap()
        };
        let first = page(None);
        assert_eq!(first[0].event, event(7, "button", 104, 4));
        assert_eq!(first[1].event.counter, 3);
        let second = page(Some(first[1].id));
        assert_eq!(second[0].event.counter, 2);
        let motion = history.events(EventsQuery {
            prop: Some("motion".into()),
            from_ts: Some(101),
            to_ts: Some(103),
            limit: 10,
            ..EventsQuery::default()
        });
        assert_eq!(motion.unwrap().len(), 2);
    }

    #[test]
    fn events_are_counted_by_stretches() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        for (i, ts) in [100, 101, 119, 120, 155, 160].into_iter().enumerate() {
            history.event(&event(7, "motion", ts, i as u32));
        }
        let asked = ValuesQuery {
            series: vec![series(7, "motion"), series(7, "button")],
            from_ts: 100,
            to_ts: 160,
            points: 3,
        };
        let activity = history.activity(asked).unwrap();
        assert_eq!(activity[0].stretch, 20);
        assert_eq!(activity[0].counts, [(100, 3), (120, 1), (140, 1)]);
        assert!(activity[1].counts.is_empty());
    }

    #[test]
    fn what_is_too_old_goes_but_a_propertys_last_value() {
        let dir = tempfile::tempdir().unwrap();
        let day = 86_400;
        let store = Store::open(&dir.path().join("history.db")).unwrap();
        for at in [1, 2, 6, 9] {
            store.value(&sample(7, "humidity", at * day, json!(at))).unwrap();
        }
        store.value(&sample(7, "setpoint", day, json!(21.5))).unwrap();
        store.event(&event(7, "button", day, 1)).unwrap();
        store.prune(10 * day, 5).unwrap();
        let info = store.info().unwrap();
        assert_eq!(info.values, [series(7, "humidity"), series(7, "setpoint")]);
        assert!(info.events.is_empty());
        assert_eq!(info.oldest_ts, Some(day));
        let left = || {
            let humidity = store.values(&query(7, "humidity", 0, 10 * day, 100)).unwrap();
            humidity[0].points.len()
        };
        assert_eq!(left(), 2);
        // A clock far ahead makes nothing older than it is.
        store.prune(10_000 * day, 5).unwrap();
        assert_eq!(left(), 2);
    }

    #[test]
    fn what_each_node_said_last_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        for (addr, prop, ts, value) in [
            (7, "humidity", 100, json!(50)),
            (7, "humidity", 200, json!(50.5)),
            (7, "power-relay", 150, json!(true)),
            (7, "heartbeat", 150, json!(900)),
            (8, "mode", 90, json!("auto")),
        ] {
            history.value(&sample(addr, prop, ts, value));
        }
        let last = history.last().unwrap();
        let of = |addr: u32, prop: &str| (last[&addr][prop].value.clone(), last[&addr][prop].ts);
        assert_eq!(last[&7].len(), 3);
        assert_eq!(of(7, "humidity"), (json!(50.5), 200));
        assert_eq!(of(7, "power-relay"), (json!(true), 150));
        assert_eq!(of(7, "heartbeat"), (json!(900), 150));
        assert_eq!(of(8, "mode"), (json!("auto"), 90));
    }

    #[test]
    fn a_node_is_forgotten_alone_or_with_all() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        for addr in [7, 8] {
            history.value(&sample(addr, "humidity", 100, json!(50)));
            history.event(&event(addr, "button", 100, 1));
        }
        history.forget(Some(7)).unwrap();
        assert_eq!(history.info().unwrap().values, [series(8, "humidity")]);
        history.forget(None).unwrap();
        let info = history.info().unwrap();
        assert!(info.values.is_empty() && info.events.is_empty() && info.oldest_ts.is_none());
    }

    #[test]
    fn the_file_is_closed_at_the_end_and_read_by_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        history.value(&sample(7, "humidity", 100, json!(50)));
        history.end();
        assert_eq!(history.info(), Err(Error::Stopped));
        let next = start(dir.path());
        assert_eq!(next.info().unwrap().values, [series(7, "humidity")]);
    }

    #[test]
    fn a_damaged_file_and_one_of_another_version_are_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        std::fs::write(
            &path,
            "this is no database, but it is long enough to be looked at ".repeat(20),
        )
        .unwrap();
        let history = start(dir.path());
        history.value(&sample(7, "humidity", 100, json!(50)));
        assert_eq!(history.info().unwrap().values.len(), 1);
        history.end();
        assert!(dir.path().join("history.db.old").exists());
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", VERSION + 1).unwrap();
        drop(db);
        assert!(start(dir.path()).info().unwrap().values.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn only_its_user_can_read_it() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        history.value(&sample(7, "humidity", 100, json!(50)));
        history.info().unwrap();
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let file = file.unwrap();
            let mode = file.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", file.path().display());
        }
    }

    #[test]
    fn a_file_that_cannot_be_opened_now_stays_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        std::fs::create_dir(&path).unwrap();
        assert!(Store::open(&path).is_err());
        assert!(path.exists() && !dir.path().join("history.db.old").exists());
    }

    #[test]
    fn a_folder_that_cannot_be_written_leaves_the_rest_running() {
        let history = History::start("/nonexistent/folder/history.db".into(), 90);
        history.value(&sample(7, "humidity", 100, json!(50)));
        assert!(matches!(history.info(), Err(Error::Io(_))));
    }

    #[test]
    fn the_export_is_a_table_a_spreadsheet_reads() {
        let dir = tempfile::tempdir().unwrap();
        let history = start(dir.path());
        history.value(&sample(7, "temperature/climate", 100, json!(21.3)));
        history.value(&sample(8, "humidity", 100, json!(50)));
        history.event(&event(7, "button", 101, 1));
        let path = dir.path().join("out.csv");
        let export = Export {
            path: path.clone(),
            from_ts: 0,
            to_ts: 1000,
            series: Some(vec![series(7, "temperature/climate"), series(7, "button")]),
            names: BTreeMap::from([(7, "the \"big\" room, upstairs".into())]),
            units: BTreeMap::from([(series(7, "temperature/climate"), "°C".into())]),
        };
        assert_eq!(history.export(export).unwrap(), 2);
        let csv = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "time,node,name,property,value,unit");
        let rest = ",0x00000007,\"the \"\"big\"\" room, upstairs\",temperature/climate,21.3,°C";
        assert!(lines[1].ends_with(rest), "{}", lines[1]);
        assert!(lines[2].ends_with(",button,click,"), "{}", lines[2]);
    }

    #[test]
    fn a_text_is_no_formula() {
        assert_eq!(quoted("=1+1"), "'=1+1");
        assert_eq!(quoted("-12.5"), "-12.5");
        assert_eq!(quoted("-x"), "'-x");
        assert_eq!(quoted("a,b"), "\"a,b\"");
    }
}
