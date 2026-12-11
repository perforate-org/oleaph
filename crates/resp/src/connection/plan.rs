//! How a command that touches keys runs: as reads of their values, or as
//! operations of a script, and what it replies from what they came to.
//! So commands that come in a row can run together, the reads at one
//! version and the operations in one script, in their order.

use std::borrow::Cow;

use oleaph_storage::{Answer as Said, Op, WriteBatch};

use super::{telling, unexpected};
use crate::command::{Answer, Command, Control, Ends, Lives, Multi, Renew, Told, When};
use crate::part;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::Reply;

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
    /// How many keys hold one: `EXISTS`.
    Count,
    /// Each value: `MGET`.
    Values,
    /// How long the value is: `STRLEN`.
    Length,
    /// The type of the key: `TYPE`.
    Kind,
    /// `OK`: `MSET`, and `SET` that answers nothing else.
    Written,
    /// `SET` with a condition or `GET`: from the value before.
    Set(When, Answer),
    /// 1 if it wrote, 0 if not: `SETNX`.
    SetNx,
    /// The value before: `GETDEL`.
    Old,
    /// How many keys held a value: `DEL`.
    Removed,
    /// The number the operation answered: `INCRBY`, `APPEND`, `EXPIRE`.
    Integer,
    /// What the key's lifetime tells: `TTL` and the like.
    Lifetime(Told),
    /// The value read first: `GETEX` with a new lifetime.
    First,
}

impl Plan {
    /// How `command` runs, or what it is when it runs alone.
    pub(super) fn of(command: Command) -> Result<Self, Alone> {
        let (how, shape) = match command {
            Command::Get(key) | Command::GetEx(key, None) => (read([&key]), Shape::Value),
            Command::Exists(keys) => (read_all(&keys), Shape::Count),
            Command::MGet(keys) => (read_all(&keys), Shape::Values),
            Command::Strlen(key) => (read([&key]), Shape::Length),
            Command::Type(key) => (read([&key]), Shape::Kind),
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
                (How::Run(vec![put(&key, value, when, lives)]), shape)
            }
            Command::MSet(pairs) => {
                let puts = pairs
                    .into_iter()
                    .map(|(key, value)| put(&key, value, When::Always, LASTING));
                (How::Run(puts.collect()), Shape::Written)
            }
            Command::SetNx(key, value) => {
                let put = put(&key, value, When::Absent, LASTING);
                (How::Run(vec![put]), Shape::SetNx)
            }
            Command::GetDel(key) => (
                How::Run(vec![Op::Take {
                    key: part::string(&key),
                }]),
                Shape::Old,
            ),
            Command::Del(keys) => {
                let take = |key: Vec<u8>| Op::Take {
                    key: part::string(&key),
                };
                (
                    How::Run(keys.into_iter().map(take).collect()),
                    Shape::Removed,
                )
            }
            Command::IncrBy { key, by, within } => {
                let key = part::string(&key);
                (How::Run(vec![Op::Add { key, by, within }]), Shape::Integer)
            }
            Command::Append(key, value) => {
                let key = part::string(&key);
                (How::Run(vec![Op::Append { key, value }]), Shape::Integer)
            }
            Command::Expire { key, ends, when } => {
                let key = part::string(&key);
                (
                    How::Run(vec![Op::Expire { key, ends, when }]),
                    Shape::Integer,
                )
            }
            Command::Lifetime(key, told) => {
                let key = part::string(&key);
                (How::Run(vec![Op::Lifetime { key }]), Shape::Lifetime(told))
            }
            Command::GetEx(key, Some(ends)) => {
                let key = part::string(&key);
                let get = Op::Get { key: key.clone() };
                let expire = Op::Expire {
                    key,
                    ends,
                    when: Renew::Always,
                };
                (How::Run(vec![get, expire]), Shape::First)
            }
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

    /// What it replies, having read `values`.
    pub(super) fn reply_read(&self, values: Vec<Option<Vec<u8>>>) -> Result<Reply, Refusal> {
        let first = || values.first().cloned().flatten();
        Ok(match self.shape {
            Shape::Value => Reply::value(first()),
            Shape::Count => Reply::count(values.iter().flatten().count()),
            Shape::Values => Reply::Array(values.into_iter().map(Reply::value).collect()),
            Shape::Length => Reply::count(first().map_or(0, |value| value.len())),
            Shape::Kind => Reply::Status(Cow::Borrowed(if first().is_some() {
                "string"
            } else {
                "none"
            })),
            Shape::Written
            | Shape::Set(..)
            | Shape::SetNx
            | Shape::Old
            | Shape::Removed
            | Shape::Integer
            | Shape::Lifetime(_)
            | Shape::First => return Err(unexpected(None)),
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
            | Shape::Removed => {
                let values = values_of(answers)?;
                if self.shape == Shape::Removed {
                    Reply::count(values.iter().flatten().count())
                } else {
                    self.reply_read(values)?
                }
            }
            Shape::Written => Reply::OK,
            Shape::Set(when, Answer::Done) if when.admits(old()?.as_deref()) => Reply::OK,
            Shape::Set(_, Answer::Done) => Reply::Nil,
            Shape::Set(_, Answer::Old) | Shape::Old | Shape::First => Reply::value(old()?),
            Shape::SetNx => Reply::Integer(old()?.map_or(1, |_| 0)),
            Shape::Integer => match first {
                Some(Said::Integer(number)) => Reply::Integer(*number),
                other => return Err(unexpected(other)),
            },
            Shape::Lifetime(told) => match first {
                Some(Said::Lifetime { lifetime, now }) => {
                    Reply::Integer(telling(*lifetime, *now, told))
                }
                other => return Err(unexpected(other)),
            },
        })
    }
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

/// The writes `plans` make in turn, if all they do is set keys, whatever
/// they held, to values that last, and answer `OK`: they need no script,
/// which reads the keys first, so a namespace that takes writes on the
/// fast path takes them in one round trip.
pub(super) fn writes(plans: &[Plan]) -> Option<WriteBatch> {
    plans.iter().try_fold(WriteBatch::new(), |batch, plan| {
        match (&plan.how, plan.shape) {
            (How::Run(ops), Shape::Written) => ops.iter().try_fold(batch, |batch, op| match op {
                Op::Put {
                    key,
                    value,
                    when: When::Always,
                    lives: Lives::Ending(Ends::Never),
                } => Some(batch.put(key.clone(), value.clone())),
                Op::Get { .. }
                | Op::Put { .. }
                | Op::Take { .. }
                | Op::Add { .. }
                | Op::Append { .. }
                | Op::Expire { .. }
                | Op::Lifetime { .. }
                | Op::Reap { .. }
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

/// A write of `value` to the string `name` names, if `when` admits it.
fn put(name: &[u8], value: Vec<u8>, when: When, lives: Lives) -> Op {
    Op::Put {
        key: part::string(name),
        value,
        when,
        lives,
    }
}

/// A read of the strings `names` name.
fn read<const N: usize>(names: [&[u8]; N]) -> How {
    How::Read(names.into_iter().map(part::string).collect())
}

/// A read of the strings `names` name.
fn read_all(names: &[Vec<u8>]) -> How {
    How::Read(names.iter().map(|name| part::string(name)).collect())
}
