//! The statements that a node was asked.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::fs;
use std::hash::{BuildHasher as _, Hash};
use std::io;
use std::net::IpAddr;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oleaph_logs::{Effort, Logs, RequestId};
use parking_lot::{Mutex, RwLock};

use crate::hour::Hour;
use crate::remarks::{Cost, Noted, Remarks};
use crate::revealed::Revealed;
use crate::summary::Tally;
use crate::{Ended, Language, Statement, Summary, Times};

/// How many hours are kept beside the one that runs: seven days.
const KEPT: u64 = 7 * 24;
/// How many statements are told apart within an hour, and in an answer. All
/// others are counted as one for each language of a space.
const MOST: usize = 5_000;
/// How many tables there are of the words of statements, and of what they
/// come to: each has a lock of its own.
const TABLES: usize = 64;
/// How many texts are known in each table, at most.
const TEXTS: usize = 128;
/// Why one failed that nobody waited for to its end, as `PostgreSQL` says it.
const GONE: &str = "57014 query_canceled";

/// The hour since the Unix epoch that `at` is in.
fn hour_of(at: SystemTime) -> u64 {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    since.as_secs().div_euclid(3_600)
}

/// The statements that a node was asked over the last seven days. What was
/// counted is written down as this drops.
#[derive(Debug)]
pub struct Statements {
    dir: PathBuf,
    live: Live,
    now: Mutex<Now>,
    remarks: Arc<Remarks>,
    revealed: Revealed,
    /// What the clock of `revealed` counts from.
    opened: Instant,
}

/// A kind of statement, and how often it was asked lately.
#[derive(Debug)]
struct Kind {
    statement: Arc<Statement>,
    tally: Tally,
}

impl Kind {
    fn new(statement: Statement) -> Arc<Self> {
        Arc::new(Self {
            statement: Arc::new(statement),
            tally: Tally::default(),
        })
    }
}

/// A statement that was asked and has not ended: it failed when it is dropped
/// before, as when whoever asked went away.
#[derive(Debug)]
#[must_use = "it is counted as it ends"]
pub struct Asked {
    counted: Counted,
    began: Instant,
    effort: Mutex<SoFar>,
    /// Its words with their values, if they are to be noted.
    said: Option<String>,
    /// `None` when it is not to be counted.
    ended: Option<Ended>,
}

/// What is known so far of what a statement does.
#[derive(Debug, Default)]
struct SoFar {
    /// How long it ran in vain.
    waited: Option<Duration>,
    read: Option<Effort>,
}

impl SoFar {
    /// All of it, if it is known what was read.
    fn into_effort(self) -> Option<Effort> {
        let waited = self.waited.unwrap_or_default();
        self.read.map(|read| read.waiting(waited))
    }
}

/// Where a statement is counted and remarked on.
#[derive(Debug)]
struct Counted {
    kind: Arc<Kind>,
    /// What it is, also when there is no room to count it by itself.
    statement: Arc<Statement>,
    remarks: Arc<Remarks>,
    /// The number of the request that asked for it, if it has one.
    request: Option<RequestId>,
}

impl Counted {
    /// Counts `times`, of which the answered ones gave so many `rows` after
    /// such an `effort`, and notes what is remarkable of them.
    fn add(&self, times: &Times, (rows, effort): (u64, Option<Effort>)) {
        self.kind.tally.add_all(times);
        self.kind.tally.add_rows(rows);
        if times.has_answered() {
            self.remarks
                .answered(&self.statement, self.cost(times, 1), (rows, effort));
        }
        for (why, count) in times.why() {
            let cost = self.cost(times, *count);
            self.remarks.failed(&self.statement, why.clone(), cost);
        }
    }

    /// What so many as `count` of `times` cost.
    fn cost<'said>(&self, times: &'said Times, count: u64) -> Cost<'said> {
        let cost = Cost::from((times.each(), count)).of(self.request);
        cost.saying(times.said())
    }
}

impl Asked {
    /// The same, asked for by a request with this number, if it has one.
    pub const fn of(mut self, request: Option<RequestId>) -> Self {
        self.counted.request = request;
        self
    }

