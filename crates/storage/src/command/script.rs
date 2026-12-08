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

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::batch::WriteBatch;
use crate::command::txn::ReadSet;
use crate::error::{Error, Result};
use crate::outcome::{Answer, Failure};
use crate::span::Span;

const OP_GET: u8 = 1;
const OP_PUT: u8 = 2;
const OP_TAKE: u8 = 3;
const OP_ADD: u8 = 4;
const OP_APPEND: u8 = 5;

const WHEN_ALWAYS: u8 = 1;
const WHEN_ABSENT: u8 = 2;
const WHEN_PRESENT: u8 = 3;

/// The longest integer an [`Op::Add`] reads: `-9223372036854775808`.
const MOST_DIGITS: usize = 20;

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

/// One operation of a [`Script`], and what it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Op {
    /// Reads `key`: answers its value.
    Get {
        /// The key.
        key: Vec<u8>,
    },
    /// Sets `key` to `value` when it holds what `when` asks: answers the
    /// value it held before, whether or not it wrote.
    Put {
        /// The key.
        key: Vec<u8>,
        /// The new value.
        value: Vec<u8>,
        /// When it writes.
        when: When,
    },
    /// Removes `key`: answers the value it held.
    Take {
        /// The key.
        key: Vec<u8>,
    },
    /// Adds `by` to the integer `key` holds in decimal, none being zero:
    /// answers the sum, which it writes in decimal.
    Add {
        /// The key.
        key: Vec<u8>,
        /// How much to add.
        by: i64,
    },
    /// Appends `value` to what `key` holds: answers the new length.
    Append {
        /// The key.
        key: Vec<u8>,
        /// What to append.
        value: Vec<u8>,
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
            | Self::Append { key, .. } => key,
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
}

impl Script {
    /// A script that does nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self { ops: Vec::new() }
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

