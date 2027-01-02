//! Commands, and how they are encoded as log records: one module for each
//! kind of command.

pub(crate) mod ahead;
pub(crate) mod app;
pub(crate) mod body;
pub(crate) mod call;
pub(crate) mod hand;
pub(crate) mod install;
pub(crate) mod kept;
pub(crate) mod outcall;

pub(crate) mod script;
pub(crate) mod two_phase;
pub(crate) mod txn;

use std::fmt;

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::Change;
use oleaph_levels::Level;

use crate::across::Deadline;
use crate::command::ahead::Ahead;
use crate::command::call::{Call, Language};
use crate::command::hand::Hand;
use crate::command::install::Install;
use crate::command::outcall::Outcalled;
use crate::command::outcall::mail::Mailed;
use crate::command::outcall::message::Delivery;
use crate::command::script::{Op, Script};
use crate::command::two_phase::{Collect, Decide, Prepare, Whole};
use crate::command::txn::{Transaction, WriteBatch};
use crate::error::{Error, Result};
use crate::group::holds_partition;
use crate::span::{Prefix, Reach, SpaceId, Spans};
use crate::telling::Telling;

/// Everything that can be written to the log.
///
/// Later phases add one variant per data model (documents, graph, ...);
/// the kind tag in the encoding keeps their records apart.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
    /// Changes to the key-value model, made whatever the state holds.
    Kv(WriteBatch),
    /// Changes to the key-value model, made only if nothing the
    /// transaction read changed since it read it.
    Txn(Transaction),
    /// The first phase of a transaction across shards, on this shard.
    Prepare(Prepare),
    /// A transaction as one across shards, of one part: both its phases,
    /// on the only shard it is on.
    Whole(Whole),
    /// The first phase of a call of an app across shards, on this shard,
    /// which finds its part itself.
    Ahead(Box<Ahead>),
    /// The second phase of a transaction across shards, on this shard.
    Decide(Decide),
    /// A step of forgetting the decisions on transactions across shards.
    Collect(Collect),
    /// Operations on keys, run on the values they hold as the command
    /// applies.
    Script(Script),
    /// A script of another language, run on the keys it names as the
    /// command applies.
    Call(Call),
    /// A change to the apps the shard has installed, or to who may write
    /// its keys.
    Install(Install),
    /// The answer to an outcall the shard awaits, for the procedure that
    /// takes it.
    Outcalled(Outcalled),
    /// What came of a mail to a daemon, as the daemon's own runner tells it,
    /// for the procedure that takes it.
    Mailed(Mailed),
    /// A change to the shard's graph: its keys note only the version it
    /// applies at.
    Graph(Change),
    /// A step of handing a span of keys to another shard, or of taking
    /// one from it.
    Hand(Hand),
    /// Changes nothing but the state's clock, which it moves on to the
    /// moment it is stamped with, as every command does: so that a shard
    /// nobody writes to closes the moment a read asks for. Others go by it:
    /// no power loss takes back a tick that was answered, nor anything that
    /// applied before it.
    Tick,
}

/// A [`Command`] together with its log payload, ready to be committed.
///
/// Only [`Command::encode`], [`Command::nothing`] and [`Encoded::decode`]
/// make one, so a payload always fits one log record and decodes back to
/// its command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    command: Command,
    payload: Vec<u8>,
}

impl Encoded {
    /// Decodes `payload`, keeping it alongside its command, as
    /// [`Command::decode`] does.
    ///
    /// # Errors
    ///
    /// Those of [`Command::decode`].
    pub fn decode(level: Level, payload: Vec<u8>) -> Result<Self, DecodeError> {
        Ok(Self {
            command: Command::decode(level, &payload)?,
            payload,
        })
    }

    /// The bytes that go into the log.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The command.
    #[must_use]
    pub const fn command(&self) -> &Command {
        &self.command
    }

    /// Consumes the encoding, keeping the command.
    #[must_use]
    pub fn into_command(self) -> Command {
        self.command
    }
}

