//! A key space inside another: what it is to a shard that all of one's keys
//! start with the same bytes.
//!
//! Whoever is given such an area knows its keys without the prefix. A
//! [`Prefix`] puts it on what they ask of the shard, and takes it off what
//! the shard answers, so that the area looks like a shard of its own.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::Command;
use crate::command::script::{Edit, Member, Members, Op, Scored, Scores, Script, Watch};
use crate::command::txn::{KeyRange, KvOp, ReadSet, Transaction, WriteBatch};
use crate::error::{Error, Result};
use crate::lifetime::Parcel;
use crate::outcome::{Abort, Failure, Outcome, Stale};
use crate::span::{End, Span};

/// The tag of no area.
const NOWHERE: u8 = 0;
/// The tag of an area.
const SOMEWHERE: u8 = 1;

/// What every key of a key space starts with in the shard that holds it.
///
/// ```
/// use oleaph_storage::{Prefix, Span};
///
/// let shop = Prefix::new("shop/");
/// assert_eq!(shop.key(b"apple"), b"shop/apple");
/// assert_eq!(shop.strip(b"shop/apple"), Some(&b"apple"[..]));
/// assert_eq!(shop.strip(b"game/apple"), None);
/// let whole = shop.span(&Span::FULL).unwrap();
/// assert!(whole.contains(b"shop/apple") && !whole.contains(b"shop0"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prefix(Vec<u8>);

impl Prefix {
    /// The area of the keys that start with `prefix`.
    #[must_use]
    pub fn new(prefix: impl Into<Vec<u8>>) -> Self {
        Self(prefix.into())
    }

    /// The key the shard holds the area's `key` under.
    #[must_use]
    pub fn key(&self, key: &[u8]) -> Vec<u8> {
        [self.0.as_slice(), key].concat()
    }

