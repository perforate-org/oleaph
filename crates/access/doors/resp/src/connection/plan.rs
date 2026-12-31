//! How a command that touches keys runs: as reads of their values, or as
//! operations of a script, and what it replies from what they came to.
//! So commands that come in a row can run together, the reads at one
//! version and the operations in one script, in their order.
//!
//! A Redis key holds one kind of value, a string, a hash, a sorted set
//! or a set ([`part`]): a write of a string removes the heads of the
//! others, and a command on one kind refuses a key that holds another.

mod hash;
mod list;
mod sorted;
mod unsorted;

use std::borrow::Cow;
use std::collections::BTreeSet;

use oleaph_shard::ShardId;
use oleaph_storage::{Answer as Said, Deadline, Lifetime, Members, Op, WriteBatch, group};

pub(super) use self::hash::Fielded;
use self::list::Listed;
pub(super) use self::sorted::reply_found;
use self::sorted::{Ranked as RankedShape, Scored};
use self::unsorted::Membered;
pub(super) use self::unsorted::{combined, moving, reply_gathered, stored};
use super::{telling, unexpected};
use crate::command::{
    Answer, Ask, Blocking, Channel, Combine, Command, Control, Ends, Eval, Gathered, Lives, Many,
    Multi, Reading, Renew, Seek, Told, When, Whole,
};
use crate::part;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How many keys tell what a Redis key holds: its string and the heads
/// of its hash, its sorted set and its set ([`part::kinds`]).
use crate::part::KINDS;

/// What an operation that waits to run holds beside its bytes, about.
const EACH: usize = 256;

/// A command that touches keys, planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    how: How,
    shape: Shape,
}

/// A command that runs on its own: it touches no key, or reads the keys a
/// page at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Alone {
    /// About the connection or the server.
    Control(Control),
    /// About the connection's transaction.
    Multi(Multi),
    /// `SCAN`.
    Scan {
        /// Where the scan stands.
        cursor: u64,
        /// The keys to answer, if not all.
        pattern: Option<Pattern>,
        /// The type of keys to answer, if not all.
        kind: Option<Vec<u8>>,
    },
    /// `KEYS`.
    Keys(Pattern),
    /// A read of a value of a kind other than a string.
    Read(Read),
    /// `SINTERSTORE` and its kin: the sets of these names read whole,
    /// combined, and written to the first name, as long as what was read
    /// stands.
    Store(Vec<u8>, Vec<Vec<u8>>, Combine),
    /// `SMOVE`: a member read, then moved from the first set to the
    /// second, as long as what was read stands.
    Move(Vec<u8>, Vec<u8>, Vec<u8>),
    /// About channels.
    Channel(Channel),
    /// About Lua scripts.
    Eval(Eval),
    /// A pop that waits while the lists are empty.
    Blocking(Blocking),
}

/// A command that reads, in a round trip of its own, the value of a name
/// that is not a string, and writes nothing: reads of this kind in a row
/// run at once, each on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Read {
    /// `HGETALL` and its kin: every field of a hash, read as a range.
    Whole(Vec<u8>, Whole),
    /// `ZRANGE` and its kin: a read of the sorted set of a name by rank
    /// or score.
    Ranking(Vec<u8>, Ask, Reading),
    /// `SMEMBERS` and its kin: the sets of these names read whole, and
    /// combined.
    Gather(Vec<Vec<u8>>, Combine, Gathered),
    /// `LINDEX` and `LRANGE`: the values of the list of a name from one
    /// index to another, one or many.
    Index(Vec<u8>, i64, i64, Many),
    /// `LPOS`: where the list of a name holds a value.
    Seek(Vec<u8>, Vec<u8>, Seek),
}

impl Read {
    /// The names it reads.
    pub(super) fn names(&self) -> impl Iterator<Item = &[u8]> {
        let names: &[Vec<u8>] = match self {
            Self::Gather(names, ..) => names,
            Self::Whole(name, _)
            | Self::Ranking(name, ..)
            | Self::Index(name, ..)
            | Self::Seek(name, ..) => std::slice::from_ref(name),
        };
        names.iter().map(Vec::as_slice)
    }
}

