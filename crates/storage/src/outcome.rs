//! What applying a command did.
//!
//! An outcome travels to clients, so it has an encoding:
//!
//! ```text
//! outcome = 1 committed version | 2 prepared version moments | 3 aborted abort
//!         | 4 ran version u32(count) answer*
//!         | 5 called stamp (1 bytes(reply) | 2 bytes(failure)) burned
//!         | 6 graphed version graph-answer | 7 decided stamp
//!         | 8 pledged version value [u8; 32] (0 | 1 deadline)
//! answer  = 1 value (0 | 1 bytes) | 2 integer i64 | 3 lifetime lifetime u64(now)
//! abort   = 1 conflict bytes(key) version
//!         | 2 locked bytes(key) txn primary deadline
//!         | 3 rolled-back txn | 4 fenced txn
//!         | 5 held txn primary deadline
//!         | 6 unreadable unreadable | 7 unlisted txn | 8 failed failure
//!         | 10 withheld | 11 watched stale | 12 unscripted
//!         | 13 undeclared bytes(key) | 14 uninterpreted | 27 skewed txn
//!         | 28 graph graph-refusal
//!         | 29 unhanded unhanded | 30 crowded | 32 ungraphed
//!         | 35 barred barred | 37 starting | 38 unstarted bytes(reason)
//!         | 43 paused deadline
//! stale   = 1 written bytes(key) version | 2 unreadable unreadable
//! failure = 1 not-integer bytes(key) | 2 overflow bytes(key)
//!         | 6 too-much u64
//! unreadable = 1 forgotten version version | 2 ahead version version
//! lifetime = 0 | 1 u64(deadline)
//! version = u64, txn = u128, deadline = u64, stamp = version deadline,
//! moments = deadline(first) deadline(end), burned = u64
//! ```
//!
//! `graph-answer` is as [`oleaph_graph::Answer::encode`] writes it,
//! `graph-refusal` as [`oleaph_graph::Refusal::encode`] does, and
//! `unhanded` and `barred` are a byte each, as [`Unhanded`] and
//! [`Barred`] count from 1.

use std::fmt;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::Format;
use oleaph_graph::{Answer as GraphAnswer, Refusal as GraphRefusal};

use crate::across::{Deadline, Moments, Primary, Stamp, TxnId};
use crate::lifetime::Lifetime;
use crate::span::{Prefix, SpaceId};
use crate::version::{Unreadable, Version};

const COMMITTED: u8 = 1;
const PREPARED: u8 = 2;
const ABORTED: u8 = 3;
const RAN: u8 = 4;
const CALLED: u8 = 5;
const GRAPHED: u8 = 6;
const DECIDED: u8 = 7;
const PLEDGED: u8 = 8;

const VALUE: u8 = 1;
const INTEGER: u8 = 2;
const LIFETIME: u8 = 3;
const VALUES: u8 = 4;
const NONE: u8 = 0;
const UNTIL: u8 = 1;
const SOME: u8 = 1;

const CONFLICT: u8 = 1;
const LOCKED: u8 = 2;
const ROLLED_BACK: u8 = 3;
const FENCED: u8 = 4;
const HELD: u8 = 5;
const UNREADABLE: u8 = 6;
const UNLISTED: u8 = 7;
const FAILED: u8 = 8;
const WITHHELD: u8 = 10;
const WATCHED: u8 = 11;
const UNSCRIPTED: u8 = 12;
const UNDECLARED: u8 = 13;
const UNINTERPRETED: u8 = 14;
const MISDIGESTED: u8 = 15;
const UNINSTALLED: u8 = 16;
const GUARDED: u8 = 17;
const UNANSWERABLE: u8 = 18;
const UNAWAITED: u8 = 19;
const UNGRANTED: u8 = 20;
const REINSTALLED: u8 = 21;
const EXPIRED: u8 = 22;
const EARLY: u8 = 23;
/// The tag of [`Abort::Full`].
const FULL: u8 = 24;
/// The tag of [`Abort::Exhausted`].
const EXHAUSTED: u8 = 25;
/// The tag of [`Abort::Unrecalled`].
const UNRECALLED: u8 = 26;
/// The tag of [`Abort::Skewed`].
const SKEWED: u8 = 27;
/// The tag of [`Abort::Graph`].
const GRAPH: u8 = 28;
/// The tag of [`Abort::Unhanded`].
const UNHANDED: u8 = 29;
/// The tag of [`Abort::Crowded`].
const CROWDED: u8 = 30;
/// The tag of [`Abort::Unfounded`].
const UNFOUNDED: u8 = 31;
/// The tag of [`Abort::Ungraphed`].
const UNGRAPHED: u8 = 32;
/// The tag of [`Abort::Redrawn`].
const REDRAWN: u8 = 33;
/// The tag of [`Abort::Delivered`].
const DELIVERED: u8 = 34;
/// The tag of [`Abort::Barred`].
const BARRED: u8 = 35;
/// The tag of [`Abort::Wanting`].
const WANTING: u8 = 44;
/// The tag of [`Abort::Unheard`].
const UNHEARD: u8 = 36;
/// The tag of [`Abort::Overcalled`].
const OVERCALLED: u8 = 37;
/// The tag of [`Abort::Starting`].
const STARTING: u8 = 38;
/// The tag of [`Abort::Unstarted`].
const UNSTARTED: u8 = 39;
/// The tag of [`Abort::Outdated`].
const OUTDATED: u8 = 40;
/// The tag of [`Abort::Parting`].
const PARTING: u8 = 42;
/// The tag of [`Abort::Overposted`].
const OVERPOSTED: u8 = 41;
/// The tag of [`Abort::Paused`].
const PAUSED: u8 = 43;
/// The tag of [`Abort::Undrawn`].
const UNDRAWN: u8 = 45;
/// The tag of [`Abort::Answered`].
const ANSWERED: u8 = 46;

const WRITTEN: u8 = 1;
const STALE_UNREADABLE: u8 = 2;

const NOT_INTEGER: u8 = 1;
const OVERFLOW: u8 = 2;
const OUT_OF_BOUNDS: u8 = 3;
const TAKEN: u8 = 4;
const NOT_A_NUMBER: u8 = 5;
const TOO_MUCH: u8 = 6;

const FORGOTTEN: u8 = 1;
const AHEAD: u8 = 2;

/// What applying a command did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// Its writes applied at this version.
    Committed(Version),
    /// The shard prepared its part of a transaction across shards, and
    /// holds its writes back until it is decided.
    Prepared {
        /// The newest version the shard then had.
        version: Version,
        /// The moments the transaction may commit at, for this part.
        moments: Moments,
    },
    /// A transaction across shards committed here: the version its writes
    /// applied at, and the moment it committed at, the same on every
    /// shard.
    Decided(Stamp),
    /// It wrote nothing.
    Aborted(Abort),
    /// A [`Script`](crate::Script) ran: its writes applied at `at`, and
    /// its operations answered `answers`, in order.
    Ran {
        /// The version its writes applied at.
        at: Version,
        /// What each operation answered.
        answers: Vec<Answer>,
    },
    /// A script of another language ran ([`Command::Call`]): its writes,
    /// if it ended well, applied at `at`, and it replied `reply`, or
    /// failed and wrote nothing.
    ///
    /// [`Command::Call`]: crate::Command::Call
    Called {
        /// The version its writes applied at, or the newest the shard had
        /// when it wrote none, and what the shard's clock showed as it
        /// answered.
        at: Stamp,
        /// Whether it ended well, and what it replied, in the form its
        /// interpreter writes.
        reply: Interpreted,
        /// The fuel that running it burned: none when it came to this before,
        /// and did not run again.
        burned: u64,
    },
    /// A change to the shard's graph ([`Command::Graph`]) applied at `at`,
    /// or was refused there and changed nothing.
    ///
    /// [`Command::Graph`]: crate::Command::Graph
    Graphed {
        /// The version it applied at.
        at: Version,
        /// What the graph answered.
        answer: GraphAnswer,
    },
    /// The shard gave a call across shards a random value to draw of, and has
    /// it run with that ([`Random::Wanted`](crate::Random::Wanted)).
    Pledged {
        /// The newest version the shard then had.
        at: Version,
        /// The value, and until when the call runs.
        pledge: Pledge,
    },
}

