//! Scripts: operations on one shard's keys that the shard runs as it
//! applies the command, on the values the keys hold then.
//!
//! A client that reads a key, decides, and writes it back needs a round
//! trip to read and a round of consensus to write, and its write fails if
//! another came between. A script sends the decision along instead: the
//! shard reads and writes in one step of its log, so the script needs one
//! round trip and one round of consensus, and nothing can come between.
//! Every replica runs it on the same state, so every replica comes to the
//! same writes and answers.
//!
//! A script runs its operations in order, each seeing the writes of the
//! ones before. It writes all its changes or, when an operation fails,
//! none.
//!
//! A script may also watch keys at a version, as Redis `WATCH` does: it
//! runs only if a read of them there still stands, nothing having written
//! them since. A client that read the keys at that version and decided
//! what to do from them so runs the decision as one step, or learns that
//! it has to read again.

mod holding;
mod list;
mod members;
mod pick;
mod scores;

use std::collections::BTreeSet;

use oleaph_codec::{DecodeError, Reader, put_bytes};

pub(crate) use self::holding::Held;
pub use self::holding::Holding;
use self::holding::Overlay;
pub use self::list::Side;
pub use self::members::{Act, Member, Members};
use self::members::{Head, Presence};
pub use self::pick::Draw;
pub use self::scores::{Beat, Mark, Score, Scored, Scores};

use crate::across::Deadline;
use crate::command::batch::WriteBatch;
use crate::command::txn::ReadSet;
use crate::error::{Error, Result};
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};
use crate::span::Span;
use crate::version::Version;

const OP_GET: u8 = 1;
const OP_PUT: u8 = 2;
const OP_TAKE: u8 = 3;
const OP_ADD: u8 = 4;
const OP_APPEND: u8 = 5;
const OP_EXPIRE: u8 = 6;
const OP_LIFETIME: u8 = 7;
const OP_REAP: u8 = 8;
const OP_MEMBER: u8 = 9;
const OP_CLEAR: u8 = 10;
const OP_REFUSE: u8 = 11;
const OP_EXPIRE_MEMBERS: u8 = 12;
const OP_SCORE: u8 = 13;
const OP_PICK: u8 = 14;
const OP_PUSH: u8 = 15;
const OP_POP: u8 = 16;

const WATCH_NONE: u8 = 0;
const WATCH_SOME: u8 = 1;

const WHEN_ALWAYS: u8 = 1;
const WHEN_ABSENT: u8 = 2;
const WHEN_PRESENT: u8 = 3;

const LIVES_AS_BEFORE: u8 = 0;
const LIVES_ENDING: u8 = 1;

const ENDS_NEVER: u8 = 0;
const ENDS_AT: u8 = 1;
const ENDS_AFTER: u8 = 2;

const RENEW_ALWAYS: u8 = 1;
const RENEW_LASTING: u8 = 2;
const RENEW_EXPIRING: u8 = 3;
const RENEW_LATER: u8 = 4;
const RENEW_SOONER: u8 = 5;
const RENEW_EXPIRING_SOONER: u8 = 6;

/// The longest integer an [`Op::Add`] reads: `-9223372036854775808`.
const MOST_DIGITS: usize = 20;

/// The range an [`Op::Add`] keeps its sum in, both ends included.
///
/// ```
/// use oleaph_storage::Bounds;
///
/// let spendable = Bounds::new(0, i64::MAX).unwrap();
/// assert!(spendable.admits(0) && !spendable.admits(-1));
/// assert!(Bounds::new(1, 0).is_none() && Bounds::new(1, 1).is_some());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    least: i64,
    most: i64,
}

impl Bounds {
    /// Every `i64`: the bounds of an add that only must not overflow.
    pub const ANY: Self = Self {
        least: i64::MIN,
        most: i64::MAX,
    };

    /// From `least` to `most`, unless `least` is the greater.
    #[must_use]
    pub const fn new(least: i64, most: i64) -> Option<Self> {
        if least <= most {
            Some(Self { least, most })
        } else {
            None
        }
    }

    /// Whether `sum` lies within.
    #[must_use]
    pub const fn admits(self, sum: i64) -> bool {
        self.least <= sum && sum <= self.most
    }
}

/// When an [`Op::Put`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum When {
    /// Whatever the key holds.
    Always,
    /// Only if the key holds nothing.
    Absent,
    /// Only if the key holds something.
    Present,
}

impl When {
    /// Whether a key that holds `old` is written.
    #[must_use]
    pub const fn admits(self, old: Option<&[u8]>) -> bool {
        match self {
            Self::Always => true,
            Self::Absent => old.is_none(),
            Self::Present => old.is_some(),
        }
    }
}

/// When a value an operation gives a lifetime ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ends {
    /// Never: it lasts.
    Never,
    /// At this moment.
    At(Deadline),
    /// This many milliseconds after the moment the script runs at.
    After(u64),
}

impl Ends {
    /// The lifetime it gives a value written at `now`.
    #[must_use]
    pub const fn from(self, now: Deadline) -> Lifetime {
        match self {
            Self::Never => Lifetime::Lasting,
            Self::At(deadline) => Lifetime::Until(deadline),
            Self::After(millis) => {
                Lifetime::Until(Deadline::new(now.millis().saturating_add(millis)))
            }
        }
    }