    /// Adds a write of `value` to `key`, when it holds what `when` asks.
    #[must_use]
    pub fn put(self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>, when: When) -> Self {
        self.then(Op::Put {
            key: key.into(),
            value: value.into(),
            when,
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
        self.then(Op::Add {
            key: key.into(),
            by,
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

    /// Whether every key it acts on is in `span`.
    #[must_use]
    pub fn fits(&self, span: &Span) -> bool {
        self.ops.iter().all(|op| span.contains(op.key()))
    }

    /// Every key it acts on, as read: a prepared transaction that writes
    /// one, or reads one the script writes, holds it back.
    pub(crate) fn reads(&self) -> ReadSet {
        let mut reads = ReadSet::default();
        for op in &self.ops {
            reads.add_key(op.key());
        }
        reads
    }

    /// Runs the operations on the values `held` gives for the keys, as of
    /// the version before the script: the writes they make and each
    /// operation's answer, or why they cannot run. A shard runs it so as
    /// it applies the script; anything else that holds keys may too.
    ///
    /// # Errors
    ///
    /// When `held` fails.
    pub fn run<E>(
        &self,
        mut held: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>, E>,
    ) -> Result<Result<(WriteBatch, Vec<Answer>), Failure>, E> {
        // The values the script wrote so far, which later operations see.
        let mut written: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
        let mut answers = Vec::with_capacity(self.ops.len());
        for op in &self.ops {
            let key = op.key();
            let old = match written.iter().rev().find(|(at, _)| at == key) {
                Some((_, value)) => value.clone(),
                None => held(key)?,
            };
            let (answer, new) = match step(op, old.as_ref()) {
                Ok(stepped) => stepped,
                Err(failure) => return Ok(Err(failure)),
            };
            match new {
                Left::Untouched => {}
                Left::Set(value) => written.push((key.to_vec(), Some(value))),
                Left::Removed => written.push((key.to_vec(), None)),
            }
            answers.push(answer);
        }
        let batch =
            written
                .into_iter()
                .fold(WriteBatch::new(), |batch, (key, value)| match value {
                    Some(value) => batch.put(key, value),
                    None => batch.delete(key),
                });
        Ok(Ok((batch, answers)))
    }

    /// Appends `count u32 | (op u8 | key | rest)*`: get 1, put 2 with
    /// `when u8 | value` (always 1, absent 2, present 3), take 3, add 4
    /// with `by i64`, append 5 with `value`; keys and values length
    /// prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.ops.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for op in &self.ops {
            match op {
                Op::Get { key } => put_key(out, OP_GET, key)?,
                Op::Put { key, value, when } => {
                    put_key(out, OP_PUT, key)?;
                    out.push(match when {
                        When::Always => WHEN_ALWAYS,
                        When::Absent => WHEN_ABSENT,
                        When::Present => WHEN_PRESENT,
                    });
                    put_bytes(out, value).map_err(Error::too_large)?;
                }
                Op::Take { key } => put_key(out, OP_TAKE, key)?,
                Op::Add { key, by } => {
                    put_key(out, OP_ADD, key)?;
                    out.extend_from_slice(&by.to_le_bytes());
                }
                Op::Append { key, value } => {
                    put_key(out, OP_APPEND, key)?;
                    put_bytes(out, value).map_err(Error::too_large)?;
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
                    let when = match reader.read::<u8>()? {
                        WHEN_ALWAYS => When::Always,
                        WHEN_ABSENT => When::Absent,
                        WHEN_PRESENT => When::Present,
                        other => return Err(DecodeError::Tag(other)),
                    };
                    Op::Put {
                        key,
                        value: reader.bytes()?.to_vec(),
                        when,
                    }
                }
                OP_TAKE => Op::Take { key },
                OP_ADD => Op::Add {
                    key,
                    by: reader.read::<u64>()?.cast_signed(),
                },
                OP_APPEND => Op::Append {
                    key,
                    value: reader.bytes()?.to_vec(),
                },
                other => return Err(DecodeError::Tag(other)),
            });
        }
        Ok(Self { ops })
    }
}

/// What an [`Op`] leaves its key holding.
enum Left {
    /// What it held.
    Untouched,
    /// This value.
    Set(Vec<u8>),
    /// Nothing.
    Removed,
}

/// Runs `op` on `old`, the value its key holds: its answer, and what it
/// leaves the key holding.
fn step(op: &Op, old: Option<&Vec<u8>>) -> Result<(Answer, Left), Failure> {
    let key = op.key();
    Ok(match op {
        Op::Get { .. } => (Answer::Value(old.cloned()), Left::Untouched),
        Op::Put { value, when, .. } => {
            let new = if when.admits(old.map(Vec::as_slice)) {
                Left::Set(value.clone())
            } else {
                Left::Untouched
            };
            (Answer::Value(old.cloned()), new)
        }
        Op::Take { .. } => {
            let new = old.map_or(Left::Untouched, |_| Left::Removed);
            (Answer::Value(old.cloned()), new)
        }
        Op::Add { by, .. } => {
            let held = match old {
                Some(bytes) => integer(bytes).ok_or_else(|| Failure::NotInteger(key.to_vec()))?,
                None => 0,
            };
            let sum = held
                .checked_add(*by)
                .ok_or_else(|| Failure::Overflow(key.to_vec()))?;
            (
                Answer::Integer(sum),
                Left::Set(sum.to_string().into_bytes()),
            )
        }
        Op::Append { value, .. } => {
            let joined = [old.map_or(&[][..], Vec::as_slice), value].concat();
            let length =
                i64::try_from(joined.len()).map_err(|_| Failure::Overflow(key.to_vec()))?;
            (Answer::Integer(length), Left::Set(joined))
        }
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

/// Appends `tag` and `key`, length prefixed.
fn put_key(out: &mut Vec<u8>, tag: u8, key: &[u8]) -> Result<()> {
    out.push(tag);
    put_bytes(out, key).map_err(Error::too_large)
}

#[cfg(test)]
mod tests;