impl Outcome {
    /// The same, naming the keys of `area` as the area does; `None` when it
    /// names a key of another.
    #[must_use]
    pub fn known_in(self, area: &Prefix) -> Option<Self> {
        match self {
            Self::Aborted(abort) => abort.known_in(area).map(Self::Aborted),
            Self::Committed(_)
            | Self::Prepared { .. }
            | Self::Decided(_)
            | Self::Ran { .. }
            | Self::Called { .. }
            | Self::Graphed { .. }
            | Self::Pledged { .. } => Some(self),
        }
    }

    /// The same outcome, of a command that left the shard at `newest`. One
    /// that wrote nothing made no version, so it names the newest there is
    /// instead of its own: a client that reads no older a state than it was
    /// told of would else wait for one that may never come.
    pub(crate) fn within(mut self, newest: Version) -> Self {
        match &mut self {
            Self::Committed(at)
            | Self::Prepared { version: at, .. }
            | Self::Ran { at, .. }
            | Self::Graphed { at, .. }
            | Self::Pledged { at, .. } => {
                *at = newest.min(*at);
            }
            Self::Decided(at) | Self::Called { at, .. } => {
                *at = Stamp::new(newest.min(at.version()), at.moment());
            }
            Self::Aborted(_) => {}
        }
        self
    }

    /// Appends the encoding in the module docs.
    ///
    /// # Errors
    ///
    /// When a key is too long to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Committed(version) => put_version(out, COMMITTED, *version),
            Self::Prepared { version, moments } => {
                put_version(out, PREPARED, *version);
                moments.encode(out);
            }
            Self::Decided(at) => {
                out.push(DECIDED);
                at.encode(out);
            }
            Self::Aborted(abort) => {
                out.push(ABORTED);
                abort.encode(out)?;
            }
            Self::Ran { at, answers } => {
                put_version(out, RAN, *at);
                put_count(out, answers.len())?;
                for answer in answers {
                    put_answer(out, answer)?;
                }
            }
            Self::Called { at, reply, burned } => {
                out.push(CALLED);
                at.encode(out);
                reply.encode(out)?;
                out.extend_from_slice(&burned.to_le_bytes());
            }
            Self::Graphed { at, answer } => {
                put_version(out, GRAPHED, *at);
                answer.encode(out);
            }
            Self::Pledged { at, pledge } => {
                put_version(out, PLEDGED, *at);
                pledge.encode(out);
            }
        }
        Ok(())
    }

    /// Reads an outcome written by [`Outcome::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            COMMITTED => Ok(Self::Committed(read_version(reader)?)),
            PREPARED => Ok(Self::Prepared {
                version: read_version(reader)?,
                moments: Moments::decode(reader)?,
            }),
            DECIDED => Ok(Self::Decided(Stamp::decode(reader)?)),
            ABORTED => Ok(Self::Aborted(Abort::decode(reader)?)),
            RAN => {
                let at = read_version(reader)?;
                let answers = (0..reader.read::<u32>()?)
                    .map(|_| read_answer(reader))
                    .collect::<Result<_, _>>()?;
                Ok(Self::Ran { at, answers })
            }
            CALLED => Ok(Self::Called {
                at: Stamp::decode(reader)?,
                reply: Interpreted::decode(reader)?,
                burned: reader.read()?,
            }),
            GRAPHED => Ok(Self::Graphed {
                at: read_version(reader)?,
                answer: GraphAnswer::decode(reader)?,
            }),
            PLEDGED => Ok(Self::Pledged {
                at: read_version(reader)?,
                pledge: Pledge::decode(reader)?,
            }),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// The version the writes made, or the prepare or a change to the
    /// graph applied at, or why there were none.
    ///
    /// # Errors
    ///
    /// The [`Abort`] when the command aborted.
    pub fn into_result(self) -> Result<Version, Abort> {
        match self {
            Self::Committed(version)
            | Self::Prepared { version, .. }
            | Self::Ran { at: version, .. }
            | Self::Graphed { at: version, .. }
            | Self::Pledged { at: version, .. } => Ok(version),
            Self::Decided(at) | Self::Called { at, .. } => Ok(at.version()),
            Self::Aborted(abort) => Err(abort),
        }
    }
}

/// What an operation of a [`Script`](crate::Script) answered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// A key's value, or that it held none.
    Value(Option<Vec<u8>>),
    /// A number: a sum, a length, or whether it acted, 1 or 0.
    Integer(i64),
    /// How long a key's value lives, `None` when it held none, and the
    /// moment the script ran at: the time it has left is the span between.
    Lifetime {
        /// The value's lifetime.
        lifetime: Option<Lifetime>,
        /// When the script ran.
        now: Deadline,
    },
    /// Names, in key order: the members [`Op::Pick`](crate::Op::Pick)
    /// took.
    Values(Vec<Vec<u8>>),
}

/// Why a [`Script`](crate::Script) wrote nothing: an operation could not
/// run on what its key held. Running the script again fails the same way until the key
/// changes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Failure {
    /// [`Op::Add`](crate::Op::Add) found a value that is not an integer in
    /// decimal.
    #[error("`{}` does not hold an integer", .0.escape_ascii())]
    NotInteger(Vec<u8>),
    /// [`Op::Add`](crate::Op::Add) would pass the bounds of an `i64`, or
    /// [`Op::Append`](crate::Op::Append) those of a length.
    #[error("`{}` would overflow", .0.escape_ascii())]
    Overflow(Vec<u8>),
    /// [`Op::Add`](crate::Op::Add) would leave the sum outside the
    /// [`Bounds`](crate::Bounds) it keeps it in: a balance that is not
    /// enough to spend from.
    #[error("`{}` would leave its bounds", .0.escape_ascii())]
    OutOfBounds(Vec<u8>),
    /// [`Op::Refuse`](crate::Op::Refuse) found the key holding a value:
    /// what the script meant to make is already there as something else,
    /// as a Redis string where a hash was to be.
    #[error("`{}` holds a value already", .0.escape_ascii())]
    Taken(Vec<u8>),
    /// [`Op::Score`](crate::Op::Score) found a member that holds no
    /// score, or would leave one that is not a number: infinities of
    /// opposite signs added.
    #[error("`{}` holds no score, or would hold one that is not a number", .0.escape_ascii())]
    NotANumber(Vec<u8>),
    /// The answers of a script, or what a read found, come to so many bytes,
    /// more than its [`Quota`](crate::Quota).
    #[error("it answers with {0} bytes, more than there is room for")]
    TooMuch(u64),
}