    /// Appends `0` for never, `1 | deadline u64` for at, `2 | millis u64`
    /// for after.
    fn encode(self, out: &mut Vec<u8>) {
        let (tag, millis) = match self {
            Self::Never => (ENDS_NEVER, None),
            Self::At(deadline) => (ENDS_AT, Some(deadline.millis())),
            Self::After(millis) => (ENDS_AFTER, Some(millis)),
        };
        out.push(tag);
        if let Some(millis) = millis {
            out.extend_from_slice(&millis.to_le_bytes());
        }
    }

    /// Reads what [`Ends::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ENDS_NEVER => Ok(Self::Never),
            ENDS_AT => Ok(Self::At(Deadline::new(reader.read()?))),
            ENDS_AFTER => Ok(Self::After(reader.read()?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// How long the value an [`Op::Put`] writes lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lives {
    /// As long as the value it replaces would have, or lasting when there
    /// was none.
    AsBefore,
    /// Until it ends so.
    Ending(Ends),
}

impl Lives {
    /// Appends `0` for as before, or `1` and the end.
    fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::AsBefore => out.push(LIVES_AS_BEFORE),
            Self::Ending(ends) => {
                out.push(LIVES_ENDING);
                ends.encode(out);
            }
        }
    }

    /// Reads what [`Lives::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LIVES_AS_BEFORE => Ok(Self::AsBefore),
            LIVES_ENDING => Ok(Self::Ending(Ends::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// When an [`Op::Expire`] gives a key a new lifetime, by the one it has.
/// A lasting key counts as living longer than any deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Renew {
    /// Whatever lifetime it has.
    Always,
    /// Only if it lasts.
    Lasting,
    /// Only if it has a deadline.
    Expiring,
    /// Only if the new lifetime is longer.
    Later,
    /// Only if the new lifetime is shorter.
    Sooner,
    /// Only if it has a deadline and the new lifetime is shorter.
    ExpiringSooner,
}

impl Renew {
    /// Whether a key living for `old` is given `new`.
    #[must_use]
    pub fn admits(self, old: Lifetime, new: Lifetime) -> bool {
        // Lasting lives longer than any deadline.
        let length = |lifetime: Lifetime| {
            lifetime
                .deadline()
                .map_or(u128::MAX, |at| u128::from(at.millis()))
        };
        match self {
            Self::Always => true,
            Self::Lasting => old == Lifetime::Lasting,
            Self::Expiring => old != Lifetime::Lasting,
            Self::Later => length(new) > length(old),
            Self::Sooner => length(new) < length(old),
            Self::ExpiringSooner => old != Lifetime::Lasting && length(new) < length(old),
        }
    }
}

/// One operation of a [`Script`], and what it answers.
///
/// Every operation sees a key whose value's deadline is at or before the
/// moment the script runs at as holding nothing, but [`Op::Reap`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Op {
    /// Reads `key`: answers its value.
    Get {
        /// The key.
        key: Vec<u8>,
    },
    /// Sets `key` to `value`, living as `lives` says, when it holds what
    /// `when` asks: answers the value it held before, whether or not it
    /// wrote. A value whose deadline has passed removes the key instead.
    Put {
        /// The key.
        key: Vec<u8>,
        /// The new value.
        value: Vec<u8>,
        /// When it writes.
        when: When,
        /// How long the value lives.
        lives: Lives,
    },
    /// Removes `key`: answers the value it held.
    Take {
        /// The key.
        key: Vec<u8>,
    },
    /// Adds `by` to the integer `key` holds in decimal, none being zero:
    /// answers the sum, which it writes in decimal, living as the value
    /// it replaces would have. A sum outside `within` fails the script
    /// ([`Failure::OutOfBounds`](crate::Failure::OutOfBounds)): it spends
    /// only what the key holds.
    Add {
        /// The key.
        key: Vec<u8>,
        /// How much to add.
        by: i64,
        /// The range the sum must stay in.
        within: Bounds,
    },
    /// Appends `value` to what `key` holds: answers the new length. The
    /// value lives as the one it replaces would have.
    Append {
        /// The key.
        key: Vec<u8>,
        /// What to append.
        value: Vec<u8>,
    },
    /// Gives the value `key` holds the lifetime that `ends`, when its
    /// lifetime is what `when` asks: answers 1 if it did, 0 if not or the
    /// key holds nothing. A lifetime whose deadline has passed removes
    /// the key.
    Expire {
        /// The key.
        key: Vec<u8>,
        /// When its new lifetime ends.
        ends: Ends,
        /// When it gives it.
        when: Renew,
    },
    /// Reads how long the value `key` holds lives: answers
    /// [`Answer::Lifetime`].
    Lifetime {
        /// The key.
        key: Vec<u8>,
    },
    /// Removes `key` if it holds a value whose deadline has passed:
    /// answers 1 if it did, 0 if not. A leader sweeps keys so.
    Reap {
        /// The key.
        key: Vec<u8>,
    },
    /// Acts on `member` as `act` says, keeping the count its head holds:
    /// answers as `act` does. A member reads as nothing while its head
    /// is not there; a write that brings the head back first clears what
    /// the members left. See [`Members`].
    Member {
        /// The member.
        member: Member,
        /// What it does to it.
        act: Act,
    },
    /// Removes the head of `members` and every member: answers 1 if the
    /// head was there, 0 if not.
    Clear {
        /// The members.
        members: Members,
    },
    /// Fails the script ([`Failure::Taken`]) if `key` holds a value:
    /// answers 0 otherwise.
    Refuse {
        /// The key.
        key: Vec<u8>,
    },
    /// [`Op::Expire`] on the head of `members`, and on every member with
    /// it: members live as long as their head, so a leader reaps them as
    /// it reaps any key.
    ExpireMembers {
        /// The members.
        members: Members,
        /// When their new lifetime ends.
        ends: Ends,
        /// When it gives it, by the head's lifetime.
        when: Renew,
    },
    /// Acts on the score of a member of a sorted set as `mark` says,
    /// keeping the key that sorts it by its score and the count its head
    /// holds, as [`Op::Member`] does: answers as `mark` does. See
    /// [`Scores`].
    Score {
        /// The member.
        scored: Scored,
        /// What it does to its score.
        mark: Mark,
    },
    /// Removes `count` members of `members`, or every one if there are
    /// fewer, chosen as `seed` draws them, keeping the count their head
    /// holds as [`Op::Member`] does: answers their names
    /// ([`Answer::Values`]), in key order. Every replica draws the same
    /// members from the same seed: whoever sends the script picks it.
    Pick {
        /// The members.
        members: Members,
        /// What the draw starts from.
        seed: u64,
        /// How many to take.
        count: u64,
    },
    /// Pushes each of `values` in turn at `side` of the list `members`
    /// holds, when its head is there as `when` asks, keeping the count the
    /// head holds as [`Op::Member`] does: answers how many members it
    /// holds after, or 0 when it pushed nothing. A list's members are
    /// named by their places, so their keys keep them in order.
    Push {
        /// The list.
        members: Members,
        /// The end it pushes at.
        side: Side,
        /// The values, pushed first to last.
        values: Vec<Vec<u8>>,
        /// When it pushes, by whether the head is there.
        when: When,
    },
    /// Takes `count` members from `side` of the list `members` holds, or
    /// every one if there are fewer: answers their values, in the order
    /// it took them ([`Answer::Values`]).
    Pop {
        /// The list.
        members: Members,
        /// The end it takes from.
        side: Side,
        /// How many to take.
        count: u64,
    },
}

impl Op {
    /// The key it acts on.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        match self {
            Self::Get { key }
            | Self::Put { key, .. }
            | Self::Take { key }
            | Self::Add { key, .. }
            | Self::Append { key, .. }
            | Self::Expire { key, .. }
            | Self::Lifetime { key }
            | Self::Reap { key }
            | Self::Refuse { key } => key,
            Self::Member { member, .. } => member.key(),
            Self::Score { scored, .. } => scored.key(),
            Self::Clear { members }
            | Self::ExpireMembers { members, .. }
            | Self::Pick { members, .. }
            | Self::Push { members, .. }
            | Self::Pop { members, .. } => members.head(),
        }
    }

    /// The keys it acts on beside [`Op::key`]: the head of a member's
    /// members, and where the members begin.
    fn others(&self) -> impl Iterator<Item = &[u8]> {
        let members = match self {
            Self::Member { member, .. } => Some(member.members()),
            Self::Score { scored, .. } => Some(scored.members()),
            Self::Clear { members }
            | Self::ExpireMembers { members, .. }
            | Self::Pick { members, .. }
            | Self::Push { members, .. }
            | Self::Pop { members, .. } => Some(members),
            Self::Get { .. }
            | Self::Put { .. }
            | Self::Take { .. }
            | Self::Add { .. }
            | Self::Append { .. }
            | Self::Expire { .. }
            | Self::Lifetime { .. }
            | Self::Reap { .. }
            | Self::Refuse { .. } => None,
        };
        members
            .into_iter()
            .flat_map(|members| [members.head(), members.prefix()])
    }

    /// The members whose keys it may remove all of.
    const fn clears(&self) -> Option<&Members> {
        match self {
            Self::Member { member, .. } => Some(member.members()),
            Self::Score { scored, .. } => Some(scored.members()),
            Self::Clear { members }
            | Self::ExpireMembers { members, .. }
            | Self::Pick { members, .. }
            | Self::Push { members, .. }
            | Self::Pop { members, .. } => Some(members),
            Self::Get { .. }
            | Self::Put { .. }
            | Self::Take { .. }
            | Self::Add { .. }
            | Self::Append { .. }
            | Self::Expire { .. }
            | Self::Lifetime { .. }
            | Self::Reap { .. }
            | Self::Refuse { .. } => None,
        }
    }
}