/// What a plan does with the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
enum How {
    /// Reads these keys.
    Read(Vec<Vec<u8>>),
    /// Runs these operations.
    Run(Vec<Op>),
}

/// What a command replies, from the values it read or what its
/// operations answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// The value: `GET`.
    Value,
    /// How many keys hold something, read by their kinds: `EXISTS`.
    Count,
    /// Each value: `MGET`.
    Values,
    /// How long the value is: `STRLEN`.
    Length,
    /// The type of the key, read by its kinds: `TYPE`.
    Kind,
    /// `OK`: `MSET`, `HMSET`, and `SET` that answers nothing else.
    Written,
    /// `SET` with a condition or `GET`: from the value before.
    Set(When, Answer),
    /// 1 if it wrote, 0 if not: `SETNX`, `HSETNX`.
    SetNx,
    /// The value before: `GETDEL`.
    Old,
    /// How many keys held something, each removed by a take and a clear:
    /// `DEL`.
    Removed,
    /// The number the first operation answered: `INCRBY`, `APPEND`,
    /// `HINCRBY`.
    Integer,
    /// 1 if any operation gave a new lifetime: `EXPIRE`.
    Renewed,
    /// What the lifetime of whichever kind holds something tells: `TTL`
    /// and the like.
    Lifetime(Told),
    /// The value read first: `GETEX` with a new lifetime.
    First,
    /// How many fields it added: `HSET`.
    Added,
    /// How many fields it removed: `HDEL`.
    Taken,
    /// From a hash's fields, read after its kinds: `HGET` and its kin.
    Fields(Fielded),
    /// From a sorted set's members, read after its kinds: `ZSCORE` and
    /// its kin.
    Scores(Scored),
    /// From what scores were put, added to or taken: `ZADD` and its kin.
    Ranked(RankedShape),
    /// From a set's members, read after its kinds: `SISMEMBER` and its
    /// kin.
    Members(Membered),
    /// The members a pick took, one or many: `SPOP`.
    Popped(Many),
    /// From what a list's edit answered, or its head: `LPUSH` and its
    /// kin.
    Listed(Listed),
}

/// What a reply tells of the values its operations met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tells {
    /// What they were.
    Values,
    /// Whether they were there.
    Presence,
}

impl Shape {
    const fn tells(self) -> Tells {
        match self {
            Self::Count
            | Self::Kind
            | Self::Written
            | Self::Set(_, Answer::Done)
            | Self::SetNx
            | Self::Removed
            | Self::Added
            | Self::Taken => Tells::Presence,
            Self::Value
            | Self::Values
            | Self::Length
            | Self::Set(_, Answer::Old)
            | Self::Old
            | Self::Integer
            | Self::Renewed
            | Self::Lifetime(_)
            | Self::First
            | Self::Fields(_)
            | Self::Scores(_)
            | Self::Ranked(_)
            | Self::Members(_)
            | Self::Popped(_)
            | Self::Listed(_) => Tells::Values,
        }
    }
}