/// Why a transaction aborted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Abort {
    /// A command after the read version wrote a key the transaction read.
    /// Running it again, at a newer version, may succeed.
    #[error("`{}` changed at {version}, after the transaction read it", .key.escape_ascii())]
    Conflict {
        /// The key.
        key: Vec<u8>,
        /// The version that wrote it.
        version: Version,
    },
    /// A transaction across shards that is prepared but not decided yet
    /// holds `key`: it may write it, or it read it. Running again once the
    /// transaction `by` is decided at `primary` may succeed.
    #[error("`{}` is locked by {by}, prepared but not decided yet", .key.escape_ascii())]
    Locked {
        /// The key.
        key: Vec<u8>,
        /// The transaction that holds it.
        by: TxnId,
        /// Where it is decided.
        primary: Primary,
        /// Until when its coordinator may still be at work on it; past
        /// it, the transaction may be resolved at its primary.
        deadline: Deadline,
    },
    /// The transaction across shards was aborted: by its coordinator, or by
    /// whoever found it undecided.
    #[error("{0} was aborted")]
    RolledBack(TxnId),
    /// The transaction's deadline is before the shard's fence, so the
    /// shard prepares no part of it any more; or its decision may have been
    /// forgotten, so the shard does not decide it either.
    #[error("{0} is past the fence")]
    Fenced(TxnId),
    /// The transaction `by`, decided at `primary`, is prepared and not
    /// decided yet: a fence found its deadline before the fence, or a read
    /// as of a moment found it may still commit by then. Trying again once
    /// it is decided may succeed.
    #[error("{by} is prepared and not decided yet")]
    Held {
        /// The transaction.
        by: TxnId,
        /// Where it is decided.
        primary: Primary,
        /// Its deadline.
        deadline: Deadline,
    },
    /// The read version is not readable any more, or not yet.
    #[error(transparent)]
    Unreadable(#[from] Unreadable),
    /// The outline the transaction across shards was prepared with does
    /// not name this shard's part: the part is not in the transaction.
    #[error("{0} does not name this part")]
    Unlisted(TxnId),
    /// What a coordinator says the call of an app read across shards does
    /// not hold together, is not what this shard's keys hold, or was read at
    /// a moment far from the shard's clock: it locked nothing. Running the
    /// call again reads them again.
    #[error("{0} was not made of what the shards hold")]
    Unfounded(TxnId),
    /// An operation of a [`Script`](crate::Script) could not run on what
    /// its key held. Running it again fails the same way until the key
    /// changes.
    #[error(transparent)]
    Failed(#[from] Failure),
    /// A write on the fast path that its gateway gave up on, or that the
    /// shard's leader dropped, having never appended it: the shard never
    /// applies it.
    #[error("the write was given up on or dropped, and never applies")]
    Withheld,
    /// A [`Script`](crate::Script) watched keys at a version, and what a
    /// read of them there saw does not stand any more: it wrote nothing.
    /// Running it again fails the same way; watching the keys again, at
    /// a newer version, may succeed.
    #[error("a watched key does not read as it did: {0}")]
    Watched(Stale),
    /// A [`Command::Call`] named a script whose body its slot does not
    /// hold, and carried none: running it again with the body may
    /// succeed.
    ///
    /// [`Command::Call`]: crate::Command::Call
    #[error("the shard holds no script of that digest")]
    Unscripted,
    /// A [`Command::Call`]'s script touched `key`, of no name it
    /// declares: it wrote nothing. Running it again fails the same way.
    ///
    /// [`Command::Call`]: crate::Command::Call
    #[error("the script touched `{}`, of no name it declares", .0.escape_ascii())]
    Undeclared(Vec<u8>),
    /// The shard's replica runs no scripts of another language: its
    /// process was given no [`Interpret`](crate::Interpret).
    #[error("the shard runs no scripts of another language")]
    Uninterpreted,
    /// A [`Command::Call`] of a Wasm component carried a body that is not
    /// of its digest: the shard keeps bodies by digest for every later
    /// call, so it ran nothing and keeps nothing. Running it again fails
    /// the same way.
    ///
    /// Or a call of an app carried a body: an app runs the version
    /// installed, never one a call brings.
    ///
    /// [`Command::Call`]: crate::Command::Call
    #[error("the body the call carries is not of its digest")]
    Misdigested,
    /// A [`Command::Call`] named an app the shard has not installed. Running
    /// it again fails the same way until the app is installed.
    ///
    /// [`Command::Call`]: crate::Command::Call
    #[error("the shard has no app of that name installed, or keeps no such version of it")]
    Uninstalled,
    /// Only the apps installed on the shard may write its keys, and the
    /// command is not a call of one: it wrote nothing. Running it again
    /// fails the same way while the shard is so kept.
    #[error("only the shard's apps may write its keys")]
    Guarded,
    /// The call asked for an outcall, or to publish a message, but is not
    /// a call of an app, which alone can name a procedure to take the
    /// answer and has channels: it wrote nothing.
    #[error("only a call of an app may call out or publish")]
    Unanswerable,
    /// The answer is to an outcall the shard does not await: it was
    /// answered before. Nothing changed.
    #[error("the shard awaits no such outcall")]
    Unawaited,
    /// A call of an app declared, or wrote, keys outside the app's area
    /// that its space does not grant it: it wrote nothing. Running it
    /// again fails the same way until the operator grants them.
    /// So does one that reached for the graph, or changed it, without a
    /// grant that lets it.
    #[error("the app is not granted those keys outside its area, or the graph")]
    Ungranted,
    /// A call reached for a part of the graph not held where it runs, on
    /// another shard, or asked for something whose answer another shard is
    /// to handle: a call of an app may run again across them. It wrote
    /// nothing.
    #[error("the call reached for what lies on another shard than it runs on")]
    Ungraphed,
    /// What a transaction across shards read of the graph is not what the
    /// shard finds there now: its part locked nothing. Running it again
    /// reads it again.
    #[error("the graph changed after the transaction read it")]
    Redrawn,
    /// A part of a transaction across shards that a call of an app wrote
    /// ran ahead on another version of the app than the shard has
    /// installed: it locked nothing. Running the call again runs the
    /// version installed.
    #[error("the app was installed at another version since its call ran")]
    Reinstalled,
    /// A call delivering a message came after the message's moment
    /// passed, and the shard had not taken it before, as it remembers: it
    /// ran nothing, and never will for that message.
    #[error("the message was not delivered in time")]
    Expired,
    /// A timer's firing came before the shard's clock reached the moment
    /// it is due at: the timer stays, and fires on a later try.
    #[error("the timer is not due yet")]
    Early,
    /// A call of an app whose area stores more than its space lets it
    /// wrote: it wrote nothing. Running it again fails the same way until
    /// the app deletes keys or the operator lets it store more.
    #[error("the app stores more than its space lets it")]
    Full,
    /// A call of an app that burned the fuel its space gives it for
    /// the period: it ran nothing. Running it again fails the same way
    /// until the next period, or until the operator gives it more.
    #[error("the app burned the fuel its space gives it for the period")]
    Exhausted,
    /// A call that is to run once came so late that the shard no longer
    /// remembers whether it ran: long after the moment of the message it
    /// delivers, or once the daemon that makes it was at a later turn. It
    /// ran nothing now, and ran once or never before.
    #[error("the shard no longer remembers whether it ran the call before")]
    Unrecalled,
    /// A part of a transaction across shards takes a message that a call
    /// took before it: it locked nothing. Making the call on the shard
    /// again answers with what that one replied.
    #[error("the shard took the message before")]
    Delivered,
    /// The transaction across shards is decided in this space, of
    /// which the shard believes no proof, so it could never tell how the
    /// transaction ended: it locked nothing. Running it again fails the
    /// same way until the shard's committee believes a shard of the
    /// space.
    #[error("the shard believes no proof from {0}, where the transaction would be decided")]
    Unheard(SpaceId),
    /// The call of an app awaits the answer to an HTTP request, which it does
    /// not carry ([`Answers`](crate::Answers)): it did nothing. Running it again
    /// with the answer may succeed.
    #[error("the call awaits the answer to an HTTP request")]
    Wanting,
    /// The shard has the answers that a call across shards stopped for: it is to
    /// be made again with them, as the shard of its first key tells it.
    #[error("the call has the answers it awaited, and is to go on")]
    Answered,
    /// A transaction across shards commits at a moment too far past the
    /// shard's clock to move it there: the shard keeps the part prepared.
    /// Deciding it again once the clock is closer may succeed.
    #[error("{0} commits too far past the shard's clock")]
    Skewed(TxnId),
    /// The calls before it on a Byzantine fault tolerant shard burned the
    /// fuel one height may: it ran nothing. Making it again may succeed.
    #[error("the shard ran as many calls as it may at once")]
    Crowded,
    /// The app is installed, and its setup has yet to end: it takes no call.
    /// Making it again soon may succeed.
    #[error("the app is not set up yet: try again soon")]
    Starting,
    /// The call drew a random value that nobody may know ahead, and there was
    /// none for it: its shard had yet to learn that it draws one, or to make
    /// more. It wrote nothing. Making it again soon may succeed.
    #[error("there was no random value for the call yet: try again soon")]
    Undrawn,
    /// The operator or a controller of the space paused what the call asks of
    /// the app until this moment, unless they lift it before: nothing ran.
    #[error("the app is paused for this: try again later")]
    Paused(Deadline),
    /// The setup of an app that was to be installed failed, for this reason:
    /// it wrote nothing, and the app is not installed.
    #[error("the app's setup failed: {}", String::from_utf8_lossy(.0))]
    Unstarted(Vec<u8>),
    /// The version of an app does not read all that the app keeps on this
    /// shard, which writes this format: the values there may be in others yet.
    #[error("the version does not read all of the app's data: it is being written in format {0}")]
    Outdated(Format),
    /// The shard keeps as many bytes of replies to the calls of one turn of
    /// a daemon as it may, so it ran no other of that turn: a later turn
    /// starts anew.
    #[error("the calls of this turn of the daemon were replied too much")]
    Overcalled,
    /// The version of an app cannot write this format, in which the app writes
    /// its data and which the version before reads, so there is no way back from
    /// it, and nobody said that this is meant.
    #[error(
        "the app writes its data in format {0}, which this version cannot write: none of before \
         could run again after it. If that is meant, install it with `leaving {0}`"
    )]
    Parting(Format),
    /// The shard keeps as much that its apps ask of daemons, or those of a
    /// space that shares it of the web, as it may, and the call asked for more:
    /// it wrote nothing. Making it again once some of that is answered may
    /// succeed.
    #[error("the shard keeps as much that its apps ask of others as it may")]
    Overposted,
    /// The shard's graph refused what a transaction across shards does to
    /// it: a vertex is not there, or an edge to remove is not
    /// ([`GraphRefusal::Absent`]). Running it again fails the same way
    /// while the graph stays as it is.
    #[error("the shard's graph refused: {0}")]
    Graph(GraphRefusal),
    /// The shard did not take a step of a handover of a span of keys, or
    /// prepare its part of one. Its carrier starts again, from what the
    /// shards hold now.
    #[error(transparent)]
    Unhanded(#[from] Unhanded),
    /// A Byzantine fault tolerant shard's rules let the sender's command
    /// change nothing.
    #[error(transparent)]
    Barred(#[from] Barred),
}

/// Why what a read at a version saw does not stand at a later one: a
/// transaction's reads, or the keys a script watched.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Stale {
    /// A command after the read version wrote `key`, or its value expired
    /// since.
    #[error("`{}` changed at {version}", .key.escape_ascii())]
    Written {
        /// The key.
        key: Vec<u8>,
        /// The version that wrote it, or saw it expired.
        version: Version,
    },
    /// The read version is not readable any more, or not yet.
    #[error(transparent)]
    Unreadable(#[from] Unreadable),
}

impl From<Stale> for Abort {
    /// What a transaction whose reads went stale so aborts with.
    fn from(stale: Stale) -> Self {
        match stale {
            Stale::Written { key, version } => Self::Conflict { key, version },
            Stale::Unreadable(unreadable) => Self::Unreadable(unreadable),
        }
    }
}

impl Failure {
    /// Appends its binary form.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (tag, key) = match self {
            Self::NotInteger(key) => (NOT_INTEGER, key),
            Self::Overflow(key) => (OVERFLOW, key),
            Self::OutOfBounds(key) => (OUT_OF_BOUNDS, key),
            Self::Taken(key) => (TAKEN, key),
            Self::NotANumber(key) => (NOT_A_NUMBER, key),
            Self::TooMuch(bytes) => {
                out.push(TOO_MUCH);
                out.extend_from_slice(&bytes.to_le_bytes());
                return Ok(());
            }
        };
        out.push(tag);
        put_bytes(out, key)
    }
}