/// Operations on one shard's keys, run in order as the shard applies the
/// command: see the module docs.
///
/// ```
/// use oleaph_storage::{Script, When};
///
/// let script = Script::new().add("hits", 1).put("seen", "yes", When::Absent);
/// assert_eq!(script.ops().len(), 2);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Script {
    ops: Vec<Op>,
    watch: Option<Watch>,
}

/// Keys a [`Script`] watched, and the version a read of them saw: the
/// script runs only if none was written after it and none of their values
/// expired since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    at: Version,
    keys: BTreeSet<Vec<u8>>,
}

impl Watch {
    /// `keys`, as read at version `at`.
    #[must_use]
    pub fn new(at: Version, keys: impl IntoIterator<Item = Vec<u8>>) -> Self {
        Self {
            at,
            keys: keys.into_iter().collect(),
        }
    }

    /// The version the keys were read at.
    #[must_use]
    pub const fn at(&self) -> Version {
        self.at
    }

    /// The keys.
    #[must_use]
    pub const fn keys(&self) -> &BTreeSet<Vec<u8>> {
        &self.keys
    }

    /// The keys, as a transaction that read them would hold them.
    pub(crate) fn reads(&self) -> ReadSet {
        ReadSet::new(self.keys.clone(), Vec::new())
    }
}

