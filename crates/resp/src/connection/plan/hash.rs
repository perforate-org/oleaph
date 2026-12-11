//! How a command on a hash runs. Its fields are members counted under
//! the hash's head ([`oleaph_storage::Members`]): a write runs as a script
//! that keeps the count, and refuses a key that holds a string; a read
//! reads the key's kinds and the fields at one version.

use oleaph_storage::{Act, Op};

use super::{Alone, How, KINDS, Shape, When, refusing};
use crate::command::{Added, Hash};
use crate::part;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// What a read of a hash's fields replies, from the values of its kinds
/// and then of the fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Fielded {
    /// The field's value: `HGET`.
    Value,
    /// Each field's value: `HMGET`.
    Values,
    /// 1 if the field holds a value: `HEXISTS`.
    Exists,
    /// How long the field's value is: `HSTRLEN`.
    Length,
    /// How many fields the hash holds, as its head counts them: `HLEN`.
    Count,
}

impl Fielded {
    /// What it replies, having read the key's kinds and then the fields.
    pub(super) fn reply(self, values: Vec<Option<Vec<u8>>>) -> Result<Reply, Refusal> {
        let mut values = values.into_iter();
        let kinds: Vec<_> = values.by_ref().take(KINDS).collect();
        if part::Kind::held(&kinds).is_some_and(|kind| kind != part::Kind::Hash) {
            return Err(Refusal::WrongType);
        }
        let head = part::Kind::Hash.of(kinds);
        // Fields left behind by a hash that is gone read as nothing.
        let fields: Vec<Option<Vec<u8>>> = match head {
            Some(_) => values.collect(),
            None => values.map(|_| None).collect(),
        };
        let first = || fields.first().cloned().flatten();
        Ok(match self {
            Self::Value => Reply::value(first()),
            Self::Values => Reply::Array(fields.into_iter().map(Reply::value).collect()),
            Self::Exists => Reply::count(usize::from(first().is_some())),
            Self::Length => Reply::count(first().map_or(0, |value| value.len())),
            Self::Count => Reply::Integer(
                head.as_deref()
                    .and_then(oleaph_storage::integer)
                    .unwrap_or(0),
            ),
        })
    }
}

/// How `command` runs, or the read of a whole hash, which runs alone.
pub(super) fn plan(command: Hash) -> Result<(How, Shape), Alone> {
    Ok(match command {
        Hash::Set { key, pairs, added } => {
            let puts = pairs.into_iter().map(|(field, value)| {
                act(
                    &key,
                    &field,
                    Act::Put {
                        value,
                        when: When::Always,
                    },
                )
            });
            let shape = match added {
                Added::Count => Shape::Added,
                Added::Done => Shape::Written,
            };
            (writing(&key, puts), shape)
        }
        Hash::SetNx { key, field, value } => {
            let put = act(
                &key,
                &field,
                Act::Put {
                    value,
                    when: When::Absent,
                },
            );
            (writing(&key, [put]), Shape::SetNx)
        }
        Hash::Del { key, fields } => {
            let takes = fields.iter().map(|field| act(&key, field, Act::Take));
            (writing(&key, takes), Shape::Taken)
        }
        Hash::IncrBy {
            key,
            field,
            by,
            within,
        } => {
            let add = act(&key, &field, Act::Add { by, within });
            (writing(&key, [add]), Shape::Integer)
        }
        Hash::Get { key, field } => (reading(&key, [field]), Shape::Fields(Fielded::Value)),
        Hash::MGet { key, fields } => (reading(&key, fields), Shape::Fields(Fielded::Values)),
        Hash::Exists { key, field } => (reading(&key, [field]), Shape::Fields(Fielded::Exists)),
        Hash::Strlen { key, field } => (reading(&key, [field]), Shape::Fields(Fielded::Length)),
        Hash::Len(key) => (reading(&key, []), Shape::Fields(Fielded::Count)),
        Hash::All(key, whole) => return Err(Alone::Whole(key, whole)),
    })
}

/// `act` on `field` of the hash `name` names.
fn act(name: &[u8], field: &[u8], act: Act) -> Op {
    Op::Member {
        member: part::fields(name).member(field),
        act,
    }
}

/// `ops` on the hash `name` names, which refuse the other kinds.
fn writing(name: &[u8], ops: impl IntoIterator<Item = Op>) -> How {
    let refuse = refusing(name, part::Kind::Hash);
    How::Run(ops.into_iter().chain(refuse).collect())
}

/// A read of what the key `name` holds, and then of `fields` of its hash.
fn reading(name: &[u8], fields: impl IntoIterator<Item = Vec<u8>>) -> How {
    let members = part::fields(name);
    let mut keys = Vec::with_capacity(KINDS);
    keys.extend(part::kinds(name));
    keys.extend(
        fields
            .into_iter()
            .map(|field| members.member(&field).key().to_vec()),
    );
    How::Read(keys)
}