impl Abort {
    /// Whether what the shard itself has an app do may come to something at a
    /// later height, though nothing of the app's changed: a prepared transaction
    /// was in the way, or the height had no random value to draw from.
    #[must_use]
    pub const fn is_passing(&self) -> bool {
        matches!(
            self,
            Self::Held { .. } | Self::Locked { .. } | Self::Undrawn
        )
    }

    /// The same, as [`Outcome::known_in`] names it.
    #[must_use]
    pub fn known_in(mut self, area: &Prefix) -> Option<Self> {
        let key = match &mut self {
            Self::Conflict { key, .. }
            | Self::Locked { key, .. }
            | Self::Undeclared(key)
            | Self::Watched(Stale::Written { key, .. })
            | Self::Failed(
                Failure::NotInteger(key)
                | Failure::Overflow(key)
                | Failure::OutOfBounds(key)
                | Failure::Taken(key)
                | Failure::NotANumber(key),
            ) => key,
            Self::Failed(Failure::TooMuch(_))
            | Self::RolledBack(_)
            | Self::Fenced(_)
            | Self::Held { .. }
            | Self::Unreadable(_)
            | Self::Outdated(_)
            | Self::Unlisted(_)
            | Self::Unfounded(_)
            | Self::Withheld
            | Self::Watched(Stale::Unreadable(_))
            | Self::Unscripted
            | Self::Uninterpreted
            | Self::Misdigested
            | Self::Uninstalled
            | Self::Guarded
            | Self::Unanswerable
            | Self::Unawaited
            | Self::Ungranted
            | Self::Ungraphed
            | Self::Redrawn
            | Self::Reinstalled
            | Self::Expired
            | Self::Early
            | Self::Full
            | Self::Exhausted
            | Self::Unrecalled
            | Self::Delivered
            | Self::Unheard(_)
            | Self::Wanting
            | Self::Answered
            | Self::Skewed(_)
            | Self::Crowded
            | Self::Starting
            | Self::Undrawn
            | Self::Paused(_)
            | Self::Unstarted(_)
            | Self::Overcalled
            | Self::Overposted
            | Self::Parting(_)
            | Self::Graph(_)
            | Self::Unhanded(_)
            | Self::Barred(_) => return Some(self),
        };
        *key = area.strip(key)?.to_vec();
        Some(self)
    }