impl Script {
    /// A script that does nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ops: Vec::new(),
            watch: None,
        }
    }

    /// Runs only if a read of `watch`'s keys at its version still stands,
    /// in place of any keys it watched before.
    #[must_use]
    pub fn watching(mut self, watch: Watch) -> Self {
        self.watch = Some(watch);
        self
    }

    /// The keys it watches, if it watches any.
    #[must_use]
    pub const fn watch(&self) -> Option<&Watch> {
        self.watch.as_ref()
    }

    /// Every key it acts on or watches, in no particular order and maybe
    /// more than once: the shard that runs it holds them all. Of members
    /// it may clear, the head and where they begin.
    pub fn keys(&self) -> impl Iterator<Item = &[u8]> {
        let watched = self.watch.iter().flat_map(|watch| watch.keys.iter());
        self.ops
            .iter()
            .flat_map(|op| std::iter::once(op.key()).chain(op.others()))
            .chain(watched.map(Vec::as_slice))
    }

    /// Adds `op`.
    #[must_use]
    pub fn then(mut self, op: Op) -> Self {
        self.ops.push(op);
        self
    }

    /// Adds a read of `key`.
    #[must_use]
    pub fn get(self, key: impl Into<Vec<u8>>) -> Self {
        self.then(Op::Get { key: key.into() })
    }

    /// Adds a write of `value` to `key`, lasting, when it holds what
    /// `when` asks.
    #[must_use]
    pub fn put(self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>, when: When) -> Self {
        self.then(Op::Put {
            key: key.into(),
            value: value.into(),
            when,
            lives: Lives::Ending(Ends::Never),
        })
    }

    /// Adds a removal of `key`.
    #[must_use]
    pub fn take(self, key: impl Into<Vec<u8>>) -> Self {
        self.then(Op::Take { key: key.into() })
    }

    /// Adds `by` to the integer at `key`.
    #[must_use]
    pub fn add(self, key: impl Into<Vec<u8>>, by: i64) -> Self {
        self.add_within(key, by, Bounds::ANY)
    }

    /// Adds `by` to the integer at `key`, if the sum stays `within`.
    #[must_use]
    pub fn add_within(self, key: impl Into<Vec<u8>>, by: i64, within: Bounds) -> Self {
        self.then(Op::Add {
            key: key.into(),
            by,
            within,
        })
    }

    /// Appends `value` to `key`.
    #[must_use]
    pub fn append(self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Self {
        self.then(Op::Append {
            key: key.into(),
            value: value.into(),
        })
    }

    /// Its operations, in order.
    #[must_use]
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// Whether it does nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Whether every key it acts on or watches is in `span`, and every
    /// member of members it may clear.
    #[must_use]
    pub fn fits(&self, span: &Span) -> bool {
        self.keys().all(|key| span.contains(key))
            && self.ops.iter().filter_map(Op::clears).all(|members| {
                let range = members.range();
                span.holds(range.start(), range.end())
            })
    }

    /// Every key it acts on or watches, as read, and every member of
    /// members it may clear: a prepared transaction that writes one, or
    /// reads one the script writes, holds it back.
    pub(crate) fn reads(&self) -> ReadSet {
        let mut reads = ReadSet::default();
        for key in self.keys() {
            reads.add_key(key);
        }
        for members in self.ops.iter().filter_map(Op::clears) {
            reads.add_range(members.range());
        }
        reads
    }

    /// Runs the operations at `now` on the keys `holding` holds, as of
    /// the version before the script, with their lifetimes, whether or
    /// not they are still there at `now`: the writes they make and each
    /// operation's answer, or why they cannot run. A shard runs it so as
    /// it applies the script; anything else that holds keys may too.
    ///
    /// # Errors
    ///
    /// When `holding` fails.
    pub fn run<H: Holding>(&self, now: Deadline, holding: &mut H) -> Result<Ran, H::Error> {
        let mut keys = Overlay::new(holding);
        let mut answers = Vec::with_capacity(self.ops.len());
        for op in &self.ops {
            match ran(op, &mut keys, now)? {
                Ok(answer) => answers.push(answer),
                Err(failure) => return Ok(Err(failure)),
            }
        }
        Ok(Ok((keys.into_batch(), answers)))
    }

    /// Appends `count u32 | (op u8 | key | rest)*`: get 1; put 2 with
    /// `when u8 | lives | value` (when: always 1, absent 2, present 3;
    /// lives: as before 0, or 1 and an end); take 3; add 4 with
    /// `by i64`; append 5 with `value`; expire 6 with `renew u8 | end`
    /// (always 1, lasting 2, expiring 3, later 4, sooner 5, expiring and
    /// sooner 6); lifetime 7;
    /// reap 8; member 9 with `head | prefix | name | act u8 | rest`
    /// (get 1, put 2 with `when u8 | value`, take 3, add 4 as add's
    /// rest), keyed by the member's key; clear 10 with `head | prefix`,
    /// keyed by the head; refuse 11; expire members 12; score 13; pick 14
    /// with `seed u64 | count u64`, keyed by the head; push 15 with
    /// `side u8 | when u8 | count u32 | value*` and pop 16 with
    /// `side u8 | count u64`, keyed by the head (side: front 1, back 2). Keys and values are length
    /// prefixed, and an end is `0` for
    /// never, `1 | deadline u64`, or `2 | millis u64` after the moment.
    /// Then the watch: `0` for none, or `1 | at u64 | count u32 | key*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.ops.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for op in &self.ops {
            match op {
                Op::Get { key } => put_key(out, OP_GET, key)?,
                Op::Put {
                    key,
                    value,
                    when,
                    lives,
                } => {
                    put_key(out, OP_PUT, key)?;
                    out.push(when_tag(*when));
                    lives.encode(out);
                    put_bytes(out, value).map_err(Error::too_large)?;
                }
                Op::Take { key } => put_key(out, OP_TAKE, key)?,
                Op::Add { key, by, within } => {
                    put_key(out, OP_ADD, key)?;
                    put_add(out, *by, *within);
                }
                Op::Append { key, value } => {
                    put_key(out, OP_APPEND, key)?;
                    put_bytes(out, value).map_err(Error::too_large)?;
                }
                Op::Expire { key, ends, when } => {
                    put_key(out, OP_EXPIRE, key)?;
                    out.push(renew_tag(*when));
                    ends.encode(out);
                }
                Op::Lifetime { key } => put_key(out, OP_LIFETIME, key)?,
                Op::Reap { key } => put_key(out, OP_REAP, key)?,
                Op::Member { member, act } => {
                    put_key(out, OP_MEMBER, member.key())?;
                    member.encode(out)?;
                    act.encode(out)?;
                }
                Op::Clear { members } => {
                    put_key(out, OP_CLEAR, members.head())?;
                    members.encode(out)?;
                }
                Op::Refuse { key } => put_key(out, OP_REFUSE, key)?,
                Op::Score { scored, mark } => {
                    put_key(out, OP_SCORE, scored.key())?;
                    scored.encode(out)?;
                    mark.encode(out)?;
                }
                Op::ExpireMembers {
                    members,
                    ends,
                    when,
                } => {
                    put_key(out, OP_EXPIRE_MEMBERS, members.head())?;
                    out.push(renew_tag(*when));
                    ends.encode(out);
                }
                Op::Pick {
                    members,
                    seed,
                    count: take,
                } => {
                    put_key(out, OP_PICK, members.head())?;
                    out.extend_from_slice(&seed.to_le_bytes());
                    out.extend_from_slice(&take.to_le_bytes());
                }
                Op::Push {
                    members,
                    side,
                    values,
                    when,
                } => {
                    put_key(out, OP_PUSH, members.head())?;
                    out.push(side.tag());
                    out.push(when_tag(*when));
                    put_values(out, values)?;
                }
                Op::Pop {
                    members,
                    side,
                    count: take,
                } => {
                    put_key(out, OP_POP, members.head())?;
                    out.push(side.tag());
                    out.extend_from_slice(&take.to_le_bytes());
                }
            }
        }
        match &self.watch {
            None => out.push(WATCH_NONE),
            Some(watch) => {
                out.push(WATCH_SOME);
                out.extend_from_slice(&watch.at.get().to_le_bytes());
                let watched = u32::try_from(watch.keys.len()).map_err(|_| Error::BatchTooLarge)?;
                out.extend_from_slice(&watched.to_le_bytes());
                for key in &watch.keys {
                    put_bytes(out, key).map_err(Error::too_large)?;
                }
            }
        }
        Ok(())
    }

    /// Reads a script written by [`Script::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut ops = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let tag = reader.read::<u8>()?;
            let key = reader.bytes()?.to_vec();
            ops.push(match tag {
                OP_GET => Op::Get { key },
                OP_PUT => {
                    let when = read_when(reader)?;
                    let lives = Lives::decode(reader)?;
                    Op::Put {
                        key,
                        value: reader.bytes()?.to_vec(),
                        when,
                        lives,
                    }
                }
                OP_TAKE => Op::Take { key },
                OP_ADD => {
                    let (by, within) = read_add(reader)?;
                    Op::Add { key, by, within }
                }
                OP_APPEND => Op::Append {
                    key,
                    value: reader.bytes()?.to_vec(),
                },
                OP_EXPIRE => {
                    let when = read_renew(reader)?;
                    Op::Expire {
                        key,
                        ends: Ends::decode(reader)?,
                        when,
                    }
                }
                OP_EXPIRE_MEMBERS => {
                    let when = read_renew(reader)?;
                    Op::ExpireMembers {
                        members: Members::new(key),
                        ends: Ends::decode(reader)?,
                        when,
                    }
                }
                OP_LIFETIME => Op::Lifetime { key },
                OP_REAP => Op::Reap { key },
                OP_MEMBER => Op::Member {
                    member: Member::decode(reader, &key)?,
                    act: Act::decode(reader)?,
                },
                OP_CLEAR => Op::Clear {
                    members: Members::decode_headed(reader, &key)?,
                },
                OP_REFUSE => Op::Refuse { key },
                OP_SCORE => Op::Score {
                    scored: Scored::decode(reader, &key)?,
                    mark: Mark::decode(reader)?,
                },
                OP_PICK => Op::Pick {
                    members: Members::new(key),
                    seed: reader.read()?,
                    count: reader.read()?,
                },
                OP_PUSH => {
                    let side = read_side(reader)?;
                    let when = read_when(reader)?;
                    Op::Push {
                        members: Members::new(key),
                        side,
                        values: read_values(reader)?,
                        when,
                    }
                }
                OP_POP => Op::Pop {
                    members: Members::new(key),
                    side: read_side(reader)?,
                    count: reader.read()?,
                },
                other => return Err(DecodeError::Tag(other)),
            });
        }
        let watch = match reader.read::<u8>()? {
            WATCH_NONE => None,
            WATCH_SOME => {
                let at = Version::new(reader.read()?);
                let mut keys = BTreeSet::new();
                for _ in 0..reader.read::<u32>()? {
                    let _new: bool = keys.insert(reader.bytes()?.to_vec());
                }
                Some(Watch { at, keys })
            }
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { ops, watch })
    }
}

