//! What is kept of one call of an app, or of one statement that a space was
//! asked.

mod effort;
mod record;
mod said;
mod told;

use std::fmt::Write as _;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

pub use self::effort::Effort;
pub use self::record::{Fact, Record, Records};
use crate::lines::{self, Level, Lines};
use crate::{Moment, RequestId};

/// The most bytes that are kept of what a call was asked, and of why it
/// failed.
const MOST_TEXT: usize = 16 << 10;
/// How many digits of the digest of a version are shown.
const DIGITS: usize = 12;
/// How long a call may take before it is kept though it printed nothing.
const SLOW: Duration = Duration::from_secs(1);

/// What made a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Trigger {
    /// An HTTP request.
    Http,
    /// A client that called a procedure.
    Procedure,
    /// A timer of the app, or the answer to a request that it made.
    Answer,
    /// A message from an app.
    Message,
    /// The program of a daemon.
    Daemon,
    /// The space, which sets the app up before its first call.
    Setup,
    /// The space, which has the app bring its data to another format.
    Migration,
    /// A statement in SQL.
    Sql,
    /// One in GQL, or Cypher.
    Gql,
    /// A command of Redis.
    Redis,
    /// A client that wanted to connect.
    Login,
    /// Someone who changed what is logged.
    Setting,
    /// Nobody: something happened to the node.
    Node,
}

impl Trigger {
    const ALL: [Self; 13] = [
        Self::Http,
        Self::Procedure,
        Self::Answer,
        Self::Message,
        Self::Daemon,
        Self::Setup,
        Self::Migration,
        Self::Sql,
        Self::Gql,
        Self::Redis,
        Self::Login,
        Self::Setting,
        Self::Node,
    ];

    /// What it is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Procedure => "procedure",
            Self::Answer => "answer",
            Self::Message => "message",
            Self::Daemon => "daemon",
            Self::Setup => "setup",
            Self::Migration => "migration",
            Self::Sql => "sql",
            Self::Gql => "gql",
            Self::Redis => "redis",
            Self::Login => "login",
            Self::Setting => "setting",
            Self::Node => "node",
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Http => 0,
            Self::Procedure => 1,
            Self::Answer => 2,
            Self::Message => 3,
            Self::Daemon => 4,
            Self::Setup => 5,
            Self::Migration => 6,
            Self::Sql => 7,
            Self::Gql => 8,
            Self::Redis => 9,
            Self::Login => 10,
            Self::Setting => 11,
            Self::Node => 12,
        }
    }

    fn tagged(tag: u8) -> Result<Self, DecodeError> {
        let mut all = Self::ALL.into_iter();
        all.find(|trigger| trigger.tag() == tag)
            .ok_or(DecodeError::Tag(tag))
    }
}

/// What a call was to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    /// Of the app, if one ran.
    version: Option<[u8; 32]>,
    trigger: Trigger,
    asked: String,
}

impl Work {
    /// The version of the app with the digest `version` was asked `asked`,
    /// the path of a request or the name of a procedure.
    #[must_use]
    pub fn new(version: [u8; 32], trigger: Trigger, asked: &str) -> Self {
        Self {
            version: Some(version),
            ..Self::statement(trigger, asked)
        }
    }

    /// A space was asked `asked`, a statement without the values in it, in
    /// the language that `trigger` tells.
    #[must_use]
    pub fn statement(trigger: Trigger, asked: &str) -> Self {
        Self {
            version: None,
            trigger,
            asked: lines::cut(asked, MOST_TEXT),
        }
    }

    /// The digest of the version of the app that ran, if one did.
    #[must_use]
    pub const fn version(&self) -> Option<[u8; 32]> {
        self.version
    }

    /// What made the call.
    #[must_use]
    pub const fn trigger(&self) -> Trigger {
        self.trigger
    }

    /// The first digits of the digest of the version of the app that ran, as
    /// people are shown it.
    fn short_version(&self) -> Option<String> {
        let mut digits = String::new();
        for byte in self.version? {
            let _written = write!(digits, "{byte:02x}");
        }
        digits.truncate(DIGITS);
        Some(digits)
    }

