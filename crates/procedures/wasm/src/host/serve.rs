//! What each host call does on the call's session.
//!
//! A procedure reaches only the keys under the prefixes its call
//! declares, and writes only when the call may: what it may not do it is
//! refused, and it writes nothing. What the shard cannot read stops the
//! call ([`Unread`]).
//!
//! A procedure of an app names keys from the app's area
//! ([`Call::area`]): the host puts the area in front of each key it is
//! given, and takes it off each key it hands back.

use std::ops::Bound;
use std::time::Duration;

use oleaph_storage::{
    Access, Answer, AppName, Bounds, Call, Calling, Deadline, End, Ends, Failure, LARGEST_MAIL,
    Lives, Mail, Method, Op, Order, Outcall, Published, Recipient, Seek, Span, Unread, When,
};

use crate::host::packed::Entry;
use crate::host::{
    Asked, Found, Message, Refusal, Request, Said, Timer, Unasked, Unfound, Unpublished, Unsent,
    Untold,
};

/// What a host call answers, once the session could read its keys.
type Served<T> = Result<Result<T, Refusal>, Unread>;

/// The value `key` holds.
pub(crate) fn get(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    key: &[u8],
) -> Served<Option<Vec<u8>>> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let key = area.rooted(key);
    if let Err(refusal) = reaches(call, &key, Reach::Read) {
        return Ok(Err(refusal));
    }
    session.value(&key).map(Ok)
}

/// Sets `key` to `value`, which lives until it `ends`: the value it held. One
/// that the call is to write in another format lives as long as it did.
pub(crate) fn put(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    key: &[u8],
    (value, ends): (Vec<u8>, Ends),
) -> Served<Option<Vec<u8>>> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let key = area.rooted(key);
    let lives = if ends == Ends::Never && call.is_to_rewrite(&key) {
        Lives::AsBefore
    } else {
        Lives::Ending(ends)
    };
    set(session, call, key, (value, lives))
}

/// Sets `key`, of the app's own, to `value`, which lives as long as the value it
/// held: that one.
pub(crate) fn replace(
    session: &mut Calling<'_, '_>,
    call: &Call,
    key: &[u8],
    value: Vec<u8>,
) -> Served<Option<Vec<u8>>> {
    let Some(area) = Area::of(call, Naming::Own) else {
        return Ok(Err(Refusal::Undeclared));
    };
    set(session, call, area.rooted(key), (value, Lives::AsBefore))
}

/// Sets `key`, named from the space, to `value`, which lives as it says: the
/// value it held.
fn set(
    session: &mut Calling<'_, '_>,
    call: &Call,
    key: Vec<u8>,
    (value, lives): (Vec<u8>, Lives),
) -> Served<Option<Vec<u8>>> {
    let op = Op::Put {
        key,
        value,
        when: When::Always,
        lives,
    };
    run(session, call, &op).map(|ran| ran.map(held))
}

/// The value each of `keys` holds.
pub(crate) fn get_many(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    keys: &[Vec<u8>],
) -> Served<Vec<Option<Vec<u8>>>> {
    let mut values = Vec::with_capacity(keys.len());
    for key in keys {
        match get(session, call, naming, key)? {
            Ok(value) => values.push(value),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    Ok(Ok(values))
}

/// Sets the key of each of `entries` to its value, which lives until it
/// `ends`: all of them, or none where one is refused.
pub(crate) fn put_many(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    (entries, ends): (Vec<Entry>, Ends),
) -> Served<()> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let refused = entries
        .iter()
        .find_map(|(key, _)| reaches(call, &area.rooted(key), Reach::Write).err());
    if let Some(refusal) = refused {
        return Ok(Err(refusal));
    }
    for (key, value) in entries {
        if let Err(refusal) = put(session, call, naming, &key, (value, ends))? {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok(()))
}

/// Removes `key`: the value it held.
pub(crate) fn take(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    key: &[u8],
) -> Served<Option<Vec<u8>>> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let key = area.rooted(key);
    run(session, call, &Op::Take { key }).map(|ran| ran.map(held))
}

/// Adds `by` to the integer `key` holds: the sum.
pub(crate) fn add(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    key: &[u8],
    by: i64,
) -> Served<i64> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let op = Op::Add {
        key: area.rooted(key),
        by,
        within: Bounds::ANY,
    };
    run(session, call, &op).map(|ran| ran.map(|sum| integer(&sum)))
}

