//! How a command that touches keys runs: as reads of their values, or as
//! operations of a script, and what it replies from what they came to.
//! So commands that come in a row can run together, the reads at one
//! version and the operations in one script, in their order.
//!
//! A Redis key is a string or a hash, never both ([`part`]): a write of a
//! string removes the hash's head, a command on a string refuses a key
//! that holds a hash and one on a hash a key that holds a string.

mod hash;

use std::borrow::Cow;

use oleaph_storage::{Answer as Said, Deadline, Lifetime, Op, WriteBatch};

pub(super) use self::hash::Fielded;
use super::{telling, unexpected};
use crate::command::{Answer, Command, Control, Ends, Lives, Multi, Renew, Told, When, Whole};
use crate::part;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How many keys tell what a Redis key holds: its string and its hash's
/// head ([`part::kinds`]).
const KINDS: usize = 2;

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
    /// `HGETALL` and its kin: every field of a hash, read as a range.
    Whole(Vec<u8>, Whole),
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
                (How::Run(set(&key, value, when, lives).into()), shape)
            }
            Command::MSet(pairs) => {
                let sets = pairs
                    .into_iter()
                    .flat_map(|(key, value)| set(&key, value, When::Always, LASTING));
                (How::Run(sets.collect()), Shape::Written)
            }
            Command::SetNx(key, value) => (
                How::Run(set(&key, value, When::Absent, LASTING).into()),
                Shape::SetNx,
            ),
            Command::GetDel(name) => (on_string(&name, |key| Op::Take { key }), Shape::Old),
            Command::Del(names) => {
                let removals = names.iter().flat_map(|name| {
                    let key = part::string(name);
                    let members = part::fields(name);
                    [Op::Take { key }, Op::Clear { members }]
                });
                (How::Run(removals.collect()), Shape::Removed)
            }
            Command::IncrBy { key, by, within } => (
                on_string(&key, |key| Op::Add { key, by, within }),
                Shape::Integer,
            ),
            Command::Append(key, value) => (
                on_string(&key, |key| Op::Append { key, value }),
                Shape::Integer,
            ),
            Command::Expire { key, ends, when } => {
                let string = Op::Expire {
                    key: part::string(&key),
                    ends,
                    when,
                };
                // A hash's fields live as long as its head.
                let hash = Op::ExpireMembers {
                    members: part::fields(&key),
                    ends,
                    when,
                };
                (How::Run(vec![string, hash]), Shape::Renewed)
            }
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
                let refuse = Op::Refuse {
                    key: part::head(&name),
                };
                (How::Run(vec![get, expire, refuse]), Shape::First)
            }
            Command::Hash(command) => hash::plan(command)?,
            Command::Control(control) => return Err(Alone::Control(control)),
            Command::Multi(multi) => return Err(Alone::Multi(multi)),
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

    /// Its operations, reads among them, as a script runs them.
    pub(super) fn ops(&self) -> Vec<Op> {
        match &self.how {
            How::Read(keys) => keys
                .iter()
                .map(|key| Op::Get { key: key.clone() })
                .collect(),
            How::Run(ops) => ops.clone(),
        }
    }

    /// How many values or answers it takes.
    pub(super) const fn width(&self) -> usize {
        match &self.how {
            How::Read(keys) => keys.len(),
            How::Run(ops) => ops.len(),
        }
    }

    /// The parts its operations come in that each touch one Redis key, so
    /// that each can run on its own when the keys lie on several shards.
    pub(super) fn parts(&self) -> Option<std::slice::Chunks<'_, Op>> {
        match (&self.how, self.shape) {
            (How::Run(ops), Shape::Removed) => Some(ops.chunks(KINDS)),
            _ => None,
        }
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
            Shape::Kind => Reply::Status(Cow::Borrowed(match values.as_slice() {
                [Some(_), _] => part::Kind::String.name(),
                [None, Some(_)] => part::Kind::Hash.name(),
                _ => "none",
            })),
            Shape::Fields(fielded) => fielded.reply(values)?,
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
            | Shape::Taken => return Err(unexpected(None)),
        })
    }

    /// What it replies, its operations having answered `answers`.
    pub(super) fn reply_ran(&self, answers: &[Said]) -> Result<Reply, Refusal> {
        let first = answers.first();
        let old = || match first {
            Some(Said::Value(old)) => Ok(old.clone()),
            other => Err(unexpected(other)),
        };
        Ok(match self.shape {
            Shape::Value
            | Shape::Count
            | Shape::Values
            | Shape::Length
            | Shape::Kind
            | Shape::Fields(_) => self.reply_read(values_of(answers)?)?,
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
            Shape::Added => Reply::count(
                answers
                    .iter()
                    .filter(|answer| **answer == Said::Value(None))
                    .count(),
            ),
            Shape::Taken => Reply::count(
                answers
                    .iter()
                    .filter(|answer| matches!(answer, Said::Value(Some(_))))
                    .count(),
            ),
        })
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

/// The keys `plans` read in turn, if all they do is read.
pub(super) fn reads(plans: &[Plan]) -> Option<Vec<Vec<u8>>> {
    plans
        .iter()
        .map(|plan| match &plan.how {
            How::Read(keys) => Some(keys.iter().cloned()),
            How::Run(_) => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(|keys| keys.into_iter().flatten().collect())
}

/// The writes `plans` make in turn, if all they do is set strings,
/// whatever their keys held, to values that last, and answer `OK`: they
/// need no script, which reads the keys first, so a namespace that takes
/// writes on the fast path takes them in one round trip.
pub(super) fn writes(plans: &[Plan]) -> Option<WriteBatch> {
    plans.iter().try_fold(WriteBatch::new(), |batch, plan| {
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
                | _ => None,
            }),
            _ => None,
        }
    })
}