impl Plan {
    /// How `command` runs, or what it is when it runs alone.
    pub(super) fn of(command: Command) -> Result<Self, Alone> {
        let (how, shape) = match command {
            Command::Get(name) | Command::GetEx(name, None) => (read(&[name]), Shape::Value),
            Command::Exists(names) => (read_kinds(&names), Shape::Count),
            Command::MGet(names) => (read(&names), Shape::Values),
            Command::Strlen(name) => (read(&[name]), Shape::Length),
            Command::Type(name) => (read_kinds(&[name]), Shape::Kind),
            Command::Set {
                key,
                value,
                when,
                answer,
                lives,
            } => {
                let shape = if (when, answer, lives) == (When::Always, Answer::Done, LASTING) {
                    Shape::Written
                } else {
                    Shape::Set(when, answer)
                };
                (How::Run(set(&key, value, when, lives)), shape)
            }
            Command::MSet(pairs) => {
                let sets = pairs
                    .into_iter()
                    .flat_map(|(key, value)| set(&key, value, When::Always, LASTING));
                (How::Run(sets.collect()), Shape::Written)
            }
            Command::SetNx(key, value) => (
                How::Run(set(&key, value, When::Absent, LASTING)),
                Shape::SetNx,
            ),
            Command::GetDel(name) => (on_string(&name, |key| Op::Take { key }), Shape::Old),
            Command::Del(names) => (removing(&names), Shape::Removed),
            Command::IncrBy { key, by, within } => (
                on_string(&key, |key| Op::Add { key, by, within }),
                Shape::Integer,
            ),
            Command::Append(key, value) => (
                on_string(&key, |key| Op::Append { key, value }),
                Shape::Integer,
            ),
            Command::Expire { key, ends, when } => (expiring(&key, ends, when), Shape::Renewed),
            Command::Lifetime(key, told) => {
                let lifetimes = part::kinds(&key).map(|key| Op::Lifetime { key });
                (How::Run(lifetimes.into()), Shape::Lifetime(told))
            }
            Command::GetEx(name, Some(ends)) => {
                let key = part::string(&name);
                let get = Op::Get { key: key.clone() };
                let expire = Op::Expire {
                    key,
                    ends,
                    when: Renew::Always,
                };
                let refuse = refusing(&name, part::Kind::String);
                let ops = [get, expire].into_iter().chain(refuse);
                (How::Run(ops.collect()), Shape::First)
            }
            Command::Hash(command) => hash::plan(command)?,
            Command::Sorted(command) => sorted::plan(command)?,
            Command::Unsorted(command) => unsorted::plan(command)?,
            Command::List(command) => list::plan(command)?,
            Command::Control(control) => return Err(Alone::Control(control)),
            Command::Multi(multi) => return Err(Alone::Multi(multi)),
            Command::Channel(channel) => return Err(Alone::Channel(channel)),
            Command::Eval(eval) => return Err(Alone::Eval(eval)),
            Command::Blocking(blocking) => return Err(Alone::Blocking(blocking)),
            Command::Scan {
                cursor,
                pattern,
                kind,
            } => {
                return Err(Alone::Scan {
                    cursor,
                    pattern,
                    kind,
                });
            }
            Command::Keys(pattern) => return Err(Alone::Keys(pattern)),
        };
        Ok(Self { how, shape })
    }

    /// Its operations, reads among them, as a script runs them. Where the
    /// reply only tells whether a key held something, that is all they
    /// answer, however large it was.
    pub(super) fn ops(&self) -> Vec<Op> {
        let ops = match &self.how {
            How::Read(keys) => keys
                .iter()
                .map(|key| Op::Get { key: key.clone() })
                .collect(),
            How::Run(ops) => ops.clone(),
        };
        match self.shape.tells() {
            Tells::Values => ops,
            Tells::Presence => ops.into_iter().map(Op::whether).collect(),
        }
    }

    /// About how many bytes it holds while it waits to run.
    pub(super) fn weight(&self) -> usize {
        let script = super::run::script(self.ops());
        script
            .weight()
            .saturating_add(self.width().saturating_mul(EACH))
    }