/// Keys from `start` up to `end`, or past every key, at most `limit`
/// of them.
pub(crate) struct Within {
    start: Vec<u8>,
    end: Option<Vec<u8>>,
    limit: u32,
}

impl Within {
    /// At most `limit` keys from `start` up to `end`.
    pub(crate) const fn new(start: Vec<u8>, end: Option<Vec<u8>>, limit: u32) -> Self {
        Self { start, end, limit }
    }
}

/// The keys `within` asks for, the first in `order`, with their values.
pub(crate) fn entries(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    (order, within): (Order, &Within),
) -> Served<Vec<(Vec<u8>, Vec<u8>)>> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let first = area.rooted(&within.start);
    let past = area.end(within.end.as_deref());
    let (start, end) = (Bound::Included(first.as_slice()), past.bound());
    if !call.declares_between(start, end) {
        return Ok(Err(Refusal::Undeclared));
    }
    let most = u64::from(within.limit);
    let keys = session.first(order, (start, end), most)?;
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(value) = session.value(&key)? {
            entries.push((area.unrooted(key), value));
        }
    }
    Ok(Ok(entries))
}

/// Removes the first keys that `within` asks for: how many held a value.
pub(crate) fn remove_entries(
    session: &mut Calling<'_, '_>,
    call: &Call,
    naming: Naming,
    within: &Within,
) -> Served<u32> {
    let Some(area) = Area::of(call, naming) else {
        return Ok(Err(Refusal::Undeclared));
    };
    let first = area.rooted(&within.start);
    let past = area.end(within.end.as_deref());
    let (start, end) = (Bound::Included(first.as_slice()), past.bound());
    if !call.declares_between(start, end) {
        return Ok(Err(Refusal::Undeclared));
    }
    // Refused also where there is nothing to remove.
    if call.access() == Access::Read {
        return Ok(Err(Refusal::ReadOnly));
    }
    let mut removed = 0_u32;
    for key in session.keys(start, end, 0, u64::from(within.limit))? {
        match run(session, call, &Op::Take { key })? {
            Ok(answer) => removed = removed.saturating_add(held(answer).map_or(0, |_| 1)),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    Ok(Ok(removed))
}

/// What `query` finds, best first, among the keys `within` names from the
/// call's area.
pub(crate) fn find(
    session: &Calling<'_, '_>,
    call: &Call,
    query: String,
    within: &Within,
) -> Result<Vec<Found>, Unfound> {
    if call.access() == Access::Write {
        return Err(Unfound::Writing);
    }
    let area = Area::own(call);
    let first = area.rooted(&within.start);
    let past = area.end(within.end.as_deref());
    if !call.declares_between(Bound::Included(first.as_slice()), past.bound()) {
        return Err(Unfound::Undeclared);
    }
    // Keys that end before they start are none.
    let Some(span) = Span::new(first, past) else {
        return Ok(Vec::new());
    };
    let most = u16::try_from(within.limit).unwrap_or(u16::MAX);
    let hits = session
        .seek(&Seek::new(query, span, most))
        .ok_or(Unfound::Unindexed)?;
    let named = hits.into_iter().map(|hit| Found {
        key: area.unrooted(hit.key().to_vec()),
        passage: hit.passage(),
        text: hit.text().to_owned(),
        score: hit.score(),
    });
    Ok(named.collect())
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
    let (request, handling) = apart(request);
    session.call_out(handling.of(Recipient::Web(request)));
    Ok(())
}

/// Asks for `request` of the program of `daemon` once the call's writes
/// apply, unless the call may not write, no daemon may have that name, or
/// the request is too large. It waits for `within` milliseconds, if that
/// says how many.
pub(crate) fn ask(
    session: &mut Calling<'_, '_>,
    call: &Call,
    (daemon, request): (&str, Request),
    within: Option<u64>,
) -> Result<(), Unasked> {
    if call.access() == Access::Read {
        return Err(Unasked::ReadOnly);
    }
    let daemon = daemon.parse().map_err(|_| Unasked::Misnamed)?;
    let (request, handling) = apart(request);
    let mail = Mail::new(daemon, request);
    if mail.size() > LARGEST_MAIL {
        return Err(Unasked::TooLarge);
    }
    let mail = match within {
        Some(millis) => mail.within(Duration::from_millis(millis)),
        None => mail,
    };
    session.call_out(handling.of(Recipient::Daemon(mail)));
    Ok(())
}

/// What takes the answer to an outcall.
struct Handling {
    handler: String,
    prefixes: Vec<Vec<u8>>,
    context: Vec<u8>,
}

impl Handling {
    /// The outcall `to` whose answer it takes.
    fn of(self, to: Recipient) -> Outcall {
        Outcall::to(to, self.handler.as_bytes())
            .with_prefixes(self.prefixes)
            .with_context(self.context)
    }
}

/// What `request` asks for, and what takes the answer.
fn apart(request: Request) -> (oleaph_storage::Request, Handling) {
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
    let asked = oleaph_storage::Request::new(method, &request.url, request.limit)
        .with_headers(headers)
        .with_body(request.body);
    let handling = Handling {
        handler: request.handler,
        prefixes: request.prefixes,
        context: request.context,
    };
    (asked, handling)
}

/// Sends `message` once the call's writes apply, unless the call may not
/// write or the message names no app that may be.
pub(crate) fn tell(
    session: &mut Calling<'_, '_>,
    call: &Call,
    message: Message,
) -> Result<(), Untold> {
    if call.access() == Access::Read {
        return Err(Untold::ReadOnly);
    }
    let app: AppName = message.app.parse().map_err(|_| Untold::Misnamed)?;
    let told = oleaph_storage::Message::new(
        app,
        message.procedure.as_bytes(),
        message.keys,
        message.args,
    );
    session.call_out(
        Outcall::to(Recipient::App(told), message.handler.as_bytes())
            .with_prefixes(message.prefixes)
            .with_context(message.context),
    );
    Ok(())
}

/// Sets `timer` once the call's writes apply, unless the call may not
/// write.
pub(crate) fn schedule(
    session: &mut Calling<'_, '_>,
    call: &Call,
    timer: Timer,
) -> Result<(), Unsent> {
    if call.access() == Access::Read {
        return Err(Unsent::ReadOnly);
    }
    session.call_out(
        Outcall::to(
            Recipient::Later(Deadline::from_millis(timer.at)),
            timer.handler.as_bytes(),
        )
        .with_prefixes(timer.prefixes)
        .with_context(timer.context),
    );
    Ok(())
}

/// Publishes `said` on `channel` of the call's app once its writes
/// apply, unless the call may not write.
pub(crate) fn publish(
    session: &mut Calling<'_, '_>,
    call: &Call,
    channel: &str,
    said: Said,
) -> Result<(), Unpublished> {
    if call.access() == Access::Read {
        return Err(Unpublished::ReadOnly);
    }
    let said = match said {
        Said::Text(text) => oleaph_storage::Said::Text(text.into()),
        Said::Binary(bytes) => oleaph_storage::Said::Bytes(bytes.into()),
    };
    session.publish(Published::new(channel, said));
    Ok(())
}

/// Runs `op`, which writes its key, on the session.
fn run(session: &mut Calling<'_, '_>, call: &Call, op: &Op) -> Served<Answer> {
    if let Err(refusal) = reaches(call, op.key(), Reach::Write) {
        return Ok(Err(refusal));
    }
    Ok(session.run(op)?.map_err(Refusal::from))
}

/// How a host call names keys: from the call's app's area, as the
/// `keys` interface does, or as they are, outside it, as `shared` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Naming {
    Own,
    Shared,
}

/// What a call names its keys from: its app's area, or nothing.
struct Area(Vec<u8>);

impl Area {
    /// What `call` names keys from as `naming` says: none for a call by
    /// digest that names keys outside an area, which it has not.
    fn of(call: &Call, naming: Naming) -> Option<Self> {
        match (naming, call.area()) {
            (Naming::Own, _) => Some(Self::own(call)),
            (Naming::Shared, Some(_)) => Some(Self(Vec::new())),
            (Naming::Shared, None) => None,
        }
    }

    /// The area of `call`'s app, or nothing for a call by digest.
    fn own(call: &Call) -> Self {
        Self(call.area().unwrap_or_default())
    }

    /// The key `key` names from the area.
    fn rooted(&self, key: &[u8]) -> Vec<u8> {
        [self.0.as_slice(), key].concat()
    }

    /// Where keys up to `end`, named from the area, end: past the
    /// area's keys when there is no `end`.
    fn end(&self, end: Option<&[u8]>) -> End {
        end.map_or_else(
            || End::past_prefix(&self.0),
            |end| End::Before(self.rooted(end)),
        )
    }

    /// `key`, of the area, named from it.
    fn unrooted(&self, key: Vec<u8>) -> Vec<u8> {
        let mut key = key;
        if key.starts_with(&self.0) {
            let _area = key.drain(..self.0.len());
        }
        key
    }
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