/// What a script came to: the writes it makes and each operation's
/// answer, or why it cannot run.
pub type Ran = Result<(WriteBatch, Vec<Answer>), Failure>;

/// What an [`Op`] leaves its key holding.
enum Left {
    /// What it held.
    Untouched,
    /// This value, living for this long; or nothing, when its deadline
    /// passed.
    Set(Vec<u8>, Lifetime),
    /// Nothing.
    Removed,
}

impl Left {
    /// `value` living for `lifetime` at `now`: nothing if it is gone.
    fn set(value: Vec<u8>, lifetime: Lifetime, now: Deadline) -> Self {
        if lifetime.lives_at(now) {
            Self::Set(value, lifetime)
        } else {
            Self::Removed
        }
    }
}

/// An operation on one key, as [`step`] runs it.
#[derive(Clone, Copy)]
enum Plain<'op> {
    Get,
    Put {
        value: &'op [u8],
        when: When,
        lives: Lives,
    },
    Take,
    Add {
        by: i64,
        within: Bounds,
    },
    Append {
        value: &'op [u8],
    },
    Expire {
        ends: Ends,
        when: Renew,
    },
    Lifetime,
    Reap,
}

impl<'op> Plain<'op> {
    /// What `act` does to a member's key.
    const fn of_act(act: &'op Act) -> Self {
        match act {
            Act::Get => Self::Get,
            Act::Put { value, when } => Self::Put {
                value: value.as_slice(),
                when: *when,
                lives: Lives::Ending(Ends::Never),
            },
            Act::Take => Self::Take,
            Act::Add { by, within } => Self::Add {
                by: *by,
                within: *within,
            },
        }
    }
}

