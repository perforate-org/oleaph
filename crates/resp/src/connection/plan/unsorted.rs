//! How a command on a set runs. Its members are keys counted under the
//! set's head, each with an empty value ([`oleaph_storage::Members`]): a
//! write runs as a script that keeps the count, and refuses a key that
//! holds another kind; a read reads the key's kinds and the members at
//! one version. A read of whole sets runs alone.

use std::collections::BTreeSet;
use std::hash::{BuildHasher as _, Hasher as _, RandomState};

use oleaph_storage::{Act, Answer as Said, Draw, Op};

use super::{Alone, How, KINDS, Shape, When, refusing, removals};
use crate::command::{Combine, Gathered, Many, Sample, Unsorted};
use crate::connection::unexpected;
use crate::part::{self, Kind};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// What a read of a set's members replies, from the values of its kinds
/// and then of the members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Membered {
    /// 1 if the member is in the set, 0 if not: `SISMEMBER`.
    Is,
    /// 1 or 0 for each member: `SMISMEMBER`.
    Are,
    /// How many members the set holds, as its head counts them: `SCARD`.
    Count,
}

impl Membered {
    /// What it replies, having read the key's kinds and then the members.
    pub(super) fn reply(self, values: Vec<Option<Vec<u8>>>) -> Result<Reply, Refusal> {
        let mut values = values.into_iter();
        let kinds: Vec<_> = values.by_ref().take(KINDS).collect();
        if Kind::held(&kinds).is_some_and(|kind| kind != Kind::Set) {
            return Err(Refusal::WrongType);
        }
        let head = Kind::Set.of(kinds);
        // Members left behind by a set that is gone are in none.
        let mut answers =
            values.map(|value| Reply::count(usize::from(head.is_some() && value.is_some())));
        Ok(match self {
            Self::Is => answers.next().unwrap_or(Reply::Integer(0)),
            Self::Are => Reply::Array(answers.collect()),
            Self::Count => Reply::Integer(
                head.as_deref()
                    .and_then(oleaph_storage::integer)
                    .unwrap_or(0),
            ),
        })
    }
}

/// How `command` runs, or the read of whole sets, which runs alone.
pub(super) fn plan(command: Unsorted) -> Result<(How, Shape), Alone> {
    Ok(match command {
        Unsorted::Add { key, members } => {
            let puts = members.iter().map(|member| {
                act(
                    &key,
                    member,
                    Act::Put {
                        value: Vec::new(),
                        when: When::Always,
                    },
                )
            });
            (writing(&key, puts), Shape::Added)
        }
        Unsorted::Rem { key, members } => {
            let takes = members.iter().map(|member| act(&key, member, Act::Take));
            (writing(&key, takes), Shape::Taken)
        }
        Unsorted::Has {
            key,
            members,
            many: Many::One,
        } => (reading(&key, members), Shape::Members(Membered::Is)),
        Unsorted::Has {
            key,
            members,
            many: Many::Many,
        } => (reading(&key, members), Shape::Members(Membered::Are)),
        Unsorted::Card(key) => (reading(&key, []), Shape::Members(Membered::Count)),
        Unsorted::Pop { key, count, take } => {
            let pick = Op::Pick {
                members: part::set(&key),
                seed: seed(),
                count: take,
            };
            (writing(&key, [pick]), Shape::Popped(count))
        }
        Unsorted::Read {
            keys,
            combine,
            gathered,
        } => return Err(Alone::Gather(keys, combine, gathered)),
        Unsorted::Store {
            destination,
            keys,
            combine,
        } => return Err(Alone::Store(destination, keys, combine)),
        Unsorted::Move {
            source,
            destination,
            member,
        } => return Err(Alone::Move(source, destination, member)),
    })
}

/// What `SPOP` replies, its pick having answered first in `answers`:
/// the member, or nil, or an array of them.
pub(super) fn reply_popped(count: Many, answers: &[Said]) -> Result<Reply, Refusal> {
    let first = answers.first();
    let Some(Said::Values(names)) = first else {
        return Err(unexpected(first));
    };
    let mut names = names.iter().cloned().map(Reply::Bulk);
    Ok(match count {
        Many::One => names.next().unwrap_or(Reply::Nil),
        Many::Many => Reply::Array(names.collect()),
    })
}