/// What each of `plans` replies, having read `values` in turn.
pub(super) fn replies_read(
    plans: &[Plan],
    values: Vec<Option<Vec<u8>>>,
) -> Vec<Result<Reply, Refusal>> {
    let mut values = values.into_iter();
    plans
        .iter()
        .map(|plan| plan.reply_read(values.by_ref().take(plan.width()).collect()))
        .collect()
}

/// What each of `plans` replies, their operations having answered
/// `answers` in turn.
pub(super) fn replies_ran(plans: &[Plan], answers: &[Said]) -> Vec<Result<Reply, Refusal>> {
    let mut rest = answers;
    plans
        .iter()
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
        .map(|answer| match answer {
            Said::Value(value) => Ok(value.clone()),
            other @ (Said::Integer(_) | Said::Lifetime { .. } | _) => Err(unexpected(Some(other))),
        })
        .collect()
}

/// What a value lives as unless a command says otherwise: for ever.
const LASTING: Lives = Lives::Ending(Ends::Never);

/// A write of `value` to the string `name` names, if `when` admits it:
/// a write whatever it held also removes a hash of that name, and one
/// only where it holds nothing refuses one.
fn set(name: &[u8], value: Vec<u8>, when: When, lives: Lives) -> [Op; 2] {
    let put = Op::Put {
        key: part::string(name),
        value,
        when,
        lives,
    };
    let key = part::head(name);
    let hash = match when {
        When::Absent => Op::Refuse { key },
        When::Always | When::Present | _ => Op::Take { key },
    };
    [put, hash]
}

/// `op` on the string `name` names, which refuses a hash of that name.
fn on_string(name: &[u8], op: impl FnOnce(Vec<u8>) -> Op) -> How {
    let refuse = Op::Refuse {
        key: part::head(name),
    };
    How::Run(vec![op(part::string(name)), refuse])
}

/// A read of the strings `names` name.
fn read(names: &[Vec<u8>]) -> How {
    How::Read(names.iter().map(|name| part::string(name)).collect())
}

/// A read of what tells what each of `names` holds.
fn read_kinds(names: &[Vec<u8>]) -> How {
    How::Read(names.iter().flat_map(|name| part::kinds(name)).collect())
}