    /// The area's key that the shard holds under `key`, if that is one.
    #[must_use]
    pub fn strip<'key>(&self, key: &'key [u8]) -> Option<&'key [u8]> {
        key.strip_prefix(self.0.as_slice())
    }

    /// Appends `0` for no area, or `1 | prefix` for `area`, length prefixed.
    ///
    /// # Errors
    ///
    /// When the prefix is longer than a `u32` counts.
    pub fn put(area: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        match area {
            None => out.push(NOWHERE),
            Some(area) => {
                out.push(SOMEWHERE);
                put_bytes(out, &area.0).map_err(Error::too_large)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Prefix::put`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end too soon, or the tag is neither.
    pub fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NOWHERE => Ok(None),
            SOMEWHERE => Ok(Some(Self::new(reader.bytes()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// The keys of the shard that hold the area's in `span`. There is
    /// always such a span: the prefix keeps the order of the keys.
    #[must_use]
    pub fn span(&self, span: &Span) -> Option<Span> {
        let end = match span.end() {
            End::Before(end) => End::Before(self.key(end)),
            End::Unbounded => End::past_prefix(&self.0),
        };
        Span::new(self.key(span.start()), end)
    }

    /// What has the shard do in the area what `command` does to the
    /// area's keys or its apps; `None` for one that does more: a change
    /// to the graph, a part of a transaction across shards, a call that names
    /// what it runs by its digest.
    ///
    /// A [transaction whole](crate::Whole) goes as a [`Command::Txn`]: the
    /// shard keeps no decision of it, which would be of no key space.
    #[must_use]
    pub fn command(&self, command: Command) -> Option<Command> {
        match command.undecided()? {
            Command::Kv(batch) => Some(Command::Kv(self.batch(batch))),
            Command::Txn(transaction) => Some(Command::Txn(self.transaction(transaction)?)),
            Command::Script(script) => Some(Command::Script(self.script(&script))),
            Command::Call(call) if call.app_name().is_some() && call.place().is_none() => {
                Some(Command::Call(call.within(self.clone())))
            }
            Command::Install(install) if install.place().is_none() => {
                Some(Command::Install(install.within(self.clone())))
            }
            Command::Prepare(_)
            | Command::Whole(_)
            | Command::Ahead(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Graph(_)
            | Command::Hand(_)
            | Command::Tick => None,
        }
    }

    /// `outcome`, naming the area's keys as the area does; `None` when it
    /// names a key of another.
    #[must_use]
    pub fn outcome(&self, outcome: Outcome) -> Option<Outcome> {
        match outcome {
            Outcome::Aborted(abort) => self.abort(abort).map(Outcome::Aborted),
            Outcome::Committed(_)
            | Outcome::Prepared(_)
            | Outcome::Decided(_)
            | Outcome::Ran { .. }
            | Outcome::Called { .. }
            | Outcome::Graphed { .. } => Some(outcome),
        }
    }

    /// `abort`, as [`Prefix::outcome`] names it.
    #[must_use]
    pub fn abort(&self, mut abort: Abort) -> Option<Abort> {
        let key = match &mut abort {
            Abort::Conflict { key, .. }
            | Abort::Locked { key, .. }
            | Abort::Expiring(key)
            | Abort::Undeclared(key)
            | Abort::Watched(Stale::Written { key, .. })
            | Abort::Failed(
                Failure::NotInteger(key)
                | Failure::Overflow(key)
                | Failure::OutOfBounds(key)
                | Failure::Taken(key)
                | Failure::NotANumber(key),
            ) => key,
            Abort::RolledBack(_)
            | Abort::Fenced(_)
            | Abort::Held { .. }
            | Abort::Unreadable(_)
            | Abort::Unlisted(_)
            | Abort::Unfounded(_)
            | Abort::Withheld
            | Abort::Watched(Stale::Unreadable(_))
            | Abort::Unscripted
            | Abort::Uninterpreted
            | Abort::Misdigested
            | Abort::Uninstalled
            | Abort::Guarded
            | Abort::Unanswerable
            | Abort::Unawaited
            | Abort::Ungranted
            | Abort::Ungraphed
            | Abort::Redrawn
            | Abort::Reinstalled
            | Abort::Expired
            | Abort::Early
            | Abort::Full
            | Abort::Exhausted
            | Abort::Unrecalled
            | Abort::Delivered
            | Abort::Unheard(_)
            | Abort::Skewed(_)
            | Abort::Crowded
            | Abort::Starting
            | Abort::Unstarted(_)
            | Abort::Overcalled
            | Abort::Graph(_)
            | Abort::Unhanded(_)
            | Abort::Barred(_) => return Some(abort),
        };
        *key = self.strip(key)?.to_vec();
        Some(abort)
    }

    /// `parcel`, with the area's keys as the area knows them; `None` when
    /// it holds a key of another.
    #[must_use]
    pub fn parcel(&self, parcel: Parcel) -> Option<Parcel> {
        let entries = parcel
            .into_stored()
            .map(|(key, stored)| Some((self.strip(&key)?.to_vec(), stored)));
        Parcel::of(entries.collect::<Option<_>>()?)
    }

    fn batch(&self, batch: WriteBatch) -> WriteBatch {
        batch
            .into_ops()
            .fold(WriteBatch::new(), |batch, op| match op {
                KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => batch.put_for(self.key(&key), value, lifetime),
                KvOp::Delete { key } => batch.delete(self.key(&key)),
            })
    }

    fn transaction(&self, transaction: Transaction) -> Option<Transaction> {
        let read = transaction.reads();
        let keys = read.keys().iter().map(|key| self.key(key)).collect();
        // A range that holds no key says nothing, and needs no check.
        let ranges = read
            .ranges()
            .iter()
            .filter_map(|range| Span::between(range.start(), range.end()))
            .map(|range| {
                let range = self.span(&range)?;
                let start = std::ops::Bound::Included(range.start());
                Some(KeyRange::new(start, range.end().bound()))
            })
            .collect::<Option<_>>()?;
        let read_at = transaction.read_at();
        let reads = ReadSet::new(keys, ranges);
        let writes = self.batch(transaction.into_writes());
        Some(Transaction::new(read_at, reads, writes))
    }

    fn script(&self, script: &Script) -> Script {
        let ops = script.ops().iter().map(|op| self.op(op));
        let placed = ops.fold(Script::new(), Script::then);
        match script.watch() {
            Some(watch) => {
                let keys = watch.keys().iter().map(|key| self.key(key));
                placed.watching(Watch::new(watch.at(), keys))
            }
            None => placed,
        }
    }

    fn op(&self, op: &Op) -> Op {
        let mut placed = op.clone();
        match &mut placed {
            Op::Get { key }
            | Op::Put { key, .. }
            | Op::Take { key }
            | Op::Add { key, .. }
            | Op::Append { key, .. }
            | Op::Expire { key, .. }
            | Op::Lifetime { key }
            | Op::Reap { key }
            | Op::Refuse { key } => *key = self.key(key),
            Op::Member { member, .. } => *member = self.member(member),
            Op::Score { scored, .. } => *scored = self.scored(scored),
            Op::Clear { members }
            | Op::ExpireMembers { members, .. }
            | Op::Pick { members, .. } => *members = self.members(members),
            Op::List { members, edit } => {
                *members = self.members(members);
                if let Edit::Move { to, .. } = edit {
                    *to = self.members(to);
                }
            }
        }
        placed
    }

    fn members(&self, members: &Members) -> Members {
        Members::new(self.key(members.head()))
    }

    fn member(&self, member: &Member) -> Member {
        self.members(member.members()).member(member.name())
    }

    fn scored(&self, scored: &Scored) -> Scored {
        Scores::new(self.key(scored.members().head())).scored(scored.name())
    }
}