    /// The same, asked with the values that `given` tells, a line for each. They
    /// are asked for only when they are to be noted.
    pub fn with<L: fmt::Display>(mut self, given: impl IntoIterator<Item = L>) -> Self {
        if let Some(said) = &mut self.said {
            for line in given {
                said.push('\n');
                said.push_str(&line.to_string());
            }
        }
        self
    }

    /// Whether it is noted once it is answered, as it takes so long by now.
    #[must_use]
    pub fn is_noted(&self) -> bool {
        let Counted {
            statement, remarks, ..
        } = &self.counted;
        remarks.notes(statement, self.began.elapsed())
    }

    /// It is about to run again, as others were changing what it was to change.
    pub fn again(&self) {
        self.effort.lock().waited = Some(self.began.elapsed());
    }

    /// It read so many `rows`, or vertices and edges, by the indexes called
    /// `names`.
    pub fn read<'n>(&self, rows: u64, names: impl IntoIterator<Item = &'n str>) {
        self.effort.lock().read = Some(Effort::reading(rows).by(names));
    }

    /// It ended now, as `ended` says.
    pub fn end(mut self, ended: Ended) {
        self.ended = Some(ended);
    }

    /// It has the locks that it needs, and only runs from here on, as another
    /// that is begun: it is noted if it waited for them for long.
    pub fn locked(self) {
        let counted = &self.counted;
        let times = Times::none(self.began.elapsed());
        let cost = counted.cost(&times, 1);
        counted.remarks.locked(&counted.statement, cost);
        self.forget();
    }

    /// It is not counted: it did not run here in the end.
    pub fn forget(mut self) {
        self.ended = None;
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        let Some(ended) = self.ended.take() else {
            return;
        };
        let rows = match ended {
            Ended::Answered(rows) => rows,
            Ended::Failed(_) | Ended::Refused => 0,
        };
        let mut one = Times::none(self.began.elapsed());
        one.add_said(ended, self.said.take());
        let effort = std::mem::take(self.effort.get_mut()).into_effort();
        self.counted.add(&one, (rows, effort));
    }
}

/// The hour that runs.
#[derive(Debug)]
struct Now {
    hour: u64,
    counted: Hour,
}

impl Statements {
    /// The longest that values are noted until somebody [asks](Self::reveal)
    /// for it again.
    pub const MOST_REVEALED: Duration = Revealed::MOST;

    /// Those of the files in `dir`, and all that are asked from now on, of
    /// which those that are slow or fail are written to `logs` too.
    ///
    /// # Errors
    ///
    /// When `dir` cannot be made, or a file in it not read.
    pub fn open(dir: &Path, logs: &Arc<Logs>) -> io::Result<Self> {
        Self::noting(Noted::Slow, dir, logs)
    }