    /// The keys it reads or acts on.
    pub(super) fn keys(&self) -> Box<dyn Iterator<Item = &[u8]> + '_> {
        match &self.how {
            How::Read(keys) => Box::new(keys.iter().map(Vec::as_slice)),
            How::Run(ops) => Box::new(ops.iter().map(Op::key)),
        }
    }

    /// The names of the Redis keys it reads, if it writes nothing.
    pub(super) fn read_names(&self) -> BTreeSet<Vec<u8>> {
        let only_reads = match &self.how {
            How::Read(_) => true,
            How::Run(ops) => ops.iter().all(Op::only_reads),
        };
        let keys = self.keys().filter(|_| only_reads);
        keys.filter_map(|key| Some(group::split(key)?.0)).collect()
    }

    /// How many values or answers it takes.
    pub(super) const fn width(&self) -> usize {
        match &self.how {
            How::Read(keys) => keys.len(),
            How::Run(ops) => ops.len(),
        }
    }

    /// The parts its operations come in that each touch one Redis key, so
    /// that each can run on its own when the keys lie on several shards, or
    /// hold too much to be read together.
    pub(super) fn parts(&self) -> Option<Vec<Vec<Op>>> {
        matches!(self.shape, Shape::Removed | Shape::Count | Shape::Kind).then(|| {
            let ops = self.ops();
            ops.chunks(KINDS).map(<[Op]>::to_vec).collect()
        })
    }

    /// What it replies, having read `values`.
    pub(super) fn reply_read(&self, values: Vec<Option<Vec<u8>>>) -> Result<Reply, Refusal> {
        let first = || values.first().cloned().flatten();
        Ok(match self.shape {
            Shape::Value => Reply::value(first()),
            Shape::Count => Reply::count(
                values
                    .chunks(KINDS)
                    .filter(|kinds| kinds.iter().any(Option::is_some))
                    .count(),
            ),
            Shape::Values => Reply::Array(values.into_iter().map(Reply::value).collect()),
            Shape::Length => Reply::count(first().map_or(0, |value| value.len())),
            Shape::Kind => Reply::Status(Cow::Borrowed(
                part::Kind::held(&values).map_or("none", part::Kind::name),
            )),
            Shape::Fields(fielded) => fielded.reply(values)?,
            Shape::Scores(scored) => scored.reply(values)?,
            Shape::Members(membered) => membered.reply(values)?,
            Shape::Listed(Listed::Length) => Listed::length(&values)?,
            Shape::Written
            | Shape::Set(..)
            | Shape::SetNx
            | Shape::Old
            | Shape::Removed
            | Shape::Integer
            | Shape::Renewed
            | Shape::Lifetime(_)
            | Shape::First
            | Shape::Added
            | Shape::Taken
            | Shape::Ranked(_)
            | Shape::Popped(_)
            | Shape::Listed(_) => return Err(unexpected(None)),
        })
    }

    /// What it replies, its operations having answered `answers`.
    pub(super) fn reply_ran(&self, answers: &[Said]) -> Result<Reply, Refusal> {
        let first = answers.first();
        let old = || value_of(first);
        Ok(match self.shape {
            Shape::Value
            | Shape::Count
            | Shape::Values
            | Shape::Length
            | Shape::Kind
            | Shape::Fields(_)
            | Shape::Scores(_)
            | Shape::Members(_)
            | Shape::Listed(Listed::Length) => self.reply_read(values_of(answers)?)?,
            Shape::Ranked(ranked) => ranked.reply(answers)?,
            Shape::Popped(count) => unsorted::reply_popped(count, answers)?,
            Shape::Listed(listed) => listed.reply_ran(answers)?,
            Shape::Written => Reply::OK,
            Shape::Set(when, Answer::Done) if when.admits(old()?.as_deref()) => Reply::OK,
            Shape::Set(_, Answer::Done) => Reply::Nil,
            Shape::Set(_, Answer::Old) | Shape::Old | Shape::First => Reply::value(old()?),
            Shape::SetNx => Reply::Integer(old()?.map_or(1, |_| 0)),
            Shape::Removed => Reply::count(
                answers
                    .chunks(KINDS)
                    .filter(|both| both.iter().any(held))
                    .count(),
            ),
            Shape::Integer => match first {
                Some(Said::Integer(number)) => Reply::Integer(*number),
                other => return Err(unexpected(other)),
            },
            Shape::Renewed => Reply::Integer(i64::from(answers.iter().any(held))),
            Shape::Lifetime(told) => {
                let (lifetime, now) = lifetime_of(answers)?;
                Reply::Integer(telling(lifetime, now, told))
            }
            Shape::Added => Reply::count(self.found(answers, 0)),
            Shape::Taken => Reply::count(self.found(answers, 1)),
        })
    }

    /// How many of its operations on fields found `there` of them, 1 or 0:
    /// those that only refuse another kind find nothing.
    fn found(&self, answers: &[Said], there: i64) -> usize {
        let ops = match &self.how {
            How::Read(_) => &[],
            How::Run(ops) => ops.as_slice(),
        };
        let on_fields = ops.iter().zip(answers);
        on_fields
            .filter(|(op, _)| !matches!(op, Op::Refuse { .. }))
            .filter(|(_, answer)| **answer == Said::Integer(there))
            .count()
    }
}