    /// Appends the encoding in the module docs.
    ///
    /// # Errors
    ///
    /// When a key is too long to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Conflict { key, version } => {
                out.push(CONFLICT);
                put_bytes(out, key)?;
                out.extend_from_slice(&version.get().to_le_bytes());
            }
            Self::Locked {
                key,
                by,
                primary,
                deadline,
            } => {
                out.push(LOCKED);
                put_bytes(out, key)?;
                by.encode(out);
                primary.encode(out)?;
                deadline.encode(out);
            }
            Self::RolledBack(id) => put_txn(out, ROLLED_BACK, *id),
            Self::Fenced(id) => put_txn(out, FENCED, *id),
            Self::Held {
                by,
                primary,
                deadline,
            } => {
                out.push(HELD);
                by.encode(out);
                primary.encode(out)?;
                deadline.encode(out);
            }
            Self::Skewed(id) => put_txn(out, SKEWED, *id),
            Self::Crowded => out.push(CROWDED),
            Self::Starting => out.push(STARTING),
            Self::Undrawn => out.push(UNDRAWN),
            Self::Paused(until) => {
                out.push(PAUSED);
                until.encode(out);
            }
            Self::Unstarted(reason) => put_told(out, UNSTARTED, reason)?,
            Self::Outdated(format) => put_format(out, OUTDATED, *format),
            Self::Overcalled => out.push(OVERCALLED),
            Self::Parting(format) => put_format(out, PARTING, *format),
            Self::Overposted => out.push(OVERPOSTED),
            Self::Unhanded(why) => {
                out.push(UNHANDED);
                why.encode(out);
            }
            Self::Graph(refusal) => {
                out.push(GRAPH);
                refusal.encode(out);
            }
            Self::Unlisted(id) => put_txn(out, UNLISTED, *id),
            Self::Unfounded(id) => put_txn(out, UNFOUNDED, *id),
            Self::Failed(failure) => {
                out.push(FAILED);
                failure.encode(out)?;
            }
            Self::Withheld => out.push(WITHHELD),
            Self::Unscripted => out.push(UNSCRIPTED),
            Self::Uninterpreted => out.push(UNINTERPRETED),
            Self::Misdigested => out.push(MISDIGESTED),
            Self::Uninstalled => out.push(UNINSTALLED),
            Self::Guarded => out.push(GUARDED),
            Self::Unanswerable => out.push(UNANSWERABLE),
            Self::Unawaited => out.push(UNAWAITED),
            Self::Ungranted => out.push(UNGRANTED),
            Self::Ungraphed => out.push(UNGRAPHED),
            Self::Redrawn => out.push(REDRAWN),
            Self::Reinstalled => out.push(REINSTALLED),
            Self::Expired => out.push(EXPIRED),
            Self::Early => out.push(EARLY),
            Self::Full => out.push(FULL),
            Self::Exhausted => out.push(EXHAUSTED),
            Self::Unrecalled => out.push(UNRECALLED),
            Self::Delivered => out.push(DELIVERED),
            Self::Barred(why) => {
                out.push(BARRED);
                why.encode(out);
            }
            Self::Wanting => out.push(WANTING),
            Self::Answered => out.push(ANSWERED),
            Self::Unheard(space) => {
                out.push(UNHEARD);
                out.extend_from_slice(&space.get().to_le_bytes());
            }
            Self::Undeclared(key) => put_told(out, UNDECLARED, key)?,
            Self::Unreadable(unreadable) => {
                out.push(UNREADABLE);
                put_unreadable(out, *unreadable);
            }
            Self::Watched(Stale::Written { key, version }) => {
                out.extend_from_slice(&[WATCHED, WRITTEN]);
                put_bytes(out, key)?;
                out.extend_from_slice(&version.get().to_le_bytes());
            }
            Self::Watched(Stale::Unreadable(unreadable)) => {
                out.extend_from_slice(&[WATCHED, STALE_UNREADABLE]);
                put_unreadable(out, *unreadable);
            }
        }
        Ok(())
    }

    /// Reads an abort written by [`Abort::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let abort = match reader.read::<u8>()? {
            CONFLICT => Self::Conflict {
                key: reader.bytes()?.to_vec(),
                version: read_version(reader)?,
            },
            LOCKED => Self::Locked {
                key: reader.bytes()?.to_vec(),
                by: TxnId::decode(reader)?,
                primary: Primary::decode(reader)?,
                deadline: Deadline::decode(reader)?,
            },
            ROLLED_BACK => Self::RolledBack(TxnId::decode(reader)?),
            FENCED => Self::Fenced(TxnId::decode(reader)?),
            UNLISTED => Self::Unlisted(TxnId::decode(reader)?),
            SKEWED => Self::Skewed(TxnId::decode(reader)?),
            CROWDED => Self::Crowded,
            STARTING => Self::Starting,
            UNDRAWN => Self::Undrawn,
            PAUSED => Self::Paused(Deadline::decode(reader)?),
            UNSTARTED => Self::Unstarted(reader.bytes()?.to_vec()),
            OUTDATED => Self::Outdated(Format::new(reader.read()?)),
            OVERCALLED => Self::Overcalled,
            PARTING => Self::Parting(Format::new(reader.read()?)),
            OVERPOSTED => Self::Overposted,
            UNFOUNDED => Self::Unfounded(TxnId::decode(reader)?),
            GRAPH => Self::Graph(GraphRefusal::decode(reader)?),
            UNHANDED => Self::Unhanded(Unhanded::decode(reader)?),
            WITHHELD => Self::Withheld,
            UNSCRIPTED => Self::Unscripted,
            UNINTERPRETED => Self::Uninterpreted,
            MISDIGESTED => Self::Misdigested,
            UNINSTALLED => Self::Uninstalled,
            GUARDED => Self::Guarded,
            UNANSWERABLE => Self::Unanswerable,
            UNAWAITED => Self::Unawaited,
            UNGRANTED => Self::Ungranted,
            UNGRAPHED => Self::Ungraphed,
            REDRAWN => Self::Redrawn,
            REINSTALLED => Self::Reinstalled,
            EXPIRED => Self::Expired,
            EARLY => Self::Early,
            FULL => Self::Full,
            EXHAUSTED => Self::Exhausted,
            UNRECALLED => Self::Unrecalled,
            DELIVERED => Self::Delivered,
            BARRED => Self::Barred(Barred::decode(reader)?),
            WANTING => Self::Wanting,
            ANSWERED => Self::Answered,
            UNHEARD => Self::Unheard(SpaceId::new(reader.read()?)),
            UNDECLARED => Self::Undeclared(reader.bytes()?.to_vec()),
            HELD => Self::Held {
                by: TxnId::decode(reader)?,
                primary: Primary::decode(reader)?,
                deadline: Deadline::decode(reader)?,
            },
            UNREADABLE => Self::Unreadable(read_unreadable(reader)?),
            WATCHED => Self::Watched(match reader.read::<u8>()? {
                WRITTEN => Stale::Written {
                    key: reader.bytes()?.to_vec(),
                    version: read_version(reader)?,
                },
                STALE_UNREADABLE => Stale::Unreadable(read_unreadable(reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            FAILED => Self::Failed(match reader.read::<u8>()? {
                NOT_INTEGER => Failure::NotInteger(reader.bytes()?.to_vec()),
                OVERFLOW => Failure::Overflow(reader.bytes()?.to_vec()),
                OUT_OF_BOUNDS => Failure::OutOfBounds(reader.bytes()?.to_vec()),
                TAKEN => Failure::Taken(reader.bytes()?.to_vec()),
                NOT_A_NUMBER => Failure::NotANumber(reader.bytes()?.to_vec()),
                TOO_MUCH => Failure::TooMuch(reader.read()?),
                other => return Err(DecodeError::Tag(other)),
            }),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(abort)
    }
}

fn put_unreadable(out: &mut Vec<u8>, unreadable: Unreadable) {
    let (tag, at, other) = match unreadable {
        Unreadable::Forgotten { at, horizon } => (FORGOTTEN, at, horizon),
        Unreadable::Ahead { at, newest } => (AHEAD, at, newest),
    };
    put_version(out, tag, at);
    out.extend_from_slice(&other.get().to_le_bytes());
}

fn read_unreadable(reader: &mut Reader<'_>) -> Result<Unreadable, DecodeError> {
    Ok(match reader.read::<u8>()? {
        FORGOTTEN => Unreadable::Forgotten {
            at: read_version(reader)?,
            horizon: read_version(reader)?,
        },
        AHEAD => Unreadable::Ahead {
            at: read_version(reader)?,
            newest: read_version(reader)?,
        },
        other => return Err(DecodeError::Tag(other)),
    })
}

/// Appends `tag`, then the key it is about, or the reason.
fn put_told(out: &mut Vec<u8>, tag: u8, told: &[u8]) -> io::Result<()> {
    out.push(tag);
    put_bytes(out, told)
}

/// Appends `tag`, then the transaction it is about.
fn put_txn(out: &mut Vec<u8>, tag: u8, id: TxnId) {
    out.push(tag);
    id.encode(out);
}

/// Appends `tag | format u32` for what is about a format of an app's data.
fn put_format(out: &mut Vec<u8>, tag: u8, format: Format) {
    out.push(tag);
    out.extend_from_slice(&format.get().to_le_bytes());
}

fn put_version(out: &mut Vec<u8>, tag: u8, version: Version) {
    out.push(tag);
    out.extend_from_slice(&version.get().to_le_bytes());
}

fn read_version(reader: &mut Reader<'_>) -> Result<Version, DecodeError> {
    Ok(Version::new(reader.read()?))
}

fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn put_answer(out: &mut Vec<u8>, answer: &Answer) -> io::Result<()> {
    match answer {
        Answer::Value(None) => out.extend_from_slice(&[VALUE, NONE]),
        Answer::Value(Some(value)) => {
            out.extend_from_slice(&[VALUE, SOME]);
            put_bytes(out, value)?;
        }
        Answer::Integer(number) => {
            out.push(INTEGER);
            out.extend_from_slice(&number.to_le_bytes());
        }
        Answer::Lifetime { lifetime, now } => {
            out.push(LIFETIME);
            match lifetime {
                None => out.push(NONE),
                Some(lifetime) => {
                    out.push(SOME);
                    lifetime.encode(out);
                }
            }
            now.encode(out);
        }
        Answer::Values(values) => {
            out.push(VALUES);
            put_count(out, values.len())?;
            for value in values {
                put_bytes(out, value)?;
            }
        }
    }
    Ok(())
}

fn read_answer(reader: &mut Reader<'_>) -> Result<Answer, DecodeError> {
    match reader.read::<u8>()? {
        VALUE => match reader.read::<u8>()? {
            NONE => Ok(Answer::Value(None)),
            SOME => Ok(Answer::Value(Some(reader.bytes()?.to_vec()))),
            other => Err(DecodeError::Tag(other)),
        },
        INTEGER => Ok(Answer::Integer(reader.read::<u64>()?.cast_signed())),
        LIFETIME => {
            let lifetime = match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Lifetime::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            };
            Ok(Answer::Lifetime {
                lifetime,
                now: Deadline::decode(reader)?,
            })
        }
        VALUES => {
            let count = reader.read::<u32>()?;
            let mut values = Vec::new();
            for _ in 0..count {
                values.push(reader.bytes()?.to_vec());
            }
            Ok(Answer::Values(values))
        }
        other => Err(DecodeError::Tag(other)),
    }
}

/// What a script came to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Interpreted {
    /// It ended well: its writes apply, and it replies this.
    Replied(Vec<u8>),
    /// It failed: none of its writes apply, and it replies this.
    Failed(Vec<u8>),
}