/// Runs `op` on `key` at `now` on `held`, the value the key holds and its
/// lifetime: its answer, and what it leaves the key holding.
fn step(
    op: Plain<'_>,
    key: &[u8],
    held: Option<&Held>,
    now: Deadline,
) -> Result<(Answer, Left), Failure> {
    let alive = held.filter(|(_, lifetime)| lifetime.lives_at(now));
    let old = alive.map(|(value, _)| value);
    // What a new value lives for when it replaces the old one's.
    let before = alive.map_or(Lifetime::Lasting, |&(_, lifetime)| lifetime);
    Ok(match op {
        Plain::Get => (Answer::Value(old.cloned()), Left::Untouched),
        Plain::Put { value, when, lives } => {
            let new = if when.admits(old.map(Vec::as_slice)) {
                let lifetime = match lives {
                    Lives::AsBefore => before,
                    Lives::Ending(ends) => ends.from(now),
                };
                Left::set(value.to_vec(), lifetime, now)
            } else {
                Left::Untouched
            };
            (Answer::Value(old.cloned()), new)
        }
        Plain::Take => {
            let new = old.map_or(Left::Untouched, |_| Left::Removed);
            (Answer::Value(old.cloned()), new)
        }
        Plain::Add { by, within } => {
            let was = match old {
                Some(bytes) => integer(bytes).ok_or_else(|| Failure::NotInteger(key.to_vec()))?,
                None => 0,
            };
            let sum = was
                .checked_add(by)
                .ok_or_else(|| Failure::Overflow(key.to_vec()))?;
            if !within.admits(sum) {
                return Err(Failure::OutOfBounds(key.to_vec()));
            }
            (
                Answer::Integer(sum),
                Left::Set(sum.to_string().into_bytes(), before),
            )
        }
        Plain::Append { value } => {
            let joined = [old.map_or(&[][..], Vec::as_slice), value].concat();
            let length =
                i64::try_from(joined.len()).map_err(|_| Failure::Overflow(key.to_vec()))?;
            (Answer::Integer(length), Left::Set(joined, before))
        }
        Plain::Expire { ends, when } => {
            let lifetime = ends.from(now);
            match alive {
                Some((value, had)) if when.admits(*had, lifetime) => {
                    (Answer::Integer(1), Left::set(value.clone(), lifetime, now))
                }
                Some(_) | None => (Answer::Integer(0), Left::Untouched),
            }
        }
        Plain::Lifetime => (
            Answer::Lifetime {
                lifetime: alive.map(|&(_, lifetime)| lifetime),
                now,
            },
            Left::Untouched,
        ),
        Plain::Reap => match (held, alive) {
            (Some(_), None) => (Answer::Integer(1), Left::Removed),
            (Some(_) | None, _) => (Answer::Integer(0), Left::Untouched),
        },
    })
}