    /// The path of the request, the name of the procedure, the statement, or
    /// what happened.
    #[must_use]
    pub fn asked(&self) -> &str {
        &self.asked
    }

    /// Whether what was asked contains `text`.
    fn names(&self, text: &str) -> bool {
        self.asked.contains(text)
    }

    /// How many bytes it takes beside those of its type.
    const fn size(&self) -> usize {
        self.asked.len()
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.version.as_ref().map_or(&[], |version| version))?;
        out.push(self.trigger.tag());
        put_bytes(out, self.asked.as_bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            version: match reader.bytes()? {
                [] => None,
                version => Some(version.try_into().map_err(|_| DecodeError::Invalid)?),
            },
            trigger: Trigger::tagged(reader.read()?)?,
            asked: lines::text(reader)?,
        })
    }
}

/// What a call came to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// It answered an HTTP request with a status.
    Answered(u16),
    /// It did what it was called for.
    Done,
    /// It was a statement, which was answered with so many rows.
    Rows(u64),
    /// It failed, for the reason given.
    Failed(String),
    /// Nothing was called: something happened, which matters so much.
    Happened(Level),
}

const ANSWERED: u8 = 0;
const DONE: u8 = 1;
const FAILED: u8 = 2;
const ROWS: u8 = 3;
const HAPPENED: u8 = 4;

impl Outcome {
    /// The status that it answered an HTTP request with, if it did.
    const fn status(&self) -> Option<u16> {
        match self {
            Self::Answered(status) => Some(*status),
            Self::Done | Self::Rows(_) | Self::Failed(_) | Self::Happened(_) => None,
        }
    }

    /// How many rows it was answered with, if it was a statement and was.
    const fn rows(&self) -> Option<u64> {
        match self {
            Self::Rows(rows) => Some(*rows),
            Self::Answered(_) | Self::Done | Self::Failed(_) | Self::Happened(_) => None,
        }
    }

    /// How much it matters: an error when it failed, or answered that it did.
    #[must_use]
    pub const fn level(&self) -> Level {
        match self {
            Self::Answered(500..) | Self::Failed(_) => Level::Error,
            Self::Answered(_) | Self::Done | Self::Rows(_) => Level::Info,
            Self::Happened(level) => *level,
        }
    }