/// The level that brought the form of an encoding, which is its first byte: who
/// does commands by an earlier one does not read it.
const VERSION: u8 = 1;
/// A command [of keys alone](Command::is_of_keys).
#[derive(Debug, Clone, Copy)]
pub(crate) enum OfKeys<'c> {
    Writes(&'c WriteBatch),
    Txn(&'c Transaction),
    Script(&'c Script),
}

/// The kind of a [`Command`], one for each of its variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Kind {
    /// [`Command::Kv`].
    Kv,
    /// [`Command::Txn`].
    Txn,
    /// [`Command::Prepare`].
    Prepare,
    /// [`Command::Decide`].
    Decide,
    /// [`Command::Collect`].
    Collect,
    /// [`Command::Script`].
    Script,
    /// [`Command::Call`].
    Call,
    /// [`Command::Install`].
    Install,
    /// [`Command::Outcalled`].
    Outcalled,
    /// [`Command::Graph`].
    Graph,
    /// [`Command::Tick`].
    Tick,
    /// [`Command::Hand`].
    Hand,
    /// [`Command::Ahead`].
    Ahead,
    /// [`Command::Whole`].
    Whole,
    /// [`Command::Mailed`].
    Mailed,
}

impl Kind {
    /// All of them: one that is missing here is not read from a log.
    pub const ALL: [Self; 15] = [
        Self::Kv,
        Self::Txn,
        Self::Prepare,
        Self::Decide,
        Self::Collect,
        Self::Script,
        Self::Call,
        Self::Install,
        Self::Outcalled,
        Self::Graph,
        Self::Tick,
        Self::Hand,
        Self::Ahead,
        Self::Whole,
        Self::Mailed,
    ];

    /// What the encoding of a command of this kind names it by.
    const fn tag(self) -> u8 {
        match self {
            Self::Kv => 1,
            Self::Txn => 2,
            Self::Prepare => 3,
            Self::Decide => 4,
            Self::Collect => 5,
            Self::Script => 6,
            Self::Call => 7,
            Self::Install => 8,
            Self::Outcalled => 9,
            Self::Graph => 10,
            Self::Tick => 11,
            Self::Hand => 12,
            Self::Ahead => 13,
            Self::Whole => 14,
            Self::Mailed => 15,
        }
    }

    /// Reads a [tag](Self::tag).
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read()?;
        let mut all = Self::ALL.into_iter();
        all.find(|kind| kind.tag() == tag)
            .ok_or(DecodeError::Tag(tag))
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Kv => "kv",
            Self::Txn => "transaction",
            Self::Prepare => "prepare",
            Self::Decide => "decide",
            Self::Collect => "collect",
            Self::Script => "script",
            Self::Call => "call",
            Self::Install => "install",
            Self::Outcalled => "outcalled",
            Self::Graph => "graph",
            Self::Tick => "tick",
            Self::Hand => "hand",
            Self::Ahead => "ahead",
            Self::Whole => "whole",
            Self::Mailed => "mailed",
        })
    }
}