/// The integer `bytes` spell in decimal, written as [`Op::Add`] writes
/// one: an optional `-`, then digits without a leading zero, `0` alone
/// for zero.
#[must_use]
pub fn integer(bytes: &[u8]) -> Option<i64> {
    let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
    let canonical = match digits {
        [b'0'] => digits.len() == bytes.len(),
        [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    };
    if !canonical || bytes.len() > MOST_DIGITS {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

/// Runs `op` at `now` on `keys`, leaving what it writes there: its
/// answer, or why it cannot run.
fn ran<H: Holding>(
    op: &Op,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let answer = match op {
        Op::Member { member, act } => return member_ran(member, act, keys, now),
        Op::Score { scored, mark } => return scores::ran(scored, *mark, keys, now),
        Op::Pick {
            members,
            seed,
            count,
        } => return pick::ran(members, Draw::new(*seed), *count, keys, now),
        Op::Push {
            members,
            side,
            values,
            when,
        } => {
            let pushing = list::Pushing::new(*side, values, *when);
            return list::push(members, pushing, keys, now);
        }
        Op::Pop {
            members,
            side,
            count,
        } => return list::pop(members, *side, *count, keys, now),
        Op::Clear { members } => {
            let head = keys.held(members.head())?;
            let alive = head.is_some_and(|(_, lifetime)| lifetime.lives_at(now));
            keys.clear(&members.range())?;
            keys.leave(members.head(), Left::Removed);
            Answer::Integer(i64::from(alive))
        }
        Op::ExpireMembers {
            members,
            ends,
            when,
        } => return expire_members(members, *ends, *when, keys, now),
        Op::Refuse { key } => {
            let held = keys.held(key)?;
            if held.is_some_and(|(_, lifetime)| lifetime.lives_at(now)) {
                return Ok(Err(Failure::Taken(key.clone())));
            }
            Answer::Integer(0)
        }
        Op::Get { .. } => return stepped(Plain::Get, op.key(), keys, now),
        Op::Put {
            key,
            value,
            when,
            lives,
        } => {
            let (when, lives) = (*when, *lives);
            return stepped(Plain::Put { value, when, lives }, key, keys, now);
        }
        Op::Take { key } => return stepped(Plain::Take, key, keys, now),
        Op::Add { key, by, within } => {
            let (by, within) = (*by, *within);
            return stepped(Plain::Add { by, within }, key, keys, now);
        }
        Op::Append { key, value } => return stepped(Plain::Append { value }, key, keys, now),
        Op::Expire { key, ends, when } => {
            let (ends, when) = (*ends, *when);
            return stepped(Plain::Expire { ends, when }, key, keys, now);
        }
        Op::Lifetime { key } => return stepped(Plain::Lifetime, key, keys, now),
        Op::Reap { key } => return stepped(Plain::Reap, key, keys, now),
    };
    Ok(Ok(answer))
}

/// Runs `op` on `key` at `now`, leaving what it writes in `keys`.
fn stepped<H: Holding>(
    op: Plain<'_>,
    key: &[u8],
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let old = keys.held(key)?;
    Ok(step(op, key, old.as_ref(), now).map(|(answer, left)| {
        keys.leave(key, left);
        answer
    }))
}

/// Runs `act` on `member` at `now`, as [`Op::Member`] does.
fn member_ran<H: Holding>(
    member: &Member,
    act: &Act,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let members = member.members();
    let head = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
        Ok(head) => head,
        Err(failure) => return Ok(Err(failure)),
    };
    let old = match head {
        Head::Alive(..) => keys.held(member.key())?,
        Head::Gone => None,
    };
    let (answer, left) = match step(Plain::of_act(act), member.key(), old.as_ref(), now) {
        // A member lives as long as its head.
        Ok((answer, Left::Set(value, _))) => (answer, Left::Set(value, head.lifetime())),
        Ok(stepped) => stepped,
        Err(failure) => return Ok(Err(failure)),
    };
    let was = if old.is_some() {
        Presence::Here
    } else {
        Presence::Missing
    };
    let after = match head.after(was, &left, members.head()) {
        Ok(after) => after,
        Err(failure) => return Ok(Err(failure)),
    };
    if let Some(after) = after {
        if head == Head::Gone {
            // What members of a head that is not there left behind.
            keys.clear(&members.range())?;
        }
        keys.leave(member.key(), left);
        keys.leave(members.head(), after);
    }
    Ok(Ok(answer))
}

/// The tag of `when`.
const fn renew_tag(when: Renew) -> u8 {
    match when {
        Renew::Always => RENEW_ALWAYS,
        Renew::Lasting => RENEW_LASTING,
        Renew::Expiring => RENEW_EXPIRING,
        Renew::Later => RENEW_LATER,
        Renew::Sooner => RENEW_SOONER,
        Renew::ExpiringSooner => RENEW_EXPIRING_SOONER,
    }
}

/// Appends `count u32 | value*`, each value length prefixed.
fn put_values(out: &mut Vec<u8>, values: &[Vec<u8>]) -> Result<()> {
    let count = u32::try_from(values.len()).map_err(|_| Error::BatchTooLarge)?;
    out.extend_from_slice(&count.to_le_bytes());
    for value in values {
        put_bytes(out, value).map_err(Error::too_large)?;
    }
    Ok(())
}

/// Reads what [`put_values`] wrote.
fn read_values(reader: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, DecodeError> {
    let mut values = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        values.push(reader.bytes()?.to_vec());
    }
    Ok(values)
}

/// Reads a tag [`Side::tag`] wrote.
fn read_side(reader: &mut Reader<'_>) -> Result<Side, DecodeError> {
    let tag = reader.read::<u8>()?;
    Side::of(tag).ok_or(DecodeError::Tag(tag))
}

/// Reads a tag [`renew_tag`] wrote.
fn read_renew(reader: &mut Reader<'_>) -> Result<Renew, DecodeError> {
    match reader.read::<u8>()? {
        RENEW_ALWAYS => Ok(Renew::Always),
        RENEW_LASTING => Ok(Renew::Lasting),
        RENEW_EXPIRING => Ok(Renew::Expiring),
        RENEW_LATER => Ok(Renew::Later),
        RENEW_SOONER => Ok(Renew::Sooner),
        RENEW_EXPIRING_SOONER => Ok(Renew::ExpiringSooner),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Runs [`Op::ExpireMembers`] at `now`.
fn expire_members<H: Holding>(
    members: &Members,
    ends: Ends,
    when: Renew,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let head = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
        Ok(head) => head,
        Err(failure) => return Ok(Err(failure)),
    };
    let lifetime = ends.from(now);
    let Head::Alive(count, before) = head else {
        return Ok(Ok(Answer::Integer(0)));
    };
    if !when.admits(before, lifetime) {
        return Ok(Ok(Answer::Integer(0)));
    }
    if !lifetime.lives_at(now) {
        keys.clear(&members.range())?;
        keys.leave(members.head(), Left::Removed);
        return Ok(Ok(Answer::Integer(1)));
    }
    let range = members.range();
    for key in keys.keys_between(&range)? {
        if let Some((value, _)) = keys.held(&key)? {
            keys.leave(&key, Left::Set(value, lifetime));
        }
    }
    keys.leave(
        members.head(),
        Left::Set(count.to_string().into_bytes(), lifetime),
    );
    Ok(Ok(Answer::Integer(1)))
}

/// The tag of `when`.
const fn when_tag(when: When) -> u8 {
    match when {
        When::Always => WHEN_ALWAYS,
        When::Absent => WHEN_ABSENT,
        When::Present => WHEN_PRESENT,
    }
}

/// Reads a tag [`when_tag`] wrote.
fn read_when(reader: &mut Reader<'_>) -> Result<When, DecodeError> {
    match reader.read::<u8>()? {
        WHEN_ALWAYS => Ok(When::Always),
        WHEN_ABSENT => Ok(When::Absent),
        WHEN_PRESENT => Ok(When::Present),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Appends `by i64 | least i64 | most i64`.
fn put_add(out: &mut Vec<u8>, by: i64, within: Bounds) {
    out.extend_from_slice(&by.to_le_bytes());
    out.extend_from_slice(&within.least.to_le_bytes());
    out.extend_from_slice(&within.most.to_le_bytes());
}

/// Reads what [`put_add`] wrote.
fn read_add(reader: &mut Reader<'_>) -> Result<(i64, Bounds), DecodeError> {
    let by = reader.read::<u64>()?.cast_signed();
    let least = reader.read::<u64>()?.cast_signed();
    let most = reader.read::<u64>()?.cast_signed();
    Ok((by, Bounds::new(least, most).ok_or(DecodeError::Invalid)?))
}

/// Appends `tag` and `key`, length prefixed.
fn put_key(out: &mut Vec<u8>, tag: u8, key: &[u8]) -> Result<()> {
    out.push(tag);
    put_bytes(out, key).map_err(Error::too_large)
}

#[cfg(test)]
mod tests;
