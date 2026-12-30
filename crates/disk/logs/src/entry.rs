//! What is kept of one call of an app.

mod said;
mod told;

use std::fmt::Write as _;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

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
}

impl Trigger {
    const ALL: [Self; 7] = [
        Self::Http,
        Self::Procedure,
        Self::Answer,
        Self::Message,
        Self::Daemon,
        Self::Setup,
        Self::Migration,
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
    version: [u8; 32],
    trigger: Trigger,
    asked: String,
}

impl Work {
    /// The version of the app with the digest `version` was asked `asked`,
    /// the path of a request or the name of a procedure.
    #[must_use]
    pub fn new(version: [u8; 32], trigger: Trigger, asked: &str) -> Self {
        Self {
            version,
            trigger,
            asked: lines::cut(asked, MOST_TEXT),
        }
    }

    /// The digest of the version of the app that ran.
    #[must_use]
    pub const fn version(&self) -> [u8; 32] {
        self.version
    }

    /// What made the call.
    #[must_use]
    pub const fn trigger(&self) -> Trigger {
        self.trigger
    }

    /// The first digits of the digest of the version of the app that ran, as
    /// people are shown it.
    fn short_version(&self) -> String {
        let mut digits = String::new();
        for byte in self.version() {
            let _written = write!(digits, "{byte:02x}");
        }
        digits.truncate(DIGITS);
        digits
    }

    /// The path of the request, or the name of the procedure.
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
        out.extend_from_slice(&self.version);
        out.push(self.trigger.tag());
        put_bytes(out, self.asked.as_bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            version: reader.read()?,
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
    /// It failed, for the reason given.
    Failed(String),
}

const ANSWERED: u8 = 0;
const DONE: u8 = 1;
const FAILED: u8 = 2;

impl Outcome {
    /// The status that it answered an HTTP request with, if it did.
    const fn status(&self) -> Option<u16> {
        match self {
            Self::Answered(status) => Some(*status),
            Self::Done | Self::Failed(_) => None,
        }
    }

    /// How much it matters: an error when it failed, or answered that it did.
    #[must_use]
    pub const fn level(&self) -> Level {
        match self {
            Self::Answered(500..) | Self::Failed(_) => Level::Error,
            Self::Answered(_) | Self::Done => Level::Info,
        }
    }

    /// Why it failed, if it did.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            Self::Answered(_) | Self::Done => None,
        }
    }

    /// The same, with no more of a reason than is kept.
    fn cut(self) -> Self {
        match self {
            Self::Failed(reason) => Self::Failed(lines::cut(&reason, MOST_TEXT)),
            Self::Answered(_) | Self::Done => self,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Answered(status) => {
                out.push(ANSWERED);
                out.extend_from_slice(&status.to_le_bytes());
            }
            Self::Done => out.push(DONE),
            Self::Failed(reason) => {
                out.push(FAILED);
                put_bytes(out, reason.as_bytes())?;
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read()? {
            ANSWERED => Ok(Self::Answered(reader.read()?)),
            DONE => Ok(Self::Done),
            FAILED => Ok(Self::Failed(lines::text(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What is kept of one call of an app: what it was to do, what it came to,
/// and what it printed.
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

    /// The same, of a call that ran for `took` and burned `fuel`.
    #[must_use]
    pub fn costing(self, took: Duration, fuel: u64) -> Self {
        Self {
            took: u64::try_from(took.as_micros()).unwrap_or(u64::MAX),
            fuel,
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

    /// How long it ran.
    #[must_use]
    pub const fn took(&self) -> Duration {
        Duration::from_micros(self.took)
    }

    /// The fuel it burned.
    #[must_use]
    pub const fn fuel(&self) -> u64 {
        self.fuel
    }

    /// What it printed.
    #[must_use]
    pub const fn lines(&self) -> &Lines {
        &self.lines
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
        self.lines.is_empty() && self.level() < Level::Error && self.took() < SLOW
    }

    /// About how many bytes it takes.
    pub(crate) fn size(&self) -> u64 {
        let texts = self.lines.iter().map(|line| line.text().len());
        let texts = texts.chain([
            size_of::<Self>(),
            self.work.size(),
            self.outcome.reason().map_or(0, str::len),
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
        for number in [self.at.millis(), self.took, self.fuel, self.shard] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        out.extend_from_slice(&self.request.bytes());
        self.work.encode(out)?;
        self.outcome.encode(out)?;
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
            request: RequestId::from_bytes(reader.read()?),
            work: Work::decode(reader)?,
            outcome: Outcome::decode(reader)?,
            lines: Lines::decode(reader)?,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Entry, MOST_TEXT, Outcome, Trigger, Work};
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
            ".*".prop_map(Outcome::Failed),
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
        let cost = (any::<u32>(), any::<u64>());
        (of, outcome(), printed, cost).prop_map(|(of, outcome, printed, (took, fuel))| {
            let (at, request, shard, trigger, asked) = of;
            let mut lines = Lines::default();
            for (level, text) in &printed {
                lines.push(*level, text);
            }
            let work = Work::new([9; 32], trigger, &asked);
            let entry = Entry::new(Moment::from_millis(at), work, outcome, lines);
            let entry = entry.of(RequestId::from_bytes(request)).on(shard);
            entry.costing(Duration::from_micros(took.into()), fuel)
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
                of.outcome().clone(), of.work().clone(),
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
        assert!(Trigger::tagged(7).is_err());
        assert!(Outcome::decode(&mut Reader::new(&[3])).is_err());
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
                "migration"
            ]
        );
    }

    #[test]
    fn an_entry_tells_where_it_ran_and_what_it_cost() {
        let took = Duration::from_micros(7);
        let entry = said(1, &[]).on(3).costing(took, 5);
        assert_eq!((entry.shard(), entry.fuel()), (3, 5));
        assert_eq!((entry.at().millis(), entry.took()), (1, took));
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
        assert_eq!(kept.version(), [7; 32]);
        assert_eq!(kept.trigger(), Trigger::Procedure);
    }
}