    /// As [`Self::open`], where those that are `noted` are written to `logs`,
    /// not only the slow ones.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub fn noting(noted: Noted, dir: &Path, logs: &Arc<Logs>) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let hour = hour_of(SystemTime::now());
        let statements = Self {
            dir: dir.to_owned(),
            live: Live::default(),
            now: Mutex::new(Now {
                hour,
                counted: Hour::read(&file(dir, hour))?,
            }),
            remarks: Arc::new(Remarks::in_logs(logs, noted)),
            revealed: Revealed::default(),
            opened: Instant::now(),
        };
        statements.remove_before(hour.saturating_sub(KEPT))?;
        Ok(statements)
    }

    /// The space with the id `space` is asked the statement `text` in
    /// `language`, from now on until [`Asked::end`].
    pub fn begin(&self, space: u64, (language, text): (Language, &str)) -> Asked {
        Asked {
            counted: self.counted(space, language, text),
            began: Instant::now(),
            effort: Mutex::default(),
            said: self.reveals(space).then(|| text.to_owned()),
            ended: Some(Ended::Failed(Cow::Borrowed(GONE))),
        }
    }

    /// From now on the statements of the space with the id `space` that are
    /// noted are so with their values, for as long as `lasting`, but for an hour
    /// at most. With no time, they are not any more. The logs tell that `who`
    /// asked for it.
    pub fn reveal(&self, space: u64, lasting: Duration, who: &str) {
        let lasting = self.revealed.reveal(space, lasting, self.opened.elapsed());
        self.remarks.revealed((space, lasting), who);
    }

    /// Whether the statements of the space with the id `space` are noted with
    /// their values now.
    #[must_use]
    pub fn reveals(&self, space: u64) -> bool {
        self.revealed.has(space, self.opened.elapsed())
    }

    /// The space with the id `space` was asked the statement `text` in
    /// `language` so many `times`.
    pub fn count(&self, space: u64, (language, text): (Language, &str), times: &Times) {
        self.counted(space, language, text).add(times, (0, None));
    }

    /// A client at `from` was not let in to the space with the id `space`, for
    /// the reason `why`. The logs tell of it as of a statement that failed.
    pub fn turned_away(&self, space: u64, from: IpAddr, why: impl Into<Cow<'static, str>>) {
        self.remarks.turned_away(space, from, why.into());
    }

    fn counted(&self, space: u64, language: Language, text: &str) -> Counted {
        let kind = self.live.kind(space, language, text);
        let statement = if kind.statement.is_others() {
            Arc::new(Statement::of(space, language, text))
        } else {
            Arc::clone(&kind.statement)
        };
        Counted {
            kind,
            statement,
            remarks: Arc::clone(&self.remarks),
            request: None,
        }
    }

    /// Writes down what was counted, and what failed again. It is for each
    /// minute, and for the end: a crash loses what was counted since.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or a file that is too old not removed. It is
    /// written the next time then.
    pub fn settle(&self) -> io::Result<()> {
        self.remarks.settle();
        self.settle_at(hour_of(SystemTime::now()))
    }

    fn settle_at(&self, hour: u64) -> io::Result<()> {
        let mut now = self.now.lock();
        if hour == now.hour {
            self.live.pour(&mut now.counted);
            return now.counted.write(&file(&self.dir, hour));
        }
        // What was asked since the last minute counts to the hour before.
        self.live.empty(&mut now.counted);
        let written = now.counted.write(&file(&self.dir, now.hour));
        *now = Now {
            hour,
            counted: Hour::read(&file(&self.dir, hour))?,
        };
        drop(now);
        written?;
        self.remove_before(hour.saturating_sub(KEPT))
    }

    /// What the space with the id `space` was asked within `period`, by whole
    /// hours: what took the longest all in all comes first.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn asked(
        &self,
        space: u64,
        period: RangeInclusive<SystemTime>,
    ) -> io::Result<Vec<(Statement, Summary)>> {
        let mut asked = Hour::default();
        let mut now = self.now.lock();
        self.live.pour(&mut now.counted);
        let hour = now.hour;
        let wanted = hour_of(*period.start())..=hour_of(*period.end());
        if wanted.contains(&hour) {
            asked.add_of(space, &now.counted);
        }
        drop(now);
        for (kept, path) in self.files()? {
            if kept != hour && wanted.contains(&kept) {
                asked.add_of(space, &Hour::read(&path)?);
            }
        }
        Ok(asked.into_most(MOST))
    }

    /// The files, by the hour that they are of.
    fn files(&self) -> io::Result<Vec<(u64, PathBuf)>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(hour) = name.to_str().and_then(|name| name.parse().ok()) {
                files.push((hour, entry.path()));
            }
        }
        Ok(files)
    }

    fn remove_before(&self, first: u64) -> io::Result<()> {
        let files = self.files()?.into_iter();
        for (_, path) in files.filter(|(hour, _)| *hour < first) {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

impl Drop for Statements {
    fn drop(&mut self) {
        // Nobody is left to tell of it.
        drop(self.settle());
    }
}

fn file(dir: &Path, hour: u64) -> PathBuf {
    dir.join(hour.to_string())
}

/// What is counted right now.
#[derive(Debug)]
struct Live {
    hasher: RandomState,
    /// What statements that were asked lately come to, by a hash of their
    /// text: they are not worded again.
    texts: [RwLock<HashMap<u64, Arc<Kind>>>; TABLES],
    told: [Mutex<HashMap<Arc<Statement>, Arc<Kind>>>; TABLES],
    /// How many statements there are in `told`.
    count: AtomicUsize,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            hasher: RandomState::new(),
            texts: [(); TABLES].map(|()| RwLock::default()),
            told: [(); TABLES].map(|()| Mutex::default()),
            count: AtomicUsize::new(0),
        }
    }
}