/// The lifetime of whichever key `answers` tell of holds something, the
/// first if none does, and the moment they were told at.
fn lifetime_of(answers: &[Said]) -> Result<(Option<Lifetime>, Deadline), Refusal> {
    let lifetimes = answers
        .iter()
        .map(|answer| match answer {
            Said::Lifetime { lifetime, now } => Ok((*lifetime, *now)),
            other @ (Said::Value(_) | Said::Integer(_) | _) => Err(unexpected(Some(other))),
        })
        .collect::<Result<Vec<_>, _>>()?;
    lifetimes
        .iter()
        .find(|(lifetime, _)| lifetime.is_some())
        .or_else(|| lifetimes.first())
        .copied()
        .ok_or_else(|| unexpected(None))
}

/// Whether `answer` tells that a key held something it acted on: a value
/// it took, or 1.
const fn held(answer: &Said) -> bool {
    matches!(answer, Said::Value(Some(_)) | Said::Integer(1))
}

/// The shard each of `plans` lies on, as `shard` says it holds its keys:
/// `None` unless each plan lies on one alone.
pub(super) fn by_shard<'plan>(
    plans: impl Iterator<Item = &'plan Plan>,
    shard: impl Fn(&[u8]) -> Option<ShardId>,
) -> Option<Vec<ShardId>> {
    plans
        .map(|plan| {
            let mut shards = plan.keys().map(&shard);
            let first = shards.next()??;
            shards.all(|other| other == Some(first)).then_some(first)
        })
        .collect()
}

/// The keys `plans` read in turn, if all they do is read.
pub(super) fn reads<'plan>(plans: impl Iterator<Item = &'plan Plan>) -> Option<Vec<Vec<u8>>> {
    plans
        .map(|plan| match &plan.how {
            How::Read(keys) => Some(keys.iter().cloned()),
            How::Run(_) => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(|keys| keys.into_iter().flatten().collect())
}

/// The writes `plans` make in turn, if all they do is set strings,
/// whatever their keys held, to values that last, and answer `OK`: they
/// need no script, which reads the keys first, so a space that takes
/// writes on the fast path takes them in one round trip.
pub(super) fn writes<'plan>(mut plans: impl Iterator<Item = &'plan Plan>) -> Option<WriteBatch> {
    plans.try_fold(WriteBatch::new(), |batch, plan| {
        match (&plan.how, plan.shape) {
            (How::Run(ops), Shape::Written) => ops.iter().try_fold(batch, |batch, op| match op {
                Op::Put {
                    key,
                    value,
                    when: When::Always,
                    lives: LASTING,
                } => Some(batch.put(key.clone(), value.clone())),
                Op::Take { key } => Some(batch.delete(key.clone())),
                Op::Get { .. }
                | Op::Put { .. }
                | Op::Add { .. }
                | Op::Append { .. }
                | Op::Expire { .. }
                | Op::Lifetime { .. }
                | Op::Reap { .. }
                | Op::Member { .. }
                | Op::Clear { .. }
                | Op::Refuse { .. }
                | Op::ExpireMembers { .. }
                | Op::Score { .. }
                | _ => None,
            }),
            _ => None,
        }
    })
}

/// What each of `plans` replies, having read `values` in turn.
pub(super) fn replies_read<'plan>(
    plans: impl Iterator<Item = &'plan Plan>,
    values: Vec<Option<Vec<u8>>>,
) -> Vec<Result<Reply, Refusal>> {
    let mut values = values.into_iter();
    plans
        .map(|plan| plan.reply_read(values.by_ref().take(plan.width()).collect()))
        .collect()
}