impl Command {
    /// Which kind it is of.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        match self {
            Self::Kv(_) => Kind::Kv,
            Self::Txn(_) => Kind::Txn,
            Self::Prepare(_) => Kind::Prepare,
            Self::Whole(_) => Kind::Whole,
            Self::Ahead(_) => Kind::Ahead,
            Self::Decide(_) => Kind::Decide,
            Self::Collect(_) => Kind::Collect,
            Self::Script(_) => Kind::Script,
            Self::Call(_) => Kind::Call,
            Self::Install(_) => Kind::Install,
            Self::Outcalled(_) => Kind::Outcalled,
            Self::Mailed(_) => Kind::Mailed,
            Self::Graph(_) => Kind::Graph,
            Self::Hand(_) => Kind::Hand,
            Self::Tick => Kind::Tick,
        }
    }

    /// The command, or, for a [transaction whole](Whole), one that does the
    /// same and has the shard keep no decision of it; `None` when an app
    /// wrote that transaction, or it does more than read and write keys.
    pub(crate) fn undecided(self) -> Option<Self> {
        match self {
            Self::Whole(whole) => whole.into_transaction().map(Self::Txn),
            Self::Kv(_)
            | Self::Txn(_)
            | Self::Prepare(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Script(_)
            | Self::Call(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Mailed(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => Some(self),
        }
    }

    /// Whether it reads and changes keys alone, and what it does shows in
    /// itself: neither the graph, nor what is installed, prepared or awaited,
    /// and it tells nothing.
    #[must_use]
    pub fn is_of_keys(&self) -> bool {
        self.of_keys().is_some()
    }

    /// Whether it is [of keys alone](Self::is_of_keys) and gives none of them
    /// a value or a lifetime: it reads, removes, or both, so that what the
    /// keys take only shrinks.
    #[must_use]
    pub fn only_removes(&self) -> bool {
        match self.keyed() {
            Some(OfKeys::Writes(batch)) => batch.only_removes(),
            Some(OfKeys::Txn(transaction)) => {
                transaction.tells().is_none() && transaction.writes().only_removes()
            }
            Some(OfKeys::Script(script)) => script.ops().iter().all(Op::only_removes),
            None => false,
        }
    }

    /// What it reads and changes, if that is [keys alone](Self::is_of_keys).
    pub(crate) fn of_keys(&self) -> Option<OfKeys<'_>> {
        match self.keyed() {
            // What it tells comes in the order of the log.
            Some(OfKeys::Txn(transaction)) if transaction.tells().is_some() => None,
            keyed => keyed,
        }
    }

    /// What it reads and changes of keys, if it changes nothing else: it may
    /// tell something.
    pub(crate) const fn keyed(&self) -> Option<OfKeys<'_>> {
        match self {
            Self::Kv(batch) => Some(OfKeys::Writes(batch)),
            Self::Txn(transaction) => Some(OfKeys::Txn(transaction)),
            Self::Script(script) => Some(OfKeys::Script(script)),
            Self::Prepare(_)
            | Self::Whole(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Call(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Mailed(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => None,
        }
    }

    /// The space whose shard decides the transaction that it prepares a
    /// part of on the shard of `space` that holds the keys in `held`:
    /// `None` if it prepares none, or this shard decides it itself.
    #[must_use]
    pub fn decided_elsewhere(&self, space: SpaceId, held: &Spans) -> Option<SpaceId> {
        if let Self::Prepare(prepare) = self {
            prepare.primary().elsewhere(space, held)
        } else if let Self::Ahead(ahead) = self {
            ahead.decided_elsewhere(space, held)
        } else {
            None
        }
    }

    /// The call of an app it makes, on this shard alone or across several.
    #[must_use]
    pub fn call(&self) -> Option<&Call> {
        if let Self::Call(call) = self {
            Some(call)
        } else if let Self::Ahead(ahead) = self {
            Some(ahead.call())
        } else {
            None
        }
    }

    /// Whether it runs a program that may draw random values: whoever orders it
    /// says what those are made of ([`KvStateOn::apply_tried`]). What a script of
    /// Lua draws is no secret, and made of its call.
    ///
    /// [`KvStateOn::apply_tried`]: crate::KvStateOn::apply_tried
    #[must_use]
    pub fn may_draw(&self) -> bool {
        match self {
            Self::Call(call) => call.language() != Language::Lua,
            Self::Install(_) | Self::Outcalled(_) | Self::Mailed(_) => true,
            // Each shard finds its part alone, and none knows what the others
            // were told to draw from.
            Self::Ahead(_)
            | Self::Kv(_)
            | Self::Txn(_)
            | Self::Prepare(_)
            | Self::Whole(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Script(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => false,
        }
    }

    /// What has the shard do in `area` what the command does to the
    /// area's keys or its apps; `None` for one that does more: a change
    /// to the graph, a part of a transaction across shards, a call that names
    /// what it runs by its digest.
    ///
    /// A [transaction whole](crate::Whole) goes as a [`Command::Txn`]: the
    /// shard keeps no decision of it, which would be of no key space.
    #[must_use]
    pub fn under(self, area: &Prefix) -> Option<Self> {
        match self.undecided()? {
            Self::Kv(batch) => Some(Self::Kv(batch.under(area))),
            Self::Txn(transaction) => Some(Self::Txn(transaction.under(area)?)),
            Self::Script(script) => Some(Self::Script(script.under(area))),
            Self::Call(call) if call.app_name().is_some() && call.place().is_none() => {
                Some(Self::Call(call.within(area.clone())))
            }
            Self::Install(install) if !matches!(install, Install::Within { .. }) => {
                Some(Self::Install(Install::Within {
                    area: area.clone(),
                    install: Box::new(install),
                }))
            }
            Self::Mailed(mailed) => Some(Self::Mailed(mailed.under(area))),
            Self::Prepare(_)
            | Self::Whole(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Call(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => None,
        }
    }

    /// The area of the shard whose apps it calls or changes, if it does not
    /// the shard's own.
    #[must_use]
    pub fn place(&self) -> Option<&Prefix> {
        if let Self::Install(Install::Within { area, .. }) = self {
            Some(area)
        } else {
            self.call().and_then(Call::place)
        }
    }

    /// What it tells at once if it commits, as a transaction on this shard
    /// alone: `None` for a step of one across shards too, which tells only as
    /// that is decided.
    #[must_use]
    pub fn tells(&self) -> Option<&Telling> {
        match self {
            Self::Txn(transaction) => transaction.tells(),
            Self::Whole(whole) => whole.prepare().transaction().tells(),
            Self::Kv(_)
            | Self::Prepare(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Script(_)
            | Self::Call(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Mailed(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => None,
        }
    }

    /// Whether proposing the command again, when it is not known whether
    /// it applied, changes nothing more: a step of a protocol that names
    /// the transaction or the passage it is of finds itself taken. Any
    /// other command may undo, or do twice, what was written since.
    #[must_use]
    pub const fn is_repeatable(&self) -> bool {
        match self {
            Self::Prepare(_)
            | Self::Whole(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Outcalled(_)
            | Self::Mailed(_)
            | Self::Hand(_)
            | Self::Tick => true,
            Self::Kv(_)
            | Self::Txn(_)
            | Self::Script(_)
            | Self::Call(_)
            | Self::Install(_)
            | Self::Graph(_) => false,
        }
    }

    /// Whether everything the command reads or writes is in `held` of
    /// `space`, so a state that holds only `held` can apply it. A
    /// decision touches no key: the shard that prepared the transaction
    /// decides it, and neither does collecting, nor installing: every
    /// shard of a space installs its apps alike.
    #[must_use]
    pub fn fits(&self, space: SpaceId, held: &Spans) -> bool {
        match self {
            Self::Kv(batch) => batch.fits(held),
            Self::Txn(transaction) => transaction.fits(held),
            Self::Prepare(prepare) => prepare.fits(space, held),
            Self::Whole(whole) => whole.fits(space, held),
            Self::Ahead(ahead) => ahead.fits(space, held),
            Self::Script(script) => script.fits(held),
            Self::Call(call) => call.fits(held),
            // An answer runs on the shard that awaits it, which holds the
            // keys its handler declares: a split leaves the outcall with
            // the half that holds the first of them.
            Self::Decide(_)
            | Self::Collect(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Tick => true,
            // A partition is the slot of the same number: the shard that
            // holds the first key of the slot's begin in holds it.
            Self::Graph(change) => change.vgps().all(|vgp| holds_partition(held, vgp)),
            Self::Hand(step) => step.fits(held),
            Self::Mailed(mailed) => held.contains(mailed.home()),
        }
    }

    /// The moment on another shard's clock of what led to it, when it
    /// tells: a leader stamps it to follow that ([`Deadline::following`]).
    #[must_use]
    pub fn follows(&self) -> Option<Deadline> {
        let delivery = match self {
            Self::Call(call) => call.delivery(),
            // It commits after it was prepared, on every shard.
            Self::Prepare(prepare) => prepare.part().delivers(),
            Self::Whole(whole) => whole.prepare().part().delivers(),
            Self::Kv(_)
            | Self::Txn(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Script(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Mailed(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => None,
        };
        delivery.map(Delivery::sent)
    }

    /// The keys it acts on, from the first to the last, where they say
    /// where it falls among the shard's keys: those of a write batch or a
    /// script. A transaction or a step of one across shards tells none.
    #[must_use]
    pub fn reach(&self) -> Option<Reach<'_>> {
        match self {
            Self::Kv(batch) => batch.reach(),
            Self::Script(script) => Reach::of(script.keys()),
            Self::Call(call) => call.reach(),
            Self::Txn(_)
            | Self::Prepare(_)
            | Self::Whole(_)
            | Self::Ahead(_)
            | Self::Decide(_)
            | Self::Collect(_)
            | Self::Install(_)
            | Self::Outcalled(_)
            | Self::Mailed(_)
            | Self::Graph(_)
            | Self::Hand(_)
            | Self::Tick => None,
        }
    }

    /// Encodes the command as `version u8 | kind u8 | body`: kind 1 is a
    /// write batch, as [`WriteBatch`] encodes it, kind 2 a transaction,
    /// its reads and then its writes, kind 3 a [`Prepare`], kind 4 a
    /// [`Decide`], kind 5 a step of [`Collect`], kind 6 a [`Script`],
    /// kind 7 a [`Call`], kind 8 an [`Install`], kind 9 an
    /// [`Outcalled`], kind 10 a graph [`Change`], kind 11, with no body, a
    /// [`Command::Tick`], kind 12 a step of a handover, a [`Hand`],
    /// kind 13 an [`Ahead`], kind 14 a [`Whole`], and kind 15 a
    /// [`Mailed`].
    ///
    /// # Errors
    ///
    /// [`Error::EmptyBatch`] when a write batch writes nothing, or a
    /// transaction or a script does nothing, and [`Error::BatchTooLarge`]
    /// when the payload does not fit one record, as a vertex given more
    /// labels than a `u32` counts.
    pub fn encode(self) -> Result<Encoded> {
        Self::encoding(self, Written::Something)
    }

    /// A write batch that changes nothing, encoded: what a write on the
    /// fast path carries that only names the writes its gateway gave up
    /// on, so that none of them applies after it. [`Command::encode`]
    /// refuses an empty batch, which no client means to write.
    ///
    /// # Errors
    ///
    /// None in practice: an empty batch fits a record.
    pub fn nothing() -> Result<Encoded> {
        Self::encoding(Self::Kv(WriteBatch::new()), Written::Nothing)
    }

    fn encoding(self, writes: Written) -> Result<Encoded> {
        let mut payload = vec![VERSION, self.kind().tag()];
        match &self {
            Self::Kv(batch) => {
                let batch = match writes {
                    Written::Something => written(batch)?,
                    Written::Nothing => batch,
                };
                batch.encode(&mut payload)?;
            }
            Self::Txn(transaction) => {
                if transaction.is_empty() {
                    return Err(Error::EmptyBatch);
                }
                transaction.encode(&mut payload)?;
            }
            Self::Prepare(prepare) => {
                prepare.encode(&mut payload)?;
            }
            Self::Whole(whole) => {
                whole.encode(&mut payload)?;
            }
            Self::Ahead(ahead) => {
                ahead.encode(&mut payload)?;
            }
            Self::Decide(decide) => {
                decide.encode(&mut payload)?;
            }
            Self::Collect(step) => {
                step.encode(&mut payload);
            }
            Self::Script(script) => {
                if script.is_empty() {
                    return Err(Error::EmptyBatch);
                }
                script.encode(&mut payload)?;
            }
            Self::Call(call) => {
                call.encode(&mut payload)?;
            }
            Self::Install(install) => {
                install.encode(&mut payload)?;
            }
            Self::Outcalled(outcalled) => {
                outcalled.encode(&mut payload)?;
            }
            Self::Mailed(mailed) => {
                mailed.encode(&mut payload)?;
            }
            Self::Graph(change) => {
                change
                    .encode(&mut payload)
                    .map_err(|_| Error::BatchTooLarge)?;
            }
            Self::Hand(step) => {
                step.encode(&mut payload)?;
            }
            Self::Tick => {}
        }
        if payload.len() > oleaph_wal::MAX_PAYLOAD_LEN {
            return Err(Error::BatchTooLarge);
        }
        Ok(Encoded {
            command: self,
            payload,
        })
    }

    /// Whether `payload` begins as that of a [`Command::Mailed`] does.
    #[must_use]
    pub fn says_mailed(payload: &[u8]) -> bool {
        payload.starts_with(&[VERSION, Kind::Mailed.tag()])
    }

    /// Decodes a payload written by [`Command::encode`], where commands are
    /// done by `level`.
    ///
    /// # Errors
    ///
    /// When `payload` is truncated, has bytes left over, or names a kind,
    /// operation or bound this build does not know, or is of a form that a
    /// later level brought.
    pub fn decode(level: Level, payload: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(payload);
        let version = reader.read()?;
        let brought = Level::new(u32::from(version)).ok_or(DecodeError::Version(version))?;
        if brought > level {
            return Err(DecodeError::Level(brought.get()));
        }
        let command = match Kind::read(&mut reader)? {
            Kind::Kv => Self::Kv(WriteBatch::decode(&mut reader)?),
            Kind::Txn => Self::Txn(Transaction::decode(&mut reader)?),
            Kind::Prepare => Self::Prepare(Prepare::decode(&mut reader)?),
            Kind::Decide => Self::Decide(Decide::decode(&mut reader)?),
            Kind::Collect => Self::Collect(Collect::decode(&mut reader)?),
            Kind::Script => Self::Script(Script::decode(&mut reader)?),
            Kind::Call => Self::Call(Call::decode(&mut reader)?),
            Kind::Install => Self::Install(Install::decode(&mut reader)?),
            Kind::Outcalled => Self::Outcalled(Outcalled::decode(&mut reader)?),
            Kind::Graph => Self::Graph(Change::decode(&mut reader)?),
            Kind::Mailed => Self::Mailed(Mailed::decode(&mut reader)?),
            Kind::Tick => Self::Tick,
            Kind::Ahead => Self::Ahead(Box::new(Ahead::decode(&mut reader)?)),
            Kind::Whole => Self::Whole(Whole::decode(&mut reader)?),
            Kind::Hand => Self::Hand(Hand::decode(&mut reader)?),
        };
        reader.finish()?;
        Ok(command)
    }
}

/// What a write batch an encoding takes may write.
#[derive(Debug, Clone, Copy)]
enum Written {
    /// Something, as every command a client sends.
    Something,
    /// Nothing at all: [`Command::nothing`].
    Nothing,
}

/// `batch`, if it writes something.
const fn written(batch: &WriteBatch) -> Result<&WriteBatch> {
    if batch.is_empty() {
        return Err(Error::EmptyBatch);
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use proptest::prelude::*;

    use std::collections::BTreeSet;
    use std::ops::Bound;

    use oleaph_codec::Reader;

    use super::{Command, Encoded, Kind};
    use crate::across::{Deadline, Moments, Primary, TxnId};
    use crate::command::script::{Script, Watch};
    use crate::command::two_phase::{Collect, Decide, Decision, Part, Prepare, Whole};
    use crate::command::txn::{KeyRange, KvOp, ReadSet, Transaction, WriteBatch};
    use crate::error::Error;
    use crate::lifetime::Ends;
    use crate::span::SpaceId;
    use crate::telling::Telling;
    use crate::version::Version;
    use oleaph_codec::DecodeError;
    use oleaph_levels::Level;

    #[test]
    fn each_kind_has_a_tag_and_a_name_of_its_own() {
        let tags: BTreeSet<_> = Kind::ALL.map(Kind::tag).into();
        assert_eq!(tags.len(), Kind::ALL.len());
        let names: BTreeSet<_> = Kind::ALL.map(|kind| kind.to_string()).into();
        assert_eq!(names.len(), Kind::ALL.len());
        for kind in Kind::ALL {
            let read = Kind::read(&mut Reader::new(&[kind.tag()]));
            assert_eq!(read, Ok(kind));
        }
        assert!(Kind::read(&mut Reader::new(&[0])).is_err());
    }

    #[test]
    fn a_command_of_keys_changes_nothing_else() {
        assert!(Command::Kv(WriteBatch::new()).is_of_keys());
        assert!(Command::Script(Script::new()).is_of_keys());
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        let decide = Decide::new(
            TxnId::new(1),
            primary,
            Deadline::from_millis(1),
            Decision::Abort,
        );
        assert!(!Command::Decide(decide).is_of_keys());
    }

    #[test]
    fn only_removes_what_sets_no_key() {
        let removes = WriteBatch::new().delete("a");
        let sets = removes.clone().put("b", "v");
        for (batch, wanted) in [(removes, true), (sets, false)] {
            let reads = ReadSet::new(BTreeSet::from([b"c".to_vec()]), vec![]);
            let transaction = Transaction::new(Version::new(1), reads, batch.clone());
            assert_eq!(Command::Kv(batch).only_removes(), wanted);
            assert_eq!(Command::Txn(transaction).only_removes(), wanted);
        }
        assert!(!Command::Tick.only_removes(), "of no key");
    }

    #[test]
    fn only_a_command_that_finds_itself_taken_is_repeated() {
        assert!(Command::Tick.is_repeatable());
        assert!(!Command::Kv(WriteBatch::new()).is_repeatable(), "a write");
    }

    fn bytes() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(any::<u8>(), 0..16)
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            Just(Bound::Unbounded),
            bytes().prop_map(Bound::Included),
            bytes().prop_map(Bound::Excluded),
        ]
    }

    fn decision() -> impl Strategy<Value = Decision> {
        let moment = || any::<u64>().prop_map(Deadline::from_millis);
        prop_oneof![
            (moment(), moment())
                .prop_map(|(first, end)| { Decision::Commit(Moments::since(first).until(end)) }),
            moment().prop_map(Decision::Committed),
            Just(Decision::Abort),
        ]
    }

    fn transaction() -> impl Strategy<Value = Transaction> {
        let range = (bound(), bound()).prop_map(|(start, end)| {
            KeyRange::new(
                start.as_ref().map(Vec::as_slice),
                end.as_ref().map(Vec::as_slice),
            )
        });
        (
            any::<u64>(),
            proptest::collection::btree_set(bytes(), 0..4),
            proptest::collection::vec(range, 0..4),
            proptest::collection::vec(op(), 1..4),
            proptest::option::of((bytes(), bytes())),
        )
            .prop_map(|(read_at, keys, ranges, ops, told)| {
                let reads = ReadSet::new(keys, ranges);
                let transaction = Transaction::new(Version::new(read_at), reads, batch(ops));
                transaction.telling(told.and_then(|(home, message)| Telling::new(home, message)))
            })
    }

    fn batch(ops: Vec<KvOp>) -> WriteBatch {
        ops.into_iter()
            .fold(WriteBatch::new(), |batch, op| match op {
                KvOp::Put { key, value, ends } => batch.put_for(key, value, ends),
                KvOp::Delete { key } => batch.delete(key),
            })
    }

    fn op() -> impl Strategy<Value = KvOp> {
        prop_oneof![
            (bytes(), bytes(), ends()).prop_map(|(key, value, ends)| KvOp::Put {
                key,
                value,
                ends
            }),
            bytes().prop_map(|key| KvOp::Delete { key }),
        ]
    }

    fn ends() -> impl Strategy<Value = Ends> {
        prop_oneof![
            Just(Ends::Never),
            any::<u64>().prop_map(|at| Ends::At(Deadline::from_nanos(at))),
            any::<u64>().prop_map(|nanos| Ends::After(Duration::from_nanos(nanos))),
        ]
    }

    #[test]
    fn nothing_is_an_empty_batch_that_decodes_back() {
        let nothing = Command::nothing().unwrap();
        assert_eq!(nothing.command(), &Command::Kv(WriteBatch::new()), "empty");
        let decoded = Encoded::decode(Level::FIRST, nothing.payload().to_vec()).unwrap();
        assert_eq!(decoded, nothing, "round trip");
    }

    #[test]
    fn empty_batches_are_rejected() {
        assert!(
            matches!(
                Command::Kv(WriteBatch::new()).encode(),
                Err(Error::EmptyBatch)
            ),
            "empty"
        );
        let nothing = Transaction::new(Version::ZERO, ReadSet::default(), WriteBatch::new());
        assert!(
            matches!(Command::Txn(nothing).encode(), Err(Error::EmptyBatch)),
            "a transaction that does nothing"
        );
        let reads = ReadSet::new(BTreeSet::from([b"k".to_vec()]), Vec::new());
        let checks = Command::Txn(Transaction::new(Version::ZERO, reads, WriteBatch::new()));
        let encoded = checks.clone().encode().unwrap();
        let decoded = Encoded::decode(Level::FIRST, encoded.payload().to_vec()).unwrap();
        assert_eq!(decoded.command(), &checks, "one that only checks a read");
        assert!(
            matches!(
                Command::Script(Script::new()).encode(),
                Err(Error::EmptyBatch)
            ),
            "a script that does nothing"
        );
        let watch = Watch::new(Version::new(1), [b"gems".to_vec()]);
        let watches = Command::Script(Script::new().watching(watch))
            .encode()
            .unwrap();
        let reread = Encoded::decode(Level::FIRST, watches.payload().to_vec()).unwrap();
        assert_eq!(reread, watches, "a script that only watches");
    }

    #[test]
    fn transactions_encode_their_reads() {
        let reads = ReadSet::new(
            BTreeSet::from([b"k".to_vec()]),
            vec![KeyRange::new(Bound::Included(b"a"), Bound::Excluded(b"b"))],
        );
        let transaction = Transaction::new(Version::new(7), reads, WriteBatch::new().delete("k"));
        let payload = Command::Txn(transaction)
            .encode()
            .unwrap()
            .payload()
            .to_vec();
        assert_eq!(
            payload,
            [
                &[1, 2][..],
                &7_u64.to_le_bytes(),
                &[1, 0, 0, 0, 1, 0, 0, 0, b'k'],
                &[1, 0, 0, 0, 1, 1, 0, 0, 0, b'a', 2, 1, 0, 0, 0, b'b'],
                &[1, 0, 0, 0, 2, 1, 0, 0, 0, b'k'],
                &[0],
            ]
            .concat(),
            "layout"
        );
        let mut bad = payload;
        bad[23] = 0xFF;
        assert_eq!(
            Command::decode(Level::FIRST, &bad),
            Err(DecodeError::Tag(0xFF)),
            "bound"
        );
    }

    #[test]
    fn unknown_versions_kinds_and_ops_are_rejected() {
        let payload = Command::Kv(WriteBatch::new().delete("k"))
            .encode()
            .unwrap()
            .payload()
            .to_vec();
        for (at, error) in [
            (0, DecodeError::Level(0xFF)),
            (1, DecodeError::Tag(0xFF)),
            (6, DecodeError::Tag(0xFF)),
        ] {
            let mut bad = payload.clone();
            bad[at] = 0xFF;
            assert_eq!(Command::decode(Level::FIRST, &bad), Err(error), "byte {at}");
        }
        let mut none = payload.clone();
        none[0] = 0;
        assert_eq!(
            Command::decode(Level::FIRST, &none),
            Err(DecodeError::Version(0)),
            "no level"
        );
        assert_eq!(
            Command::decode(Level::FIRST, &payload[..payload.len() - 1]),
            Err(DecodeError::Truncated),
            "short"
        );
    }

    #[test]
    fn a_batch_may_fill_a_whole_record() {
        // version, kind, count, op tag, key length, "k", lifetime, value
        // length
        let overhead = 1 + 1 + 4 + 1 + 4 + 1 + 1 + 4;
        let value = vec![0; oleaph_wal::MAX_PAYLOAD_LEN - overhead];
        let encoded = Command::Kv(WriteBatch::new().put("k", value))
            .encode()
            .unwrap();
        assert_eq!(
            encoded.payload().len(),
            oleaph_wal::MAX_PAYLOAD_LEN,
            "exactly full"
        );
    }

    #[test]
    fn oversized_batches_are_rejected() {
        let value = vec![0; oleaph_wal::MAX_PAYLOAD_LEN - 15];
        assert!(
            matches!(
                Command::Kv(WriteBatch::new().put("k", value)).encode(),
                Err(Error::BatchTooLarge)
            ),
            "too large"
        );
    }

    #[test]
    fn a_graph_change_roundtrips_and_fits_where_its_slots_begin() {
        use lara_graph::EdgeLabel;
        use oleaph_graph::{Change, Ends, GlobalVertexId, Place, Vgp};

        use crate::group::beside;
        use crate::span::{End, Span, Spans};

        let vertex = |vgp: u64| GlobalVertexId::from_bits(vgp << 32).unwrap();
        let edge = Command::Graph(Change::AddEdge(Ends::new(
            vertex(1),
            EdgeLabel::new(3),
            vertex(9000),
        )));
        let encoded = edge.clone().encode().unwrap();
        assert_eq!(
            Command::decode(Level::FIRST, encoded.payload()),
            Ok(edge.clone())
        );
        let middle = beside(Vgp::new(8192)).to_vec();
        let left = Span::new("", End::Before(middle.clone())).unwrap();
        let right = Span::new(middle, End::Unbounded).unwrap();
        assert!(
            edge.fits(SpaceId::DEFAULT, &Spans::from(Span::FULL)),
            "whole"
        );
        assert!(
            !edge.fits(SpaceId::DEFAULT, &Spans::from(&left)),
            "an end on the right"
        );
        assert!(
            !edge.fits(SpaceId::DEFAULT, &Spans::from(&right)),
            "an end on the left"
        );
        let past = Command::Graph(Change::AddNode {
            vgp: Vgp::PAST,
            labels: Vec::new(),
        });
        assert!(
            !past.fits(SpaceId::DEFAULT, &Spans::from(Span::FULL)),
            "no partition"
        );
        let placed = |near: u32, otherwise| {
            let place = Place::near([Vgp::new(near)], Vgp::new(otherwise));
            let labels = Vec::new();
            let command = Command::Graph(Change::PlaceNode { place, labels });
            command.fits(SpaceId::DEFAULT, &Spans::from(&left))
        };
        assert!(placed(1, 2), "wherever it goes");
        assert!(!placed(9000, 2), "beside a neighbor on the right");
        assert!(!placed(1, 9000), "or anywhere there");
    }

    #[test]
    fn a_tick_fits_anywhere_and_has_no_body() {
        let encoded = Command::Tick.encode().unwrap();
        assert_eq!(encoded.payload(), [super::VERSION, Kind::Tick.tag()]);
        assert_eq!(
            Command::decode(Level::FIRST, encoded.payload()),
            Ok(Command::Tick)
        );
        let one = crate::Span::new("a", crate::End::Before(b"b".to_vec())).unwrap();
        assert!(Command::Tick.fits(SpaceId::DEFAULT, &crate::Spans::from(one)));
        assert!(Command::Tick.reach().is_none(), "no key");
    }

    proptest! {
        #[test]
        fn roundtrip(ops in proptest::collection::vec(op(), 1..8)) {
            let command = Command::Kv(batch(ops));
            let encoded = command.clone().encode().unwrap();
            prop_assert_eq!(Command::decode(Level::FIRST, encoded.payload()), Ok(command));
            prop_assert_eq!(Encoded::decode(Level::FIRST, encoded.payload().to_vec()), Ok(encoded));
        }

        #[test]
        fn transactions_roundtrip(transaction in transaction()) {
            let command = Command::Txn(transaction);
            let encoded = command.clone().encode().unwrap();
            prop_assert_eq!(Command::decode(Level::FIRST, encoded.payload()), Ok(command));
        }

        #[test]
        fn both_phases_roundtrip(
            id in any::<u128>(),
            space in any::<u32>(),
            key in bytes(),
            transaction in transaction(),
            deadline in any::<u64>(),
            decision in decision(),
        ) {
            let primary = Primary::new(SpaceId::new(space), key.clone());
            for command in [
                Command::Prepare(Prepare::alone(TxnId::new(id), primary.clone(), Deadline::from_millis(deadline), Part::new(SpaceId::new(space), transaction.clone())).unwrap()),
                Command::Whole(Whole::new(TxnId::new(id), primary.clone(), Deadline::from_millis(deadline), Part::new(SpaceId::new(space), transaction)).unwrap().unwrap()),
                Command::Decide(Decide::new(TxnId::new(id), primary, Deadline::from_millis(deadline), decision)),
                Command::Collect(Collect::Fence(Deadline::from_millis(deadline))),
                Command::Collect(Collect::Forget(Deadline::from_millis(deadline))),
                Command::Script(Script::new().get(key.clone()).add(key.clone(), 1)),
                Command::Script(
                    Script::new()
                        .add(key.clone(), 1)
                        .watching(Watch::new(Version::new(deadline), [key, b"w".to_vec()])),
                ),
            ] {
                let encoded = command.clone().encode().unwrap();
                prop_assert_eq!(Command::decode(Level::FIRST, encoded.payload()), Ok(command));
            }
        }

        #[test]
        fn arbitrary_payloads_never_panic(payload in proptest::collection::vec(any::<u8>(), 0..64)) {
            drop(Command::decode(Level::FIRST, &payload));
        }
    }
}