/// What a call came to, and the fuel it burned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metered {
    reply: Interpreted,
    burned: u64,
}

impl Metered {
    /// It replied `reply`, and burned `burned`.
    #[must_use]
    pub const fn new(reply: Interpreted, burned: u64) -> Self {
        Self { reply, burned }
    }

    /// The fuel it burned.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned
    }

    /// What it replied.
    #[must_use]
    pub fn into_reply(self) -> Interpreted {
        self.reply
    }
}

/// The tag of [`Interpreted::Replied`].
const ENDED_WELL: u8 = 1;
/// The tag of [`Interpreted::Failed`].
const ENDED_FAILED: u8 = 2;

impl Interpreted {
    /// What it replied, in the form its interpreter writes, whether it
    /// ended well or failed.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Replied(reply) | Self::Failed(reply) => reply,
        }
    }

    /// What it replied, as [`Interpreted::bytes`].
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Replied(reply) | Self::Failed(reply) => reply,
        }
    }

    /// Appends `1 bytes(reply)` when it ended well, `2 bytes(reply)`
    /// when it failed.
    ///
    /// # Errors
    ///
    /// When the reply is too long to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(match self {
            Self::Replied(_) => ENDED_WELL,
            Self::Failed(_) => ENDED_FAILED,
        });
        put_bytes(out, self.bytes())
    }

    /// Reads what [`Interpreted::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let reply = reader.bytes()?.to_vec();
        match tag {
            ENDED_WELL => Ok(Self::Replied(reply)),
            ENDED_FAILED => Ok(Self::Failed(reply)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Why a Byzantine fault tolerant shard let a sender's command change
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Barred {
    /// The sender may not write there, or not so. Sending it again fails
    /// the same way while the shard's terms and rules stay as they are.
    #[error("the shard does not let the sender do this")]
    Unallowed,
    /// Its space used its share of the shard for the second, and what
    /// is left for all is used too. Sending it again a second later may
    /// succeed.
    #[error("the space used its share of the shard for this second")]
    Spent,
    /// Its space holds as much as the shard lets it, which is less where
    /// the shard is about to be full. Sending it again fails the same way until
    /// the space removes some of that, which it still may, or the shard has
    /// more room.
    #[error("the space holds as much as the shard lets it")]
    Full,
    /// Too little is left of what was paid for its space: it only
    /// reads and removes until more is paid. Sending it again then may
    /// succeed.
    #[error("too little is left of what was paid for the space")]
    Unpaid,
    /// Whoever calls shows an app's word that their key speaks for them, which
    /// the shard has not heard, or takes no more. Sending it again once the
    /// shard heard the app say so may succeed.
    #[error("the shard has not heard the app say whom the key speaks for")]
    Unheard,
}

impl Barred {
    /// Appends 1, 2, 3, 4 or 5, in the order above.
    fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Unallowed => 1,
            Self::Spent => 2,
            Self::Full => 3,
            Self::Unpaid => 4,
            Self::Unheard => 5,
        });
    }

    /// Reads one written by [`Barred::encode`].
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            1 => Ok(Self::Unallowed),
            2 => Ok(Self::Spent),
            3 => Ok(Self::Full),
            4 => Ok(Self::Unpaid),
            5 => Ok(Self::Unheard),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Why a shard did not take a step of a handover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unhanded {
    /// It expects no span of that handover, or not that part of it.
    #[error("the shard expects no such span")]
    Unexpected,
    /// The span does not hold what the part says.
    #[error("the span does not hold what it was said to")]
    Unlike,
    /// An app has something of its own there: a message it took, or an
    /// answer it awaits.
    #[error("an app is at work in the span")]
    Busy,
    /// The shard can neither give nor take it: it would be left with no
    /// key, or decides the handover in the span itself.
    #[error("the span cannot change hands")]
    Unfit,
}

