//! What each host call does on the call's session.
//!
//! A procedure reaches only the keys under the prefixes its call
//! declares, and writes only when the call may: what it may not do it is
//! refused, and it writes nothing. What the shard cannot read stops the
//! call ([`Unread`]).

use std::ops::Bound;

use oleaph_storage::{
    Access, Answer, Bounds, Call, Calling, Ends, Failure, Lives, Method, Op, Outcall, Unread, When,
};

use crate::host::{Asked, Refusal, Request, Unsent};

/// What a host call answers, once the session could read its keys.
type Served<T> = Result<Result<T, Refusal>, Unread>;

/// The value `key` holds.
pub(crate) fn get(
    session: &mut Calling<'_, '_>,
    call: &Call,
    key: &[u8],
) -> Served<Option<Vec<u8>>> {
    if let Err(refusal) = reaches(call, key, Reach::Read) {
        return Ok(Err(refusal));
    }
    session.value(key).map(Ok)
}

/// Sets `key` to `value`, lasting: the value it held.
pub(crate) fn put(
    session: &mut Calling<'_, '_>,
    call: &Call,
    key: Vec<u8>,
    value: Vec<u8>,
) -> Served<Option<Vec<u8>>> {
    let op = Op::Put {
        key,
        value,
        when: When::Always,
        lives: Lives::Ending(Ends::Never),
    };
    run(session, call, &op).map(|ran| ran.map(held))
}

/// Removes `key`: the value it held.
pub(crate) fn take(
    session: &mut Calling<'_, '_>,
    call: &Call,
    key: Vec<u8>,
) -> Served<Option<Vec<u8>>> {
    run(session, call, &Op::Take { key }).map(|ran| ran.map(held))
}

/// Adds `by` to the integer `key` holds: the sum.
pub(crate) fn add(
    session: &mut Calling<'_, '_>,
    call: &Call,
    key: Vec<u8>,
    by: i64,
) -> Served<i64> {
    let op = Op::Add {
        key,
        by,
        within: Bounds::ANY,
    };
    run(session, call, &op).map(|ran| ran.map(|sum| integer(&sum)))
}

/// Keys from `start` up to `end`, or past every key, the first `limit`
/// of them.
pub(crate) struct Within {
    start: Vec<u8>,
    end: Option<Vec<u8>>,
    limit: u32,
}

impl Within {
    /// The first `limit` keys from `start` up to `end`.
    pub(crate) const fn new(start: Vec<u8>, end: Option<Vec<u8>>, limit: u32) -> Self {
        Self { start, end, limit }
    }

    /// Where the keys end.
    fn end(&self) -> Bound<&[u8]> {
        self.end
            .as_deref()
            .map_or(Bound::Unbounded, Bound::Excluded)
    }
}

/// The keys `within` asks for, with their values.
pub(crate) fn entries(
    session: &mut Calling<'_, '_>,
    call: &Call,
    within: &Within,
) -> Served<Vec<(Vec<u8>, Vec<u8>)>> {
    let start = Bound::Included(within.start.as_slice());
    if !call.declares_between(start, within.end()) {
        return Ok(Err(Refusal::Undeclared));
    }
    let keys = session.keys(start, within.end(), u64::from(within.limit))?;
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(value) = session.value(&key)? {
            entries.push((key, value));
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

/// Whether `call` lets a host call reach `key` so.
fn reaches(call: &Call, key: &[u8], reach: Reach) -> Result<(), Refusal> {
    if !call.declares(key) {
        return Err(Refusal::Undeclared);
    }
    match (reach, call.access()) {
        (Reach::Write, Access::Read) => Err(Refusal::ReadOnly),
        _ => Ok(()),
    }
}

/// Asks for `request` once the call's writes apply, unless the call
/// may not write.
pub(crate) fn send(
    session: &mut Calling<'_, '_>,
    call: &Call,
    request: Request,
) -> Result<(), Unsent> {
    if call.access() == Access::Read {
        return Err(Unsent::ReadOnly);
    }
    let method = match request.method {
        Asked::Get => Method::Get,
        Asked::Head => Method::Head,
        Asked::Post => Method::Post,
        Asked::Put => Method::Put,
        Asked::Patch => Method::Patch,
        Asked::Delete => Method::Delete,
    };
    let headers = request
        .headers
        .into_iter()
        .map(|(name, value)| (name.into_boxed_str(), value))
        .collect();
    session.call_out(
        Outcall::new(
            method,
            &request.url,
            request.limit,
            request.handler.as_bytes(),
        )
        .with_headers(headers)
        .with_body(request.body)
        .with_prefixes(request.prefixes)
        .with_context(request.context),
    );
    Ok(())
}

/// Runs `op`, which writes its key, on the session.
fn run(session: &mut Calling<'_, '_>, call: &Call, op: &Op) -> Served<Answer> {
    if let Err(refusal) = reaches(call, op.key(), Reach::Write) {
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