impl Live {
    /// Where the statement `text` in `language` is counted.
    fn kind(&self, space: u64, language: Language, text: &str) -> Arc<Kind> {
        let hash = self.hasher.hash_one((space, language, text));
        let Some(texts) = table(&self.texts, hash) else {
            return Kind::new(Statement::of(space, language, text));
        };
        if let Some(known) = texts.read().get(&hash) {
            return Arc::clone(known);
        }
        let kind = self.told(Statement::of(space, language, text));
        let mut texts = texts.write();
        if texts.len() >= TEXTS {
            texts.clear();
        }
        let _raced = texts.insert(hash, Arc::clone(&kind));
        kind
    }

    fn told(&self, statement: Statement) -> Arc<Kind> {
        let Some(table) = table(&self.told, self.hash(&statement)) else {
            return Kind::new(statement);
        };
        let mut told = table.lock();
        if let Some(known) = told.get(&statement) {
            return Arc::clone(known);
        }
        let others = statement.others();
        if self.count.load(Ordering::Relaxed) >= MOST && statement != others {
            drop(told);
            return self.told(others);
        }
        let _count = self.count.fetch_add(1, Ordering::Relaxed);
        let kind = Kind::new(statement);
        let _new = told.insert(Arc::clone(&kind.statement), Arc::clone(&kind));
        kind
    }

    fn hash(&self, of: &impl Hash) -> u64 {
        self.hasher.hash_one(of)
    }

    /// Moves what was counted to `hour`.
    fn pour(&self, hour: &mut Hour) {
        for table in &self.told {
            pour(&table.lock(), hour);
        }
    }

    /// Moves what was counted to `hour`, and forgets the statements but those
    /// that have not ended: the next hour may have others.
    fn empty(&self, hour: &mut Hour) {
        for texts in &self.texts {
            texts.write().clear();
        }
        for table in &self.told {
            let mut told = table.lock();
            pour(&told, hour);
            let before = told.len();
            // Whoever is to count one more holds where, and got it under the
            // lock.
            told.retain(|_, kind| Arc::strong_count(kind) > 1);
            let gone = before.saturating_sub(told.len());
            drop(told);
            let _count = self.count.fetch_sub(gone, Ordering::Relaxed);
        }
    }
}

fn pour(told: &HashMap<Arc<Statement>, Arc<Kind>>, hour: &mut Hour) {
    for (statement, kind) in told {
        let summary = kind.tally.take();
        if !summary.is_empty() {
            hour.add(statement, &summary);
        }
    }
}