/// What each of `plans` replies, their operations having answered
/// `answers` in turn.
pub(super) fn replies_ran<'plan>(
    plans: impl Iterator<Item = &'plan Plan>,
    answers: &[Said],
) -> Vec<Result<Reply, Refusal>> {
    let mut rest = answers;
    plans
        .map(|plan| {
            let (these, after) = rest.split_at(plan.width().min(rest.len()));
            rest = after;
            plan.reply_ran(these)
        })
        .collect()
}

/// The values `answers` read.
fn values_of(answers: &[Said]) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
    answers
        .iter()
        .map(|answer| value_of(Some(answer)))
        .collect()
}

/// The value `answer` tells of: an empty one where it only tells that there
/// is one.
fn value_of(answer: Option<&Said>) -> Result<Option<Vec<u8>>, Refusal> {
    match answer {
        Some(Said::Value(value)) => Ok(value.clone()),
        Some(Said::Integer(1)) => Ok(Some(Vec::new())),
        Some(Said::Integer(0)) => Ok(None),
        other => Err(unexpected(other)),
    }
}

/// What a value lives as unless a command says otherwise: for ever.
const LASTING: Lives = Lives::Ending(Ends::Never);

/// A write of `value` to the string `name` names, if `when` admits it:
/// a write whatever it held also removes whatever else of that name has
/// a head, and one only where it holds nothing refuses one.
fn set(name: &[u8], value: Vec<u8>, when: When, lives: Lives) -> Vec<Op> {
    let put = Op::Put {
        key: part::string(name),
        value,
        when,
        lives,
    };
    let heads = headed(name).map(|members| {
        let key = members.head().to_vec();
        match when {
            When::Absent => Op::Refuse { key },
            When::Always | When::Present | _ => Op::Take { key },
        }
    });
    std::iter::once(put).chain(heads).collect()
}

/// The members of each kind `name` may hold that has a head, in the
/// order of [`part::Kind::ALL`].
fn headed(name: &[u8]) -> impl Iterator<Item = Members> {
    part::Kind::ALL
        .into_iter()
        .filter_map(|kind| kind.members(name))
}

/// Removals of what each of `names` holds, a part for each name: its
/// string, and each kind with a head, with its members.
fn removing(names: &[Vec<u8>]) -> How {
    How::Run(names.iter().flat_map(|name| removals(name)).collect())
}

/// Removals of what `name` holds: its string, and each kind with a head,
/// with its members.
fn removals(name: &[u8]) -> impl Iterator<Item = Op> {
    let key = part::string(name);
    let cleared = headed(name).map(|members| Op::Clear { members });
    std::iter::once(Op::Take { key }).chain(cleared)
}

/// A new lifetime, ending as `ends` says, for what `name` holds, when
/// its lifetime admits it: members live as long as their head.
fn expiring(name: &[u8], ends: Ends, when: Renew) -> How {
    let string = Op::Expire {
        key: part::string(name),
        ends,
        when,
    };
    let heads = headed(name).map(|members| Op::ExpireMembers {
        members,
        ends,
        when,
    });
    How::Run(std::iter::once(string).chain(heads).collect())
}

/// `op` on the string `name` names, which refuses the other kinds.
fn on_string(name: &[u8], op: impl FnOnce(Vec<u8>) -> Op) -> How {
    let ops = std::iter::once(op(part::string(name))).chain(refusing(name, part::Kind::String));
    How::Run(ops.collect())
}

/// `ops` on what `name` holds as `kind`, which refuse the other kinds.
fn writing(name: &[u8], kind: part::Kind, ops: impl IntoIterator<Item = Op>) -> How {
    How::Run(ops.into_iter().chain(refusing(name, kind)).collect())
}

/// Operations that refuse whatever `name` holds other than `kind`.
fn refusing(name: &[u8], kind: part::Kind) -> impl Iterator<Item = Op> {
    part::others(name, kind).map(|key| Op::Refuse { key })
}

/// A read of the strings `names` name.
fn read(names: &[Vec<u8>]) -> How {
    How::Read(names.iter().map(|name| part::string(name)).collect())
}

/// A read of what tells what each of `names` holds.
fn read_kinds(names: &[Vec<u8>]) -> How {
    How::Read(names.iter().flat_map(|name| part::kinds(name)).collect())
}