impl Unhanded {
    /// Appends 1 to 4, in the order above.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Unexpected => 1,
            Self::Unlike => 2,
            Self::Busy => 3,
            Self::Unfit => 4,
        });
    }

    /// Reads one written by [`Unhanded::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            1 => Ok(Self::Unexpected),
            2 => Ok(Self::Unlike),
            3 => Ok(Self::Busy),
            4 => Ok(Self::Unfit),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// That a shard gave a call across Byzantine fault tolerant shards a random
/// value, which nobody may know before the call is sure to run, nor choose,
/// nor back out of.
///
/// No shard alone can have such a call run as it gives it a place in its
/// ledger, as it does for a call of its own. So the shard of the call's first
/// key gives it a value there, and pledges that it runs: it keeps both until it
/// did, whoever brings it about. Whoever asked for the call sees the value and
/// may stop there, and the shard's members go on without them
/// (`specs/ahead/ahead.qnt`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Pledge {
    value: [u8; 32],
    /// Until when the call runs, if nothing said so before.
    until: Option<Deadline>,
}

/// Without the value, which whoever reads it could use before the call runs.
impl fmt::Debug for Pledge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pledge")
            .field("until", &self.until)
            .finish_non_exhaustive()
    }
}

impl Pledge {
    /// That of a call given `value`, which runs until `until`, if nothing that
    /// brought it says until when.
    #[must_use]
    pub const fn new(value: [u8; 32], until: Option<Deadline>) -> Self {
        Self { value, until }
    }

    /// The value.
    #[must_use]
    pub const fn value(&self) -> [u8; 32] {
        self.value
    }

    /// Until when the call runs, if nothing said so before.
    #[must_use]
    pub const fn until(&self) -> Option<Deadline> {
        self.until
    }