/// The one of `tables` that is for `hash`.
fn table<T>(tables: &[T; TABLES], hash: u64) -> Option<&T> {
    let tables_len = u64::try_from(TABLES).ok()?;
    tables.get(usize::try_from(hash.checked_rem(tables_len)?).ok()?)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use oleaph_logs::{Entry, Level, Limits, Line, Logs, Owner, Place, Query};

    use super::{MOST, Statements};
    use crate::{Ended, Language, Noted, Summary, Times};

    /// Those in `dir`, which note nothing anywhere.
    fn open(dir: &Path) -> Statements {
        let logs = Logs::open(dir.join("logs"), Limits::default()).unwrap();
        Statements::open(&dir.join("statements"), &Arc::new(logs)).unwrap()
    }

    /// The moment that `hour` begins.
    fn at(hour: u64) -> SystemTime {
        UNIX_EPOCH
            .checked_add(Duration::from_secs(hour.saturating_mul(3_600)))
            .unwrap()
    }

    /// What `space` was asked in `hours`, and how often.
    fn asked(statements: &Statements, space: u64, hours: (u64, u64)) -> Vec<(String, u64)> {
        let period = at(hours.0)..=at(hours.1);
        let asked = statements.asked(space, period).unwrap();
        let told = |(statement, summary): (_, Summary)| {
            let statement: crate::Statement = statement;
            (statement.text().to_owned(), summary.count())
        };
        asked.into_iter().map(told).collect()
    }

    fn select(statements: &Statements, space: u64, id: usize) {
        let text = format!("SELECT {id}");
        let asked = statements.begin(space, (Language::Sql, &text));
        asked.end(Ended::Answered(1));
    }

    #[test]
    fn statements_are_counted_for_their_space_and_live_on() {
        let dir = tempfile::tempdir().unwrap();
        let one = |count| vec![("SELECT ?".to_owned(), count)];
        let statements = open(dir.path());
        let now = statements.now.lock().hour;
        // The hour may change as this runs.
        let hours = (now, now + 1);
        for id in 0..300 {
            select(&statements, 1, id);
            select(&statements, 1, 7);
        }
        select(&statements, 2, 0);
        let elsewhere = statements.begin(2, (Language::Sql, "SELECT 1"));
        elsewhere.forget();
        assert_eq!(asked(&statements, 1, hours), one(600));
        assert_eq!(asked(&statements, 1, hours), one(600), "asked again");
        assert_eq!(asked(&statements, 2, hours), one(1));
        assert_eq!(asked(&statements, 3, hours), []);
        assert_eq!(asked(&statements, 1, (0, now - 1)), [], "before");
        assert_eq!(asked(&statements, 1, (now + 2, now + 3)), [], "after");
        drop(statements);
        let next = open(dir.path());
        select(&next, 1, 5);
        assert_eq!(asked(&next, 1, hours), one(601));
    }

    #[test]
    fn what_is_known_is_spread_over_all_tables() {
        let dir = tempfile::tempdir().unwrap();
        let statements = open(dir.path());
        for table in 0..500 {
            let text = format!("SELECT a FROM t{table}");
            statements.begin(1, (Language::Sql, &text)).forget();
        }
        let known = statements.live.texts.iter().map(|texts| texts.read().len());
        assert_eq!(known.sum::<usize>(), 500, "each is worded once");
        let mut told = statements.live.told.iter().map(|told| told.lock().len());
        assert!(told.all(|held| held < 100), "no table has them all");
    }

    #[test]
    fn hours_are_told_apart_and_the_oldest_go() {
        let dir = tempfile::tempdir().unwrap();
        let statements = open(dir.path());
        let first = statements.now.lock().hour;
        select(&statements, 1, 1);
        statements.settle_at(first + 1).unwrap();
        select(&statements, 1, 2);
        select(&statements, 1, 3);
        let one = |count| vec![("SELECT ?".to_owned(), count)];
        assert_eq!(asked(&statements, 1, (first, first)), one(1));
        assert_eq!(asked(&statements, 1, (first + 1, first + 1)), one(2));
        assert_eq!(asked(&statements, 1, (first, first + 1)), one(3));
        statements.settle_at(first + 1).unwrap();
        fs::write(dir.path().join("statements/not an hour"), "").unwrap();
        let week = 7 * 24;
        statements.settle_at(first + week).unwrap();
        assert_eq!(asked(&statements, 1, (first, first + week)), one(3));
        statements.settle_at(first + week + 1).unwrap();
        assert_eq!(asked(&statements, 1, (first, first + week)), one(2));
        assert!(dir.path().join("statements/not an hour").exists());
    }

    #[test]
    fn one_that_runs_as_the_hour_ends_counts_to_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let statements = open(dir.path());
        let first = statements.now.lock().hour;
        select(&statements, 1, 1);
        let running = statements.begin(1, (Language::Sql, "SELECT 2"));
        statements.settle_at(first + 1).unwrap();
        running.end(Ended::Answered(1));
        select(&statements, 1, 3);
        let one = |count| vec![("SELECT ?".to_owned(), count)];
        assert_eq!(asked(&statements, 1, (first, first)), one(1));
        assert_eq!(asked(&statements, 1, (first + 1, first + 1)), one(2));
    }

    //= docs/queries.md#see-what-costs-time
    //# Each node tells 5,000 statements apart in an hour, and counts all others as
    //# `(others)`.
    #[test]
    fn those_past_the_room_are_counted_together_until_the_hour_ends() {
        let dir = tempfile::tempdir().unwrap();
        let statements = open(dir.path());
        let first = statements.now.lock().hour;
        let ask = |table: usize| {
            let text = format!("SELECT a FROM t{table}");
            drop(statements.begin(1, (Language::Sql, &text)));
        };
        for table in 0..MOST + 10 {
            ask(table);
        }
        ask(0);
        let live = &statements.live;
        assert_eq!(live.count.load(Ordering::Relaxed), MOST + 1, "and others");
        let last = statements.begin(1, (Language::Sql, "SELECT a FROM last"));
        assert_eq!(last.counted.statement.text(), "SELECT a FROM last");
        last.forget();
        let told = asked(&statements, 1, (first, first));
        assert_eq!(told.len(), MOST + 1);
        let others = told.iter().find(|(text, _)| text == "(others)").unwrap();
        assert_eq!(others.1, 10);
        statements.settle_at(first + 1).unwrap();
        ask(MOST + 1);
        let next = asked(&statements, 1, (first + 1, first + 1));
        assert_eq!(next, [(format!("SELECT a FROM t{}", MOST + 1), 1)]);
    }

    //= docs/queries.md#see-each-one-that-is-slow-or-fails
    //# A statement that is misspelt is not shown here.
    //= docs/queries.md#see-the-values-for-a-while
    //# `--values off` ends it at once.
    //= docs/queries.md#see-the-values-for-a-while
    //# The logs show who asked for it, and when, as `setting`.
    #[test]
    fn values_are_noted_while_somebody_asks_for_them() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let statements = Statements::open(dir.path(), &logs).unwrap();
        let fail = |space, table: &str| {
            let text = format!("SELECT 5\nFROM {table}");
            let asked = statements.begin(space, (Language::Sql, &text));
            let why = Ended::Failed(Cow::Borrowed("why"));
            asked.with(["$1 = 'Rex'"]).end(why.clone());
            let mut times = Times::none(Duration::ZERO);
            let get = statements.reveals(space).then(|| format!("get {table}"));
            times.add_said(why, get);
            statements.count(space, (Language::Redis, table), &times);
        };
        fail(1, "a");
        statements.reveal(1, Duration::from_mins(5), "me");
        fail(1, "b");
        fail(2, "b");
        statements.reveal(1, Duration::ZERO, "me");
        fail(1, "c");
        let noted = |space| {
            let found = logs.find(&Owner::database(Place::Space(space)), &Query::last(99));
            let found = found.unwrap();
            let entries = found.entries().iter();
            let told = entries.map(|entry| {
                let lines: Vec<_> = entry.lines().iter().map(Line::text).collect();
                (entry.work().asked().to_owned(), lines.join("|"))
            });
            told.collect::<BTreeMap<_, _>>()
        };
        let expected = [
            ("SELECT ? FROM a", ""),
            ("a", ""),
            ("values are noted for 300s", "asked by me"),
            ("SELECT ? FROM b", "SELECT 5|FROM b|$1 = 'Rex'"),
            ("b", "get b"),
            ("values are not noted", "asked by me"),
            ("SELECT ? FROM c", ""),
            ("c", ""),
        ];
        let expected = expected.map(|(asked, said)| (asked.to_owned(), said.to_owned()));
        assert_eq!(noted(1), expected.into());
        assert!(noted(2).values().all(String::is_empty), "{:?}", noted(2));
    }

    #[test]
    fn a_client_that_is_not_let_in_is_among_what_the_space_logs() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let statements = Statements::open(dir.path(), &logs).unwrap();
        statements.turned_away(1, [192, 0, 2, 1].into(), "why");
        let found = logs
            .find(&Owner::database(Place::Space(1)), &Query::last(2))
            .unwrap();
        let asked = found.entries().iter().map(|entry| entry.work().asked());
        assert_eq!(asked.collect::<Vec<_>>(), ["192.0.2.1"]);
    }

    #[test]
    fn what_is_slow_tells_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let statements = Statements::open(dir.path(), &logs).unwrap();
        let sql = || statements.begin(1, (Language::Sql, "SELECT a"));
        let second = Duration::from_secs(1);
        let quick = sql();
        assert!(!quick.is_noted());
        quick.forget();
        let mut one = sql();
        one.began = one.began.checked_sub(second).unwrap();
        assert!(one.is_noted());
        one.again();
        one.read(7, ["by_a"]);
        one.end(Ended::Answered(1));
        let mut other = sql();
        other.began = other.began.checked_sub(second).unwrap();
        other.again();
        other.end(Ended::Answered(1));
        let found = logs
            .find(&Owner::database(Place::Space(1)), &Query::last(99))
            .unwrap();
        let efforts: Vec<_> = found.entries().iter().map(Entry::effort).collect();
        let [Some(effort), None] = efforts[..] else {
            panic!("{efforts:?}");
        };
        assert_eq!(effort.read(), 7);
        assert_eq!(effort.indexes(), ["by_a"]);
        assert!((1..9).contains(&effort.waited().as_secs()), "{effort}");
    }

    //= docs/queries.md#see-each-one-that-is-slow-or-fails
    //# A statement that waited a second or more for a lock of `pg_advisory_lock` or its like
    //# shows with the line `waited for a lock`.
    #[test]
    fn what_waited_for_a_lock_for_long_is_noted_and_not_counted() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let statements = Statements::open(dir.path(), &logs).unwrap();
        let noted = || {
            logs.find(&Owner::database(Place::Space(1)), &Query::last(99))
                .unwrap()
        };
        for waited in [Duration::from_millis(500), Duration::from_secs(1)] {
            assert_eq!(noted().entries(), []);
            let mut one = statements.begin(1, (Language::Sql, "SELECT a"));
            one.began = one.began.checked_sub(waited).unwrap();
            one.locked();
        }
        let noted = noted();
        let lines = noted
            .entries()
            .iter()
            .flat_map(|entry| entry.lines().iter());
        let lines: Vec<_> = lines.map(|line| (line.level(), line.text())).collect();
        assert_eq!(lines, [(Level::Warn, "waited for a lock")]);
        assert_eq!(asked(&statements, 1, (0, u64::from(u32::MAX))), []);
    }

    #[test]
    fn all_of_them_are_noted_where_that_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let statements = Statements::noting(Noted::Every, dir.path(), &logs).unwrap();
        select(&statements, 1, 1);
        let found = logs
            .find(&Owner::database(Place::Space(1)), &Query::last(99))
            .unwrap();
        assert_eq!(found.entries().len(), 1);
    }

    #[test]
    fn what_is_slow_or_fails_is_in_the_logs_of_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let statements = Statements::open(dir.path(), &logs).unwrap();
        let sql = |text| statements.begin(1, (Language::Sql, text));
        sql("SELECT 1").end(Ended::Answered(1));
        sql("SELEC 1").end(Ended::Refused);
        sql("SELECT 'a'").end(Ended::Failed("22003 out_of_range".into()));
        drop(sql("SELECT b"));
        let mut times = Times::none(Duration::from_millis(10));
        for ended in [
            Ended::Answered(0),
            Ended::Failed("WRONGTYPE".into()),
            Ended::Failed("WRONGTYPE".into()),
        ] {
            times.add(ended);
        }
        statements.count(1, (Language::Redis, "lpush"), &times);
        let noted = || {
            let found = logs
                .find(&Owner::database(Place::Space(1)), &Query::last(99))
                .unwrap();
            let entries = found.entries().iter().map(ToString::to_string);
            let one = |said: String| {
                let (said, more) = said.split_once(" request ").unwrap();
                let why = more.split_once('\n').map_or("", |(_, why)| why.trim());
                format!("{said}: {why}")
            };
            let mut all: Vec<_> = entries.map(one).collect();
            all.sort();
            all
        };
        let first = [
            "redis lpush failed 2 times: failed WRONGTYPE",
            "redis lpush ok: ",
            "sql SELECT ? failed: failed 22003 out_of_range",
            "sql SELECT b failed: failed 57014 query_canceled",
        ];
        assert_eq!(noted(), first);
        drop(sql("SELECT b"));
        drop(sql("SELECT b"));
        assert_eq!(noted(), first, "the rest is told together");
        statements.settle().unwrap();
        assert!(noted().iter().any(|said| said.contains("b failed 2 times")));
    }
}