    /// Why it failed, if it did.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            Self::Answered(_) | Self::Done | Self::Rows(_) | Self::Happened(_) => None,
        }
    }

    /// The same, with no more of a reason than is kept.
    fn cut(self) -> Self {
        match self {
            Self::Failed(reason) => Self::Failed(lines::cut(&reason, MOST_TEXT)),
            Self::Answered(_) | Self::Done | Self::Rows(_) | Self::Happened(_) => self,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Answered(status) => {
                out.push(ANSWERED);
                out.extend_from_slice(&status.to_le_bytes());
            }
            Self::Done => out.push(DONE),
            Self::Rows(rows) => {
                out.push(ROWS);
                out.extend_from_slice(&rows.to_le_bytes());
            }
            Self::Failed(reason) => {
                out.push(FAILED);
                put_bytes(out, reason.as_bytes())?;
            }
            Self::Happened(level) => out.extend_from_slice(&[HAPPENED, level.tag()]),
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read()? {
            ANSWERED => Ok(Self::Answered(reader.read()?)),
            DONE => Ok(Self::Done),
            ROWS => Ok(Self::Rows(reader.read()?)),
            FAILED => Ok(Self::Failed(lines::text(reader)?)),
            HAPPENED => Ok(Self::Happened(Level::tagged(reader.read()?)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What is kept of one call of an app, what it was to do, what it came to and
/// what it printed; or of a statement that a space was asked, likewise; or of
/// something that happened to the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    at: Moment,
    request: RequestId,
    /// The id of the shard it ran on.
    shard: u64,
    work: Work,
    outcome: Outcome,
    /// How long it ran, in microseconds.
    took: u64,
    fuel: u64,
    /// How many there were alike, all of which this stands for.
    times: u64,
    /// What it did, when it was a statement that told of that.
    effort: Option<Effort>,
    lines: Lines,
}

impl Entry {
    /// The call that began `work` at `at` and came to `outcome`, having
    /// printed `lines`.
    #[must_use]
    pub fn new(at: Moment, work: Work, outcome: Outcome, lines: Lines) -> Self {
        Self {
            at,
            request: RequestId::hashed([0; 16]),
            shard: 0,
            work,
            outcome: outcome.cut(),
            took: 0,
            fuel: 0,
            times: 1,
            effort: None,
            lines,
        }
    }

    /// The same, of a call made for `request`.
    #[must_use]
    pub fn of(self, request: RequestId) -> Self {
        Self { request, ..self }
    }

    /// The same, of a call that ran on the shard with the id `shard`.
    #[must_use]
    pub fn on(self, shard: u64) -> Self {
        Self { shard, ..self }
    }

    /// The same, that stands for so many `times` alike.
    #[must_use]
    pub fn times(self, times: u64) -> Self {
        Self { times, ..self }
    }

    /// The same, of a call that ran for `took` and burned `fuel`.
    #[must_use]
    pub fn costing(self, took: Duration, fuel: u64) -> Self {
        Self {
            took: u64::try_from(took.as_micros()).unwrap_or(u64::MAX),
            fuel,
            ..self
        }
    }

    /// The same, of a statement that was answered after such an `effort`.
    #[must_use]
    pub fn after(self, effort: Effort) -> Self {
        Self {
            effort: Some(effort),
            ..self
        }
    }

    /// When the call began.
    #[must_use]
    pub const fn at(&self) -> Moment {
        self.at
    }

    /// The number of the request it was made for.
    #[must_use]
    pub const fn request(&self) -> RequestId {
        self.request
    }

    /// The id of the shard it ran on.
    #[must_use]
    pub const fn shard(&self) -> u64 {
        self.shard
    }

    /// What it was to do.
    #[must_use]
    pub const fn work(&self) -> &Work {
        &self.work
    }

    /// What it came to.
    #[must_use]
    pub const fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// How long it ran, unless it is something that happened, which takes no
    /// time.
    #[must_use]
    pub const fn took(&self) -> Option<Duration> {
        match self.outcome {
            Outcome::Happened(_) => None,
            Outcome::Answered(_) | Outcome::Done | Outcome::Rows(_) | Outcome::Failed(_) => {
                Some(Duration::from_micros(self.took))
            }
        }
    }

    /// The fuel it burned.
    #[must_use]
    pub const fn fuel(&self) -> u64 {
        self.fuel
    }

    /// What it did, when it was a statement that told of that.
    #[must_use]
    pub const fn effort(&self) -> Option<&Effort> {
        self.effort.as_ref()
    }

    /// What it printed.
    #[must_use]
    pub const fn lines(&self) -> &Lines {
        &self.lines
    }

    /// What there is to tell of it.
    #[must_use]
    pub fn records(&self) -> Records<'_> {
        let version = self.work.version.map(|digest| {
            let digits = digest.iter().map(|byte| format!("{byte:02x}"));
            digits.collect()
        });
        let lines = self.lines.iter().map(|line| {
            let mut facts = self.common();
            facts.push(("oleaph.line", Fact::Count(line.number().into())));
            Record {
                name: line.number().to_string(),
                event: None,
                level: line.level(),
                text: line.text().into(),
                facts,
            }
        });
        Records {
            version,
            all: lines.chain([self.came()]).collect(),
        }
    }

    /// What is told with each of its records.
    fn common(&self) -> Vec<(&'static str, Fact<'_>)> {
        vec![
            (
                "oleaph.request",
                Fact::Text(self.request.to_string().into()),
            ),
            ("oleaph.trigger", Fact::text(self.work.trigger.name())),
        ]
    }

    /// What it came to.
    fn came(&self) -> Record<'_> {
        let mut facts = self.common();
        let asked = match self.work.trigger {
            Trigger::Http => "url.path",
            Trigger::Sql | Trigger::Gql | Trigger::Redis => "db.query.text",
            Trigger::Procedure
            | Trigger::Answer
            | Trigger::Message
            | Trigger::Daemon
            | Trigger::Setup
            | Trigger::Migration
            | Trigger::Login
            | Trigger::Setting
            | Trigger::Node => "oleaph.asked",
        };
        facts.push((asked, Fact::text(&self.work.asked)));
        facts.extend(match &self.outcome {
            Outcome::Answered(status) => {
                Some(("http.response.status_code", Fact::Count((*status).into())))
            }
            Outcome::Rows(rows) => Some(("db.response.returned_rows", Fact::Count(*rows))),
            Outcome::Failed(reason) => Some(("exception.message", Fact::text(reason))),
            Outcome::Done | Outcome::Happened(_) => None,
        });
        let took = self.took();
        facts.extend(took.map(|took| ("oleaph.duration", Fact::Seconds(took.as_secs_f64()))));
        facts.push(("oleaph.times", Fact::Count(self.times)));
        let event = if self.work.version.is_some() {
            facts.extend([
                ("oleaph.shard", Fact::Text(self.shard.to_string().into())),
                ("oleaph.fuel", Fact::Count(self.fuel)),
                ("oleaph.lines", Fact::Count(self.lines.count().into())),
            ]);
            "oleaph.call"
        } else {
            "oleaph.statement"
        };
        if let Some(effort) = &self.effort {
            let names = effort.indexes().iter().map(String::as_str);
            facts.extend([
                ("oleaph.rows_read", Fact::Count(effort.read())),
                (
                    "oleaph.waited",
                    Fact::Seconds(effort.waited().as_secs_f64()),
                ),
                ("oleaph.indexes", Fact::Names(names.collect())),
            ]);
        }
        // The heading that `oleaph logs` shows.
        let shown = self.to_string();
        let heading = shown.lines().next().unwrap_or_default().to_owned();
        Record {
            name: "call".to_owned(),
            event: Some(event),
            level: self.level(),
            text: heading.into(),
            facts,
        }
    }

    /// Whether it printed a line that `wanted` wants.
    pub(crate) fn printed(&self, wanted: impl Fn(&lines::Line) -> bool) -> bool {
        self.lines.iter().any(wanted)
    }

    /// The same, with only the lines that `wanted` wants.
    pub(crate) fn only(self, wanted: impl Fn(&lines::Line) -> bool) -> Self {
        Self {
            lines: self.lines.only(wanted),
            ..self
        }
    }

    /// How much what it came to matters.
    const fn level(&self) -> Level {
        self.outcome.level()
    }

    /// The highest level of what it came to and of the lines.
    pub(crate) fn highest(&self) -> Level {
        let levels = self.lines.iter().map(lines::Line::level);
        levels.fold(self.level(), Level::max)
    }

    /// Whether what it came to matters as `least` or more, and what it was
    /// asked, or why it failed, contains `text`.
    pub(crate) fn concerns(&self, least: Level, text: &str) -> bool {
        let reason = self.outcome.reason();
        let says = || reason.is_some_and(|reason| reason.contains(text));
        self.level() >= least && (self.work.names(text) || says())
    }

    /// Whether nothing is to be learned from it: it printed nothing, went
    /// well, and did not take long.
    #[must_use]
    pub fn is_quiet(&self) -> bool {
        let is_of_app = self.work.version.is_some();
        is_of_app
            && self.lines.is_empty()
            && self.level() < Level::Error
            && self.took().is_none_or(|took| took < SLOW)
    }

    /// About how many bytes it takes.
    #[must_use]
    pub fn size(&self) -> u64 {
        let texts = self.lines.iter().map(|line| line.text().len());
        let texts = texts.chain([
            size_of::<Self>(),
            self.work.size(),
            self.outcome.reason().map_or(0, str::len),
            self.effort.as_ref().map_or(0, Effort::size),
        ]);
        let size = texts.fold(0_usize, usize::saturating_add);
        u64::try_from(size).unwrap_or(u64::MAX)
    }

    /// Appends it to `out`, for [`Entry::decode`].
    ///
    /// # Errors
    ///
    /// When a text in it is too long to encode, which none is that it keeps.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        for number in [
            self.at.millis(),
            self.took,
            self.fuel,
            self.shard,
            self.times,
        ] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        out.extend_from_slice(&self.request.bytes());
        self.work.encode(out)?;
        self.outcome.encode(out)?;
        out.push(u8::from(self.effort.is_some()));
        self.effort
            .iter()
            .try_for_each(|effort| effort.encode(out))?;
        self.lines.encode(out)
    }

    /// Reads what [`Entry::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            at: Moment::from_millis(reader.read()?),
            took: reader.read()?,
            fuel: reader.read()?,
            shard: reader.read()?,
            times: reader.read()?,
            request: RequestId::from_bytes(reader.read()?),
            work: Work::decode(reader)?,
            outcome: Outcome::decode(reader)?,
            effort: match reader.read::<u8>()? {
                0 => None,
                1 => Some(Effort::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            },
            lines: Lines::decode(reader)?,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Effort, Entry, Fact, MOST_TEXT, Outcome, Trigger, Work};
    use crate::{Level, Lines, Moment, RequestId};

    /// An entry of `at` whose call printed `said`.
    pub(crate) fn said(at: u64, said: &[(Level, &str)]) -> Entry {
        let mut lines = Lines::default();
        for (level, text) in said {
            lines.push(*level, text);
        }
        let at = Moment::from_millis(at);
        let work = Work::new([7; 32], Trigger::Http, "/add");
        Entry::new(at, work, Outcome::Answered(200), lines)
    }

    fn outcome() -> impl Strategy<Value = Outcome> {
        prop_oneof![
            any::<u16>().prop_map(Outcome::Answered),
            Just(Outcome::Done),
            any::<u64>().prop_map(Outcome::Rows),
            ".*".prop_map(Outcome::Failed),
            proptest::sample::select(Level::ALL.to_vec()).prop_map(Outcome::Happened),
        ]
    }

    fn trigger() -> impl Strategy<Value = Trigger> {
        proptest::sample::select(Trigger::ALL.to_vec())
    }

    pub(crate) fn entry() -> impl Strategy<Value = Entry> {
        let line = (proptest::sample::select(Level::ALL.to_vec()), ".{0,20}");
        let printed = proptest::collection::vec(line, 0..6);
        let of = (
            any::<u64>(),
            any::<[u8; 16]>(),
            any::<u64>(),
            trigger(),
            ".*",
        );
        let version = proptest::option::of(Just([9; 32]));
        let effort = (any::<u64>(), any::<u32>(), proptest::option::of(".{0,9}"));
        let effort = effort.prop_map(|(read, waited, index)| {
            let waited = Duration::from_micros(waited.into());
            Effort::reading(read).waiting(waited).by(index.as_deref())
        });
        let effort = proptest::option::of(effort);
        let cost = (any::<u32>(), any::<u64>(), any::<u64>(), version, effort);
        (of, outcome(), printed, cost).prop_map(|(of, outcome, printed, cost)| {
            let (took, fuel, times, ran, done) = cost;
            let (at, request, shard, trigger, asked) = of;
            let mut lines = Lines::default();
            for (level, text) in &printed {
                lines.push(*level, text);
            }
            let work = Work {
                version: ran,
                ..Work::statement(trigger, &asked)
            };
            let entry = Entry::new(Moment::from_millis(at), work, outcome, lines);
            let entry = entry.of(RequestId::from_bytes(request)).on(shard);
            let took = Duration::from_micros(took.into());
            let entry = entry.costing(took, fuel).times(times);
            Entry {
                effort: done,
                ..entry
            }
        })
    }

    fn encoded(entry: &Entry) -> Vec<u8> {
        let mut out = Vec::new();
        entry.encode(&mut out).unwrap();
        out
    }

    proptest! {
        #[test]
        fn an_entry_reads_as_it_was_written(entry in entry()) {
            let bytes = encoded(&entry);
            let mut reader = Reader::new(&bytes);
            let read = Entry::decode(&mut reader).unwrap();
            prop_assert_eq!(reader.finish(), Ok(()));
            prop_assert_eq!(encoded(&read), bytes);
            prop_assert!(read.lines().iter().eq(entry.lines().iter()));
            prop_assert_eq!(read.lines().count(), entry.lines().count());
            let parts = |of: &Entry| (
                of.at(), of.request(), of.shard(), of.took(), of.fuel(),
                of.outcome().clone(), of.work().clone(), of.effort().cloned(),
            );
            prop_assert_eq!(parts(&read), parts(&entry));
        }

        #[test]
        fn any_bytes_read_as_an_entry_or_not_at_all(bytes: Vec<u8>) {
            let _read = Entry::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn tags_name_one_thing() {
        for trigger in Trigger::ALL {
            assert_eq!(Trigger::tagged(trigger.tag()), Ok(trigger));
        }
        assert!(Trigger::tagged(13).is_err());
        assert!(Outcome::decode(&mut Reader::new(&[5])).is_err());
        let names = Trigger::ALL.map(Trigger::name);
        assert_eq!(
            names,
            [
                "http",
                "procedure",
                "answer",
                "message",
                "daemon",
                "setup",
                "migration",
                "sql",
                "gql",
                "redis",
                "login",
                "setting",
                "node"
            ]
        );
    }

    #[test]
    fn each_record_of_an_entry_names_its_request() {
        let entry = said(1, &[(Level::Warn, "low")]);
        let told = entry.records();
        assert_eq!(told.version, Some("07".repeat(32)));
        let names: Vec<_> = told.all.iter().map(|record| &*record.name).collect();
        assert_eq!(names, ["0", "call"]);
        let common = [
            (
                "oleaph.request",
                Fact::Text(entry.request().to_string().into()),
            ),
            ("oleaph.trigger", Fact::text("http")),
        ];
        for record in &told.all {
            assert!(record.facts.starts_with(&common), "{record:?}");
        }
    }

    #[test]
    fn an_entry_tells_where_it_ran_and_what_it_cost() {
        let took = Duration::from_micros(7);
        let entry = said(1, &[]).on(3).costing(took, 5);
        assert_eq!((entry.shard(), entry.fuel()), (3, 5));
        assert_eq!((entry.at().millis(), entry.took()), (1, Some(took)));
    }

    //= docs/apps.md#read-its-logs
    //# A call that printed nothing and succeeded within a second leaves nothing.
    #[test]
    fn what_went_well_and_said_nothing_is_quiet() {
        let quiet = said(1, &[]);
        let millis = Duration::from_millis;
        assert!(quiet.clone().costing(millis(999), 1).is_quiet());
        assert!(!quiet.clone().costing(millis(1000), 1).is_quiet(), "slow");
        assert!(!said(1, &[(Level::Debug, "")]).is_quiet(), "it printed");
        let came_to = |outcome| Entry {
            outcome,
            ..quiet.clone()
        };
        assert!(came_to(Outcome::Answered(499)).is_quiet());
        assert!(came_to(Outcome::Done).is_quiet());
        assert!(!came_to(Outcome::Answered(500)).is_quiet());
        let asked = Entry {
            work: Work::statement(Trigger::Redis, "get"),
            ..quiet.clone()
        };
        assert!(!asked.is_quiet(), "whoever hands over a statement chose it");
        assert!(!came_to(Outcome::Failed(String::new())).is_quiet());
    }

    #[test]
    fn texts_are_kept_as_far_as_they_may_be_long() {
        let long = "x".repeat(MOST_TEXT + 1);
        let at = Moment::from_millis(1);
        let work = Work::new([7; 32], Trigger::Procedure, &long);
        let failed = Outcome::Failed(long);
        let entry = Entry::new(at, work, failed, Lines::default());
        let most = MOST_TEXT + "…".len();
        assert_eq!(entry.work().asked().len(), most);
        assert_eq!(entry.outcome().reason().map(str::len), Some(most));
        assert_eq!(Outcome::Done.reason(), None);
        assert!(entry.size() > 2 * u64::try_from(MOST_TEXT).unwrap());
        let kept = entry.work();
        assert_eq!(kept.version(), Some([7; 32]));
        assert_eq!(kept.trigger(), Trigger::Procedure);
    }
}
