//! What each host call does on the call's session.
//!
//! A procedure reaches only the names its call declares, and writes only
//! when the call may: what it may not do it is refused, and it writes
//! nothing. What the shard cannot read stops the call ([`Unread`]).

use std::ops::Bound;

use oleaph_storage::{
    Access, Answer, Bounds, Call, Calling, Ends, Failure, Lives, Op, Unread, When, group,
};

use crate::host::Refusal;

/// What a host call answers, once the session could read its keys.
type Served<T> = Result<Result<T, Refusal>, Unread>;

/// The value `rest` of `name` holds.
pub(crate) fn get(
    session: &mut Calling<'_, '_>,
    call: &Call,
    name: &[u8],
    rest: &[u8],
) -> Served<Option<Vec<u8>>> {
    if let Err(refusal) = reaches(call, name, Reach::Read) {
        return Ok(Err(refusal));
    }
    session.value(&group::key(name, rest)).map(Ok)
}

/// Sets `rest` of `name` to `value`, lasting: the value it held.
pub(crate) fn put(
    session: &mut Calling<'_, '_>,
    call: &Call,
    name: &[u8],
    rest: &[u8],
    value: Vec<u8>,
) -> Served<Option<Vec<u8>>> {
    let op = Op::Put {
        key: group::key(name, rest),
        value,
        when: When::Always,
        lives: Lives::Ending(Ends::Never),
    };
    run(session, call, name, &op).map(|ran| ran.map(held))
}

/// Removes `rest` of `name`: the value it held.
pub(crate) fn take(
    session: &mut Calling<'_, '_>,
    call: &Call,
    name: &[u8],
    rest: &[u8],
) -> Served<Option<Vec<u8>>> {
    let op = Op::Take {
        key: group::key(name, rest),
    };
    run(session, call, name, &op).map(|ran| ran.map(held))
}

/// Adds `by` to the integer `rest` of `name` holds: the sum.
pub(crate) fn add(
    session: &mut Calling<'_, '_>,
    call: &Call,
    name: &[u8],
    rest: &[u8],
    by: i64,
) -> Served<i64> {
    let op = Op::Add {
        key: group::key(name, rest),
        by,
        within: Bounds::ANY,
    };
    run(session, call, name, &op).map(|ran| ran.map(|sum| integer(&sum)))
}

/// Keys of one name: from `start` up to `end`, or to the name's last,
/// the first `limit` of them.
pub(crate) struct Within {
    name: Vec<u8>,
    start: Vec<u8>,
    end: Option<Vec<u8>>,
    limit: u32,
}

impl Within {
    /// The first `limit` keys of `name` from `start` up to `end`.
    pub(crate) const fn new(
        name: Vec<u8>,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Self {
        Self {
            name,
            start,
            end,
            limit,
        }
    }
}

/// The keys `within` asks for, with their values: each as its rest.
pub(crate) fn entries(
    session: &mut Calling<'_, '_>,
    call: &Call,
    within: &Within,
) -> Served<Vec<(Vec<u8>, Vec<u8>)>> {
    let name = within.name.as_slice();
    if let Err(refusal) = reaches(call, name, Reach::Read) {
        return Ok(Err(refusal));
    }
    let prefix = group::prefix(name);
    let first = group::key(name, &within.start);
    let past = within
        .end
        .as_ref()
        .map_or_else(|| group::end(name), |end| group::key(name, end));
    let keys = session.keys(
        Bound::Included(&first),
        Bound::Excluded(&past),
        u64::from(within.limit),
    )?;
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(value) = session.value(&key)?
            && let Some(rest) = key.strip_prefix(prefix.as_slice())
        {
            entries.push((rest.to_vec(), value));
        }
    }
    Ok(Ok(entries))
}

/// Whether a host call reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Read,
    Write,
}

/// Whether `call` lets a host call reach `name` so.
fn reaches(call: &Call, name: &[u8], reach: Reach) -> Result<(), Refusal> {
    if !call.keys().iter().any(|declared| declared == name) {
        return Err(Refusal::Undeclared);
    }
    match (reach, call.access()) {
        (Reach::Write, Access::Read) => Err(Refusal::ReadOnly),
        _ => Ok(()),
    }
}

/// Runs `op`, which writes `name`, on the session.
fn run(session: &mut Calling<'_, '_>, call: &Call, name: &[u8], op: &Op) -> Served<Answer> {
    if let Err(refusal) = reaches(call, name, Reach::Write) {
        return Ok(Err(refusal));
    }
    Ok(session.run(op)?.map_err(Refusal::from))
}

/// The value a put or a take answers: the one the key held.
fn held(answer: Answer) -> Option<Vec<u8>> {
    match answer {
        Answer::Value(value) => value,
        Answer::Integer(_) | Answer::Lifetime { .. } | Answer::Values(_) | _ => None,
    }
}

/// The sum an add answers.
const fn integer(answer: &Answer) -> i64 {
    match answer {
        Answer::Integer(sum) => *sum,
        Answer::Value(_) | Answer::Lifetime { .. } | Answer::Values(_) | _ => 0,
    }
}

impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NotInteger(_) => Self::NotAnInteger,
            Failure::Overflow(_) | _ => Self::Overflow,
        }
    }
}