/// What `SINTERSTORE` and its kin write: `members` in the set
/// `destination` names, in place of whatever it held.
pub(in crate::connection) fn stored(destination: &[u8], members: &BTreeSet<Vec<u8>>) -> Vec<Op> {
    let puts = members.iter().map(|member| {
        act(
            destination,
            member,
            Act::Put {
                value: Vec::new(),
                when: When::Always,
            },
        )
    });
    removals(destination).chain(puts).collect()
}

/// What `SMOVE` writes: `member` taken from the set `source` names and
/// put in the one `destination` names, which refuses the other kinds.
pub(in crate::connection) fn moving(source: &[u8], destination: &[u8], member: &[u8]) -> Vec<Op> {
    let put = Act::Put {
        value: Vec::new(),
        when: When::Always,
    };
    [
        act(source, member, Act::Take),
        act(destination, member, put),
    ]
    .into_iter()
    .chain(refusing(destination, Kind::Set))
    .collect()
}

/// A seed no one can foresee, for a draw of members.
fn seed() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// `act` on `member` of the set `name` names.
fn act(name: &[u8], member: &[u8], act: Act) -> Op {
    Op::Member {
        member: part::set(name).member(member),
        act,
    }
}

/// `ops` on the set `name` names, which refuse the other kinds.
fn writing(name: &[u8], ops: impl IntoIterator<Item = Op>) -> How {
    let refuse = refusing(name, Kind::Set);
    How::Run(ops.into_iter().chain(refuse).collect())
}

/// A read of what the key `name` holds, and then of `members` of its set.
fn reading(name: &[u8], members: impl IntoIterator<Item = Vec<u8>>) -> How {
    let set = part::set(name);
    let mut keys = Vec::with_capacity(KINDS);
    keys.extend(part::kinds(name));
    keys.extend(
        members
            .into_iter()
            .map(|member| set.member(&member).key().to_vec()),
    );
    How::Read(keys)
}

/// The members of `sets`, combined as `combine` says. A set a name does
/// not hold is empty.
pub(in crate::connection) fn combined(
    combine: Combine,
    sets: Vec<BTreeSet<Vec<u8>>>,
) -> BTreeSet<Vec<u8>> {
    let mut sets = sets.into_iter();
    let first = sets.next().unwrap_or_default();
    sets.fold(first, |kept, set| match combine {
        Combine::Inter => kept.intersection(&set).cloned().collect(),
        Combine::Union => kept.union(&set).cloned().collect(),
        Combine::Diff => kept.difference(&set).cloned().collect(),
    })
}

/// What a read of sets replies, of the `members` they combined to.
pub(in crate::connection) fn reply_gathered(
    members: BTreeSet<Vec<u8>>,
    gathered: Gathered,
) -> Reply {
    match gathered {
        Gathered::Members => Reply::Array(members.into_iter().map(Reply::Bulk).collect()),
        Gathered::Count(limit) => {
            let count = u64::try_from(members.len()).unwrap_or(u64::MAX);
            Reply::Integer(
                i64::try_from(limit.map_or(count, |most| count.min(most))).unwrap_or(i64::MAX),
            )
        }
        Gathered::Page(pattern) => {
            let page = members
                .into_iter()
                .filter(|member| {
                    pattern
                        .as_ref()
                        .is_none_or(|pattern| pattern.matches(member))
                })
                .map(Reply::Bulk)
                .collect();
            Reply::Array(vec![Reply::text("0"), Reply::Array(page)])
        }
        Gathered::Sample(sample) => sampled(
            &members.into_iter().collect::<Vec<_>>(),
            sample,
            Draw::new(seed()),
        ),
    }
}

/// What `SRANDMEMBER` replies: `members` drawn as `sample` says.
fn sampled(members: &[Vec<u8>], sample: Sample, mut draw: Draw) -> Reply {
    let count = u64::try_from(members.len()).unwrap_or(u64::MAX);
    let at = |place: u64| {
        usize::try_from(place)
            .ok()
            .and_then(|place| members.get(place))
            .cloned()
            .map(Reply::Bulk)
    };
    match sample {
        Sample::One => count
            .checked_sub(1)
            .and_then(|last| at(draw.upto(last)))
            .unwrap_or(Reply::Nil),
        Sample::Distinct(take) => Reply::Array(
            draw.places(count, take)
                .into_iter()
                .filter_map(at)
                .collect(),
        ),
        Sample::Repeated(take) => {
            Reply::Array(count.checked_sub(1).map_or_else(Vec::new, |last| {
                (0..take).filter_map(|_| at(draw.upto(last))).collect()
            }))
        }
    }
}

#[cfg(test)]
mod tests;