    /// Appends `value [u8; 32] | 0`, or `1 | deadline` in place of that 0.
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.value);
        match self.until {
            None => out.push(NONE),
            Some(until) => {
                out.push(UNTIL);
                until.encode(out);
            }
        }
    }

    /// Reads what [`Pledge::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let value = reader.read()?;
        let until = match reader.read::<u8>()? {
            NONE => None,
            UNTIL => Some(Deadline::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { value, until })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::Format;
    use proptest::prelude::*;

    use super::{
        Abort, Answer, Barred, Failure, Interpreted, Metered, Outcome, Pledge, Stale, Unhanded,
    };
    use crate::across::{Deadline, Moments, Primary, Stamp, TxnId};
    use crate::lifetime::Lifetime;
    use crate::span::SpaceId;
    use crate::version::Unreadable;
    use crate::version::Version;

    #[test]
    fn a_metered_call_says_what_it_burned() {
        let ran = Metered::new(Interpreted::Replied(b"ok".to_vec()), 7);
        assert_eq!(ran.burned(), 7);
        assert_eq!(ran.into_reply(), Interpreted::Replied(b"ok".to_vec()));
    }

    #[test]
    fn an_error_names_its_key_as_text() {
        let taken = Failure::Taken(b"users\0\x01alice".to_vec());
        assert_eq!(
            taken.to_string(),
            r"`users\x00\x01alice` holds a value already"
        );
        let stale = Stale::Written {
            key: b"a".to_vec(),
            version: Version::new(7),
        };
        assert_eq!(stale.to_string(), "`a` changed at v7");
    }

    #[test]
    fn a_pledge_is_printed_without_its_value() {
        let until = Some(Deadline::from_millis(7));
        let printed = format!("{:?}", Pledge::new([213; 32], until));
        assert!(printed.contains("until"), "{printed}");
        assert!(!printed.contains("213"), "{printed}");
    }

    fn abort() -> impl Strategy<Value = Abort> {
        let key = proptest::collection::vec(any::<u8>(), 0..8);
        let version = any::<u64>().prop_map(Version::new);
        let txn = any::<u128>().prop_map(TxnId::new);
        let deadline = any::<u64>().prop_map(Deadline::from_millis);
        let primary = (any::<u32>(), key.clone())
            .prop_map(|(space, key)| Primary::new(SpaceId::new(space), key));
        prop_oneof![
            (key.clone(), version.clone())
                .prop_map(|(key, version)| Abort::Conflict { key, version }),
            (key.clone(), txn.clone(), primary.clone(), deadline.clone()).prop_map(
                |(key, by, primary, deadline)| Abort::Locked {
                    key,
                    by,
                    primary,
                    deadline
                }
            ),
            txn.clone().prop_map(Abort::RolledBack),
            txn.clone().prop_map(Abort::Fenced),
            txn.clone().prop_map(Abort::Unlisted),
            txn.clone().prop_map(Abort::Skewed),
            txn.clone().prop_map(Abort::Unfounded),
            Just(Abort::Graph(oleaph_graph::Refusal::Absent)),
            prop_oneof![
                Just(Unhanded::Unexpected),
                Just(Unhanded::Unlike),
                Just(Unhanded::Busy),
                Just(Unhanded::Unfit),
            ]
            .prop_map(Abort::Unhanded),
            (txn, primary, deadline).prop_map(|(by, primary, deadline)| Abort::Held {
                by,
                primary,
                deadline
            }),
            (version.clone(), version.clone())
                .prop_map(|(at, horizon)| Abort::Unreadable(Unreadable::Forgotten { at, horizon })),
            (version.clone(), version.clone())
                .prop_map(|(at, newest)| Abort::Unreadable(Unreadable::Ahead { at, newest })),
            (key.clone(), version.clone())
                .prop_map(|(key, version)| Abort::Watched(Stale::Written { key, version })),
            (version.clone(), version).prop_map(|(at, horizon)| Abort::Watched(Stale::Unreadable(
                Unreadable::Forgotten { at, horizon }
            ))),
            key.clone()
                .prop_map(|key| Abort::Failed(Failure::NotInteger(key))),
            key.clone()
                .prop_map(|key| Abort::Failed(Failure::Overflow(key))),
            key.clone()
                .prop_map(|key| Abort::Failed(Failure::OutOfBounds(key))),
            key.clone()
                .prop_map(|key| Abort::Failed(Failure::Taken(key))),
            key.clone()
                .prop_map(|key| Abort::Failed(Failure::NotANumber(key))),
            any::<u64>().prop_map(|bytes| Abort::Failed(Failure::TooMuch(bytes))),
            key.prop_map(Abort::Undeclared),
            Just(Abort::Withheld),
            Just(Abort::Unscripted),
            Just(Abort::Uninterpreted),
            Just(Abort::Misdigested),
            Just(Abort::Uninstalled),
            Just(Abort::Guarded),
            Just(Abort::Unanswerable),
            Just(Abort::Unawaited),
            Just(Abort::Ungranted),
            Just(Abort::Ungraphed),
            Just(Abort::Redrawn),
            Just(Abort::Reinstalled),
            Just(Abort::Expired),
            Just(Abort::Early),
            Just(Abort::Full),
            Just(Abort::Exhausted),
            Just(Abort::Crowded),
            Just(Abort::Starting),
            Just(Abort::Undrawn),
            any::<u64>().prop_map(|until| Abort::Paused(Deadline::from_nanos(until))),
            proptest::collection::vec(any::<u8>(), 0..9).prop_map(Abort::Unstarted),
            any::<u32>().prop_map(|number| Abort::Outdated(Format::new(number))),
            Just(Abort::Overcalled),
            any::<u32>().prop_map(|number| Abort::Parting(Format::new(number))),
            Just(Abort::Overposted),
            Just(Abort::Unrecalled),
            Just(Abort::Delivered),
            Just(Abort::Barred(Barred::Unallowed)),
            Just(Abort::Barred(Barred::Spent)),
            Just(Abort::Barred(Barred::Full)),
            Just(Abort::Barred(Barred::Unpaid)),
            Just(Abort::Barred(Barred::Unheard)),
            Just(Abort::Wanting),
            Just(Abort::Answered),
            any::<u32>().prop_map(|id| Abort::Unheard(SpaceId::new(id))),
        ]
    }

    fn stamp() -> impl Strategy<Value = Stamp> {
        (any::<u64>(), any::<u64>())
            .prop_map(|(version, at)| Stamp::new(Version::new(version), Deadline::from_millis(at)))
    }

    fn outcome() -> impl Strategy<Value = Outcome> {
        prop_oneof![
            any::<u64>().prop_map(|version| Outcome::Committed(Version::new(version))),
            (any::<u64>(), any::<u64>(), any::<u64>()).prop_map(|(version, first, end)| {
                let (first, end) = (Deadline::from_millis(first), Deadline::from_millis(end));
                let moments = Moments::since(first).until(end);
                let version = Version::new(version);
                Outcome::Prepared { version, moments }
            }),
            stamp().prop_map(Outcome::Decided),
            abort().prop_map(Outcome::Aborted),
            (any::<u64>(), proptest::collection::vec(answer(), 0..4)).prop_map(|(at, answers)| {
                Outcome::Ran {
                    at: Version::new(at),
                    answers,
                }
            }),
            (any::<u64>(), any::<[u8; 32]>(), any::<Option<u64>>()).prop_map(
                |(at, value, until)| Outcome::Pledged {
                    at: Version::new(at),
                    pledge: Pledge::new(value, until.map(Deadline::from_nanos)),
                }
            ),
            (
                any::<u64>(),
                any::<bool>(),
                proptest::collection::vec(any::<u8>(), 0..8),
                any::<u64>()
            )
                .prop_map(|(at, ended, reply, burned)| Outcome::Called {
                    at: Stamp::new(Version::new(at), Deadline::ZERO),
                    reply: if ended {
                        Interpreted::Replied(reply)
                    } else {
                        Interpreted::Failed(reply)
                    },
                    burned,
                }),
            (any::<u64>(), any::<u64>()).prop_map(|(at, vertex)| Outcome::Graphed {
                at: Version::new(at),
                answer: oleaph_graph::GlobalVertexId::from_bits(vertex >> 16).map_or(
                    oleaph_graph::Answer::Applied(oleaph_graph::Applied::Linked),
                    |vertex| oleaph_graph::Answer::Applied(oleaph_graph::Applied::Added(vertex)),
                ),
            }),
        ]
    }

    fn answer() -> impl Strategy<Value = Answer> {
        prop_oneof![
            proptest::option::of(proptest::collection::vec(any::<u8>(), 0..8))
                .prop_map(Answer::Value),
            any::<i64>().prop_map(Answer::Integer),
            (
                proptest::option::of(proptest::option::of(any::<u64>())),
                any::<u64>()
            )
                .prop_map(|(lifetime, now)| Answer::Lifetime {
                    lifetime: lifetime.map(|deadline| {
                        deadline.map_or(Lifetime::Lasting, |at| {
                            Lifetime::Until(Deadline::from_millis(at))
                        })
                    }),
                    now: Deadline::from_millis(now),
                }),
            proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..8), 0..4)
                .prop_map(Answer::Values),
        ]
    }

    #[test]
    fn an_outcome_has_a_fixed_encoding() {
        let mut out = Vec::new();
        Outcome::Committed(Version::new(7))
            .encode(&mut out)
            .unwrap();
        assert_eq!(out, [1, 7, 0, 0, 0, 0, 0, 0, 0], "committed");
        out.clear();
        Outcome::Aborted(Abort::Fenced(TxnId::new(2)))
            .encode(&mut out)
            .unwrap();
        assert_eq!(out.get(..2), Some([3, 4].as_slice()), "aborted, fenced");
        assert_eq!(out.len(), 2 + 16, "and the id");
        out.clear();
        Outcome::Ran {
            at: Version::new(2),
            answers: vec![
                Answer::Value(None),
                Answer::Value(Some(b"v".to_vec())),
                Answer::Integer(-1),
            ],
        }
        .encode(&mut out)
        .unwrap();
        assert_eq!(
            out,
            [
                &[4, 2, 0, 0, 0, 0, 0, 0, 0][..],
                &[3, 0, 0, 0],
                &[1, 0],
                &[1, 1, 1, 0, 0, 0, b'v'],
                &[2],
                &(-1_i64).to_le_bytes(),
            ]
            .concat(),
            "ran"
        );
        out.clear();
        Outcome::Aborted(Abort::Failed(Failure::Overflow(b"k".to_vec())))
            .encode(&mut out)
            .unwrap();
        assert_eq!(out, [3, 8, 2, 1, 0, 0, 0, b'k'], "failed");
    }

    #[test]
    fn a_call_says_whether_it_ended_well() {
        let mut out = Vec::new();
        for (reply, tag) in [
            (Interpreted::Replied(b"ok".to_vec()), 1),
            (Interpreted::Failed(b"no".to_vec()), 2),
        ] {
            out.clear();
            Outcome::Called {
                at: Stamp::new(Version::new(1), Deadline::ZERO),
                reply,
                burned: 0,
            }
            .encode(&mut out)
            .unwrap();
            assert_eq!(out.get(17), Some(&tag), "{tag}");
        }
        if let Some(tag) = out.get_mut(17) {
            *tag = 3;
        }
        assert_eq!(
            Outcome::decode(&mut Reader::new(&out)),
            Err(DecodeError::Tag(3))
        );
    }

    #[test]
    fn a_script_that_ran_is_ok_at_its_version() {
        let ran = Outcome::Ran {
            at: Version::new(5),
            answers: Vec::new(),
        };
        assert_eq!(ran.into_result(), Ok(Version::new(5)), "ok");
    }

    proptest! {
        #[test]
        fn outcomes_roundtrip(outcome in outcome()) {
            let mut out = Vec::new();
            outcome.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Outcome::decode(&mut reader), Ok(outcome));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn an_outcome_names_no_version_there_is_not(outcome in outcome(), newest in any::<u64>()) {
            let newest = Version::new(newest);
            let named = outcome.clone().into_result();
            let within = outcome.clone().within(newest);
            prop_assert_eq!(within.clone().into_result(), named.clone().map(|at| at.min(newest)));
            // Nothing else of it changes.
            let stays = named.is_ok_and(|at| at > newest) || within == outcome;
            prop_assert!(stays, "{:?}", within);
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..48)) {
            drop(Outcome::decode(&mut Reader::new(&bytes)));
        }
    }
}
