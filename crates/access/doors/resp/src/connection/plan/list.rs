//! How a command on a list runs. Its values are members counted under the
//! list's head, each named by its place so their keys keep list order
//! ([`oleaph_storage::Edit`]): a write runs as a script that keeps the
//! count, and refuses a key that holds another kind; its length is read
//! from the head. A read of values by index runs alone.

use oleaph_storage::{Answer as Said, Edit, Op};

use super::{Alone, How, KINDS, Read, Shape, writing};
use crate::command::{List, Many};
use crate::connection::unexpected;
use crate::part::{self, Kind};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// What a command on a list replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Listed {
    /// How many values the list holds, as its head counts them, read
    /// after the key's kinds: `LLEN`.
    Length,
    /// The number its edit answered: `LPUSH`, `LINSERT`, `LREM`.
    Integer,
    /// The values a pop of this many took: one, or nil; or many, or nil
    /// when there was no list to take from: `LPOP`.
    Popped(Many, u64),
    /// `OK`, or why the index named no value: `LSET`.
    Overwritten,
    /// `OK`: `LTRIM`.
    Trimmed,
    /// The value moved, or nil: `LMOVE`.
    Moved,
}

impl Listed {
    /// What [`Listed::Length`] replies, having read the key's kinds.
    pub(super) fn length(kinds: &[Option<Vec<u8>>]) -> Result<Reply, Refusal> {
        if Kind::held(kinds).is_some_and(|kind| kind != Kind::List) {
            return Err(Refusal::WrongType);
        }
        Ok(Reply::Integer(
            kinds
                .get(KINDS.saturating_sub(1))
                .cloned()
                .flatten()
                .as_deref()
                .and_then(oleaph_storage::integer)
                .unwrap_or(0),
        ))
    }

    /// What it replies, its edit having answered first in `answers`.
    pub(super) fn reply_ran(self, answers: &[Said]) -> Result<Reply, Refusal> {
        let first = answers.first();
        Ok(match (self, first) {
            (Self::Integer, Some(Said::Integer(number))) => Reply::Integer(*number),
            (Self::Overwritten, Some(Said::Integer(1)))
            | (Self::Trimmed, Some(Said::Integer(_))) => Reply::OK,
            (Self::Overwritten, Some(Said::Integer(0))) => return Err(Refusal::IndexRange),
            (Self::Overwritten, Some(Said::Integer(_))) => return Err(Refusal::NoSuchKey),
            (Self::Moved, Some(Said::Value(value))) => Reply::value(value.clone()),
            (Self::Popped(Many::One, _), Some(Said::Values(values))) => {
                values.first().cloned().map_or(Reply::Nil, Reply::Bulk)
            }
            // A pop of some that took none found no list, and Redis
            // answers nil; a pop of none answers an empty array, list or
            // not.
            (Self::Popped(Many::Many, 1..), Some(Said::Values(values))) if values.is_empty() => {
                Reply::NilArray
            }
            (Self::Popped(Many::Many, _), Some(Said::Values(values))) => {
                Reply::Array(values.iter().cloned().map(Reply::Bulk).collect())
            }
            (_, other) => return Err(unexpected(other)),
        })
    }
}

/// How `command` runs, or the read of values by index, which runs alone.
pub(super) fn plan(command: List) -> Result<(How, Shape), Alone> {
    let edited = |key: &[u8], edit, listed| (editing(key, edit), Shape::Listed(listed));
    Ok(match command {
        List::Push {
            key,
            side,
            values,
            when,
        } => edited(&key, Edit::Push { side, values, when }, Listed::Integer),
        List::Pop {
            key,
            side,
            count,
            take,
        } => edited(
            &key,
            Edit::Pop { side, count: take },
            Listed::Popped(count, take),
        ),
        List::Len(key) => (
            How::Read(part::kinds(&key).into()),
            Shape::Listed(Listed::Length),
        ),
        List::Set { key, index, value } => {
            edited(&key, Edit::Overwrite { index, value }, Listed::Overwritten)
        }
        List::Insert {
            key,
            side,
            pivot,
            value,
        } => edited(&key, Edit::Insert { side, pivot, value }, Listed::Integer),
        List::Rem { key, count, value } => {
            edited(&key, Edit::Remove { count, value }, Listed::Integer)
        }
        List::Trim { key, start, stop } => {
            edited(&key, Edit::Trim { start, stop }, Listed::Trimmed)
        }
        List::Move {
            source,
            destination,
            from,
            to,
        } => {
            let edit = Edit::Move {
                from,
                to: part::list(&destination),
                side: to,
            };
            let ops = std::iter::once(listed(&source, edit))
                .chain(super::refusing(&destination, Kind::List));
            (
                writing(&source, Kind::List, ops),
                Shape::Listed(Listed::Moved),
            )
        }
        List::Range {
            key,
            first,
            last,
            many,
        } => return Err(Alone::Read(Read::Index(key, first, last, many))),
        List::Pos { key, value, seek } => return Err(Alone::Read(Read::Seek(key, value, seek))),
    })
}

/// `edit` on the list `name` names, which refuses the other kinds.
fn editing(name: &[u8], edit: Edit) -> How {
    writing(name, Kind::List, [listed(name, edit)])
}

/// `edit` on the list `name` names.
fn listed(name: &[u8], edit: Edit) -> Op {
    Op::List {
        members: part::list(name),
        edit,
    }
}

#[cfg(test)]
mod tests;
