//! Calls of a shard's apps that are not done yet: they await the answers to
//! requests to the web, or wait for others that do.
//!
//! A call comes to nothing where it stops, and runs again from its start once
//! the answers are there. If what it touched changed meanwhile, a request that
//! cannot be taken back, such as a payment, was for nothing. So calls that
//! would change that wait until it is done. That is
//! `specs/payments/ledger.qnt`, whose words the names here follow.
//!
//! All of it is of the state of the shard, so that every member holds the same
//! calls at the same height, and runs them again there.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use std::{io, mem};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_levels::Release;
use oleaph_shard::Shard;
use oleaph_storage::{
    Abort, Answers as Heard, AppName, Call, Claims, Deadline, Delivery, Kept, LogEntry, MessageId,
    OutcallId, Outcalled, Prefix, Request, Span, Touches, TxnId, Unanswered, Version, Wanted,
};

use super::answers::{Answers, Question};
use crate::committee::Committee;
use crate::order::IngressId;
use crate::replica::certified::{call_content, read_sent};
use crate::replica::pieces::{Handed, Piece};
use crate::replica::rules::shared::Tenant;
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// How long a call may take, with all that it waits for. Whoever made it asks
/// for its receipt until its ingress expires, which is a minute after it was
/// made.
const LASTS: Duration = Duration::from_secs(30);

/// How long before its ingress expires a call is done at the latest.
const SPARE: Duration = Duration::from_secs(5);

/// What had the shard make a call, and is to hear what it came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Origin {
    /// This ingress, which expires then.
    Ingress(IngressId, Time),
    /// The same, which has the call's requests sent for a call across shards, of
    /// this transaction if that holds its keys meanwhile. It does not run here.
    Apart(IngressId, Time, Option<TxnId>),
    /// What this outcall came to, which the call hands to its handler.
    Answer(OutcallId),
    /// This outcall, a message that the call delivers.
    Message(OutcallId),
    /// The same, which another shard's app sent as this.
    Brought(OutcallId),
    /// The timer under this key, of a space that shares the shard, which holds it
    /// until the call is done.
    Timer(Vec<u8>),
}

/// The tags of an [`Origin`].
const INGRESS: u8 = 0;
const ANSWER: u8 = 1;
const MESSAGE: u8 = 2;
const BROUGHT: u8 = 3;
const TIMER: u8 = 4;
const APART: u8 = 5;

impl Origin {
    /// Whether the shard, or another, keeps what had the call made until it is
    /// told what that came to.
    const fn stays(&self) -> bool {
        !matches!(self, Self::Ingress(..) | Self::Apart(..))
    }

    /// Until when `call`, made for it at `now`, may take. Nobody asks for what
    /// came of one that an ingress did not bring, so that one has its time from
    /// its first request on.
    fn until(&self, call: &Call, now: Deadline) -> Deadline {
        if let Self::Ingress(_, expiry) | Self::Apart(_, expiry, _) = self {
            let spare = u64::try_from(SPARE.as_nanos()).unwrap_or(u64::MAX);
            let expiry = Deadline::from_nanos(expiry.get().saturating_sub(spare));
            return now.after(LASTS).min(expiry);
        }
        let delivery = call.delivery();
        delivery.map_or(Deadline::MAX, Delivery::until)
    }

    /// Appends its tag, and then `id [32] | expiry u64` of an ingress, and
    /// `0`, or `1 | id u128` of a transaction that is for one, `version u64 | index
    /// u32` of an outcall, or the key of a timer, length prefixed.
    fn encode(&self, out: &mut Vec<u8>) {
        let (tag, id) = match self {
            Self::Ingress(id, expiry) => {
                out.push(INGRESS);
                out.extend_from_slice(id.as_bytes());
                out.extend_from_slice(&expiry.get().to_le_bytes());
                return;
            }
            Self::Apart(id, expiry, txn) => {
                out.push(APART);
                out.extend_from_slice(id.as_bytes());
                out.extend_from_slice(&expiry.get().to_le_bytes());
                put_txn(out, *txn);
                return;
            }
            Self::Timer(key) => {
                out.push(TIMER);
                // The shard holds something under it, so it is not too long.
                let _key = put_bytes(out, key);
                return;
            }
            Self::Answer(id) => (ANSWER, id),
            Self::Message(id) => (MESSAGE, id),
            Self::Brought(id) => (BROUGHT, id),
        };
        let (at, index) = id.parts();
        out.push(tag);
        out.extend_from_slice(&at.get().to_le_bytes());
        out.extend_from_slice(&index.to_le_bytes());
    }

    /// Reads what [`Origin::encode`] wrote off `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let outcall = |from: &mut Reader<'_>| {
            let at = Version::new(from.read()?);
            Ok(OutcallId::new(at, from.read()?))
        };
        Ok(match reader.read::<u8>()? {
            INGRESS => Self::Ingress(IngressId::new(reader.read()?), Time::new(reader.read()?)),
            APART => Self::Apart(
                IngressId::new(reader.read()?),
                Time::new(reader.read()?),
                read_txn(reader)?,
            ),
            ANSWER => Self::Answer(outcall(reader)?),
            MESSAGE => Self::Message(outcall(reader)?),
            BROUGHT => Self::Brought(outcall(reader)?),
            TIMER => Self::Timer(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Appends `0`, or `1 | id u128` of `txn`.
pub(super) fn put_txn(out: &mut Vec<u8>, txn: Option<TxnId>) {
    out.push(u8::from(txn.is_some()));
    if let Some(txn) = txn {
        out.extend_from_slice(&txn.get().to_le_bytes());
    }
}

/// Reads what [`put_txn`] wrote off `reader`.
pub(super) fn read_txn(reader: &mut Reader<'_>) -> Result<Option<TxnId>, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(None),
        1 => Ok(Some(TxnId::new(reader.read()?))),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Why a call is not done.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// It waits for others, or to run again with the answers that came: not
    /// before this moment has passed.
    Waiting(Option<Deadline>),
    /// It awaits the answers to these requests, which it stopped for at this
    /// version.
    Asking(Version, Box<Wanted>),
}

/// The tags of a [`Stage`].
const WAITING: u8 = 0;
const RESTING: u8 = 1;
const ASKING: u8 = 2;

/// A call that is not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Halted {
    origin: Origin,
    call: Call,
    until: Deadline,
    /// What it touched as it last ran.
    touches: Touches,
    /// What is held for it: what it had touched as it last asked for what
    /// cannot be taken back.
    held: Option<Touches>,
    stage: Stage,
    /// How many bytes it has room for, once it is kept.
    room: Option<usize>,
    handed: Handed,
}

impl Halted {
    /// `call`, made for `origin` at `now`, which is to run.
    pub(crate) fn new(origin: Origin, call: Call, now: Deadline) -> Self {
        Self {
            until: origin.until(&call, now),
            origin,
            call,
            touches: Touches::default(),
            held: None,
            stage: Stage::Waiting(None),
            room: None,
            handed: Handed::default(),
        }
    }

    /// The ingress it was made for, and when that expires, if it is of one.
    pub(crate) const fn ingress(&self) -> Option<(IngressId, Time)> {
        match self.origin {
            Origin::Ingress(id, expiry) | Origin::Apart(id, expiry, _) => Some((id, expiry)),
            Origin::Answer(_) | Origin::Message(_) | Origin::Brought(_) | Origin::Timer(_) => None,
        }
    }

    /// The outcall of an app here whose handler hears nothing else until it is
    /// done.
    const fn outcall(&self) -> Option<OutcallId> {
        match self.origin {
            Origin::Answer(id) | Origin::Message(id) => Some(id),
            Origin::Ingress(..) | Origin::Apart(..) | Origin::Brought(_) | Origin::Timer(_) => None,
        }
    }

    /// Whether it is for the timer under `key` of the space of `area`.
    fn is_of_timer(&self, (area, key): (&Prefix, &[u8])) -> bool {
        self.is_of_area(area) && matches!(&self.origin, Origin::Timer(own) if own == key)
    }

    /// Whether it delivers the message `id`.
    fn delivers(&self, id: MessageId) -> bool {
        let delivery = self.call.delivery();
        delivery.is_some_and(|delivery| delivery.id() == id)
    }

    /// What it was made for.
    pub(crate) fn origin(&self) -> Origin {
        self.origin.clone()
    }

    /// The call, with the answers that came.
    pub(crate) fn call(&self) -> Call {
        self.call.clone()
    }

    /// The app that it is a call of, if it is of one.
    pub(crate) const fn app_name(&self) -> Option<&AppName> {
        self.call.app_name()
    }

    /// The area of the space it is of, if that shares the shard.
    pub(crate) fn area(&self) -> Option<&Prefix> {
        self.call.place()
    }

    /// The space it is of, if that shares the shard.
    pub(crate) fn tenant(&self) -> Option<Tenant> {
        self.area().and_then(Tenant::placed)
    }

    /// Whether it is of the space of `area`.
    fn is_of_area(&self, area: &Prefix) -> bool {
        self.area() == Some(area)
    }

    /// Whether `here` holds all the keys it may touch, or the first of one that
    /// runs across shards.
    fn fits(&self, here: &Shard) -> bool {
        if self.is_apart() {
            here.keys().contains(&self.call.home())
        } else {
            self.call.fits(here.keys())
        }
    }

    /// The same, which is to take no longer than `until`, if its call began
    /// before.
    pub(crate) fn lasting(self, until: Option<Deadline>) -> Self {
        let until = until.map_or(self.until, |until| until.min(self.until));
        Self { until, ..self }
    }

    /// Until when it may take.
    pub(crate) const fn until(&self) -> Deadline {
        self.until
    }

    /// Whether it runs across shards, and has its requests sent here.
    const fn is_apart(&self) -> bool {
        matches!(self.origin, Origin::Apart(..))
    }

    /// Whether it does, and is a call that `is_it` says so of.
    fn is_apart_of(&self, is_it: impl Fn(&Call) -> bool) -> bool {
        self.is_apart() && is_it(&self.call)
    }

    /// Whether it is of `txn`, which holds its keys.
    fn is_of_txn(&self, txn: TxnId) -> bool {
        matches!(self.origin, Origin::Apart(_, _, Some(own)) if own == txn)
    }

    /// Whether it may touch a key of `span`.
    fn is_for(&self, span: &Span) -> bool {
        self.call.spans().any(|own| own.overlaps(span))
    }

    /// Whether what had it made has it made again if nothing comes of it, and it
    /// asked for nothing that it would ask for again.
    pub(crate) fn goes_again(&self) -> bool {
        self.origin.stays() && !self.has_asked()
    }

    /// Whether it asked for anything before.
    pub(crate) fn has_asked(&self) -> bool {
        let answers = self.call.answers();
        answers.is_some_and(|answers| answers.began().is_some())
    }

    /// Why it comes to nothing if it cannot go on: whoever made one that asked
    /// before is not to make it again, as it would ask again.
    pub(crate) fn refusal(&self) -> Abort {
        if self.has_asked() {
            Abort::Wanting
        } else {
            Abort::Crowded
        }
    }

    /// Whether it is to take no longer at `now`.
    pub(crate) fn is_over(&self, now: Deadline) -> bool {
        self.until <= now
    }

    /// Whether keys are held for it, as it asked for what cannot be taken back.
    pub(crate) const fn holds(&self) -> bool {
        self.held.is_some()
    }

    /// Whether a key is held for it that `reaches` says another wants.
    fn holds_any(&self, reaches: impl Fn(&[u8]) -> bool) -> bool {
        let mut held = self.held.iter().flat_map(Touches::written);
        held.any(reaches)
    }

    /// Has `claims` say what is held for it, at `place`.
    fn claim(&self, claims: &mut Claims, place: u64) {
        if let Some(held) = &self.held {
            claims.hold(place, held);
        }
    }

    /// Has `claims` say so no more.
    fn release(&self, claims: &mut Claims, place: u64) {
        if let Some(held) = &self.held {
            claims.release(place, held);
        }
    }

    /// What is to be logged of it, which ran with `kept` at `now` and touched
    /// `touches`, if it wrote something only after it paid.
    pub(crate) fn late(&self, kept: &Kept, now: Deadline, touches: &Touches) -> Option<LogEntry> {
        let held = self.held.as_ref()?;
        kept.late((&self.call, now), (touches, held))
    }

    /// The same, which waits for others, having `touched` this.
    pub(crate) fn waiting(self, touched: Touches) -> Self {
        Self {
            touches: touched,
            stage: Stage::Waiting(None),
            handed: Handed::default(),
            ..self
        }
    }

    /// The same, which is to run again at a later height than that of `now`.
    pub(crate) fn resting(self, now: Deadline) -> Self {
        Self {
            stage: Stage::Waiting(Some(now)),
            handed: Handed::default(),
            ..self
        }
    }

    /// The same, which stopped at the version `at`, at the moment `now`, for
    /// `wanted`, having `touched` this: `None` when that is more than a call may
    /// ask for.
    pub(crate) fn asking(
        self,
        ((at, now), wanted): ((Version, Deadline), Wanted),
        touched: Touches,
    ) -> Option<Self> {
        let until = if self.has_asked() {
            self.until
        } else {
            self.until.min(now.after(LASTS))
        };
        let answers = self.call.answers().cloned().unwrap_or_default();
        let answers = answers.after(&wanted)?;
        // A part that is prepared holds the keys of one across shards.
        let held = if wanted.only_reads() || self.is_apart() {
            self.held
        } else {
            Some(touched)
        };
        Some(Self {
            until,
            call: self.call.hearing(answers),
            held,
            stage: Stage::Asking(at, Box::new(wanted)),
            handed: Handed::default(),
            ..self
        })
    }

    /// The requests it awaits the answers to, each with its question.
    fn questions(&self) -> impl Iterator<Item = (Question, Request)> + '_ {
        let asked = match &self.stage {
            Stage::Asking(at, wanted) => Some((*at, wanted)),
            Stage::Waiting(_) => None,
        };
        asked.into_iter().flat_map(|(at, wanted)| {
            let tenant = self.tenant();
            wanted
                .requests()
                .zip(0_u32..)
                .map(move |((_, name, request), nth)| {
                    let id = OutcallId::new(at, nth);
                    (Question::of_call((tenant, name), id), request.clone())
                })
        })
    }

    /// What its requests were answered, once all are or it is to take no
    /// longer at `now`, as `verdict` has it of each: those that were not are
    /// told so.
    fn heard(
        &self,
        now: Deadline,
        verdict: impl Fn(&Question) -> Option<Outcalled>,
    ) -> Option<Vec<Outcalled>> {
        if self.waits() {
            return None;
        }
        let late = |question: &Question| {
            let is_over = self.is_over(now);
            is_over.then(|| question.untold(Unanswered::TimedOut))
        };
        let answers = self.questions();
        answers
            .map(|(question, _)| verdict(&question).or_else(|| late(&question)))
            .collect()
    }

    /// The same, with `heard`, what its requests were answered by `now`, in
    /// their order: it is to run again.
    fn hearing(mut self, heard: Vec<Outcalled>, now: Deadline) -> Self {
        let Stage::Asking(_, wanted) = &self.stage else {
            return self;
        };
        let mut answers: Heard = self.call.answers().cloned().unwrap_or_default();
        let wants = wanted.requests().map(|(want, _, _)| want);
        answers.extend(
            wants
                .zip(heard)
                .map(|(want, outcalled)| (want, now, outcalled)),
        );
        self.call = self.call.hearing(answers);
        self.stage = Stage::Waiting(None);
        // What it touches now is not known before it runs, and it holds what it
        // did.
        self.touches = Touches::default();
        self.handed = Handed::default();
        let _had = self.settle();
        self
    }

    /// Whether it may run at `now`, if `is_free` says that nothing is in the way of
    /// what it touched as it last ran: it does once it is to take no longer.
    fn goes(&self, now: Deadline, is_free: impl FnOnce(&Touches) -> bool) -> bool {
        let Stage::Waiting(since) = &self.stage else {
            return false;
        };
        self.is_over(now) || (since.is_none_or(|since| since < now) && is_free(&self.touches))
    }

    /// The first moment that it has something to do at, if `is_free` says so as
    /// for [`Halted::goes`]. One that is answered does it at the height that
    /// brings that.
    fn due(&self, is_free: impl FnOnce(&Touches) -> bool) -> Deadline {
        let own = match &self.stage {
            Stage::Waiting(Some(since)) => Some(since.next()),
            Stage::Waiting(None) => is_free(&self.touches).then_some(Deadline::ZERO),
            Stage::Asking(..) => None,
        };
        own.map_or(self.until, |own| own.min(self.until))
    }

    /// Its chunk, for a checkpoint: `the origin | until u64 | the touches | 0 or 1 and what is held | the stage | the call`. The stage is
    /// tag `0`, tag `1` and the moment, or tag `2`, the version and the
    /// requests; the call is length prefixed.
    fn content(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.origin.encode(&mut bytes);
        bytes.extend_from_slice(&self.until.nanos().to_le_bytes());
        // None that came to a shard is too long to write.
        let _touches = self.touches.encode(&mut bytes);
        bytes.push(u8::from(self.held.is_some()));
        if let Some(held) = &self.held {
            let _held = held.encode(&mut bytes);
        }
        match &self.stage {
            Stage::Waiting(None) => bytes.push(WAITING),
            Stage::Waiting(Some(since)) => {
                bytes.push(RESTING);
                bytes.extend_from_slice(&since.nanos().to_le_bytes());
            }
            Stage::Asking(at, wanted) => {
                bytes.push(ASKING);
                bytes.extend_from_slice(&at.get().to_le_bytes());
                let _wanted = wanted.encode(&mut bytes);
            }
        }
        let _call = put_bytes(&mut bytes, &call_content(self.call.clone()));
        bytes
    }

    /// Reads what [`Halted::content`] wrote, all of `content`.
    fn read(content: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(content);
        let origin = Origin::decode(&mut reader)?;
        let until = Deadline::from_nanos(reader.read()?);
        let touches = Touches::decode(&mut reader)?;
        let held = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Touches::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let stage = match reader.read::<u8>()? {
            WAITING => Stage::Waiting(None),
            RESTING => Stage::Waiting(Some(Deadline::from_nanos(reader.read()?))),
            ASKING => {
                let at = Version::new(reader.read()?);
                Stage::Asking(at, Box::new(Wanted::decode(&mut reader)?))
            }
            other => return Err(DecodeError::Tag(other)),
        };
        let call = read_sent(Release::OURS.newest(), reader.bytes()?)?;
        reader.finish()?;
        Ok(Self {
            origin,
            call,
            until,
            touches,
            held,
            stage,
            room: Some(content.len()),
            handed: Handed::default(),
        })
    }

    /// Gives it room for the bytes that it takes now: whether it had some.
    fn settle(&mut self) -> bool {
        self.room.replace(self.content().len()).is_some()
    }

    /// Cuts its chunk, for a checkpoint.
    fn cut(&mut self) -> Piece {
        let mut handed = self.handed;
        let piece = handed.cut(|| self.content());
        self.handed = handed;
        piece
    }

    /// How many bytes it has room for.
    fn size(&self) -> usize {
        self.room.unwrap_or_default()
    }

    /// Whether it waits for others, or to run again.
    const fn waits(&self) -> bool {
        matches!(self.stage, Stage::Waiting(_))
    }
}

/// The most calls that wait on a shard.
const MOST: usize = 1024;

/// The most of one space that shares it.
const MOST_OF_EACH: usize = 128;

/// The most bytes they hold together, which a checkpoint carries.
const MOST_BYTES: usize = 64 << 20;

/// That there is no room for a call to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Crowded;

/// The calls that are not done, in the order they came to wait.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Unfinished {
    calls: BTreeMap<u64, Halted>,
    ingresses: BTreeSet<IngressId>,
    /// What is held for them, by their places.
    claims: Claims,
    bytes: usize,
}

impl Unfinished {
    /// None.
    pub(super) const fn new() -> Self {
        Self {
            calls: BTreeMap::new(),
            ingresses: BTreeSet::new(),
            claims: Claims::new(),
            bytes: 0,
        }
    }

    /// Whether any call waits: then one that is to run may have to, too.
    pub(super) fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Whether the call of ingress `id` is one of them.
    pub(super) fn has(&self, id: IngressId) -> bool {
        self.ingresses.contains(&id)
    }

    /// The outcalls of the shard's apps that they are for: nothing more is done for
    /// those until they are done.
    pub(super) fn outcalls(&self) -> BTreeSet<OutcallId> {
        self.calls.values().filter_map(Halted::outcall).collect()
    }

    /// Whether one of them is for the outcall `id` of an app of the shard.
    pub(super) fn is_of(&self, id: OutcallId) -> bool {
        let mut outcalls = self.calls.values().filter_map(Halted::outcall);
        outcalls.any(|outcall| outcall == id)
    }

    /// Whether one of them is for the timer under this key, of the space of this
    /// area.
    pub(super) fn fires(&self, timer: (&Prefix, &[u8])) -> bool {
        let mut calls = self.calls.values();
        calls.any(|halted| halted.is_of_timer(timer))
    }

    /// Whether one of them is a call across shards that `is_it` says so of.
    pub(super) fn asks_apart(&self, is_it: impl Fn(&Call) -> bool) -> bool {
        let mut calls = self.calls.values();
        calls.any(|halted| halted.is_apart_of(&is_it))
    }

    /// Whether one of them is of `txn`, which holds its keys.
    pub(super) fn is_of_txn(&self, txn: TxnId) -> bool {
        self.calls.values().any(|halted| halted.is_of_txn(txn))
    }

    /// How many of them are of a space whose area is `area`.
    pub(super) fn of_area(&self, area: &Prefix) -> usize {
        let calls = self.calls.values();
        calls.filter(|halted| halted.is_of_area(area)).count()
    }

    /// Whether one of them delivers the message `id`.
    pub(super) fn delivers(&self, id: MessageId) -> bool {
        self.calls.values().any(|halted| halted.delivers(id))
    }

    /// Whether one of them holds what `halted`, which touched `touches`, is to
    /// wait for. One that holds keys passes one that waits: two would wait for
    /// each other.
    fn bars(&self, halted: &Halted, touches: &Touches) -> bool {
        let counts = |place| {
            let other = self.calls.get(&place);
            other.is_some_and(|other| !halted.holds() || !other.waits())
        };
        self.claims.hold_back(touches, counts)
    }

    /// Whether `halted` is to wait for one of them, as it ran and touched
    /// `touches`, and stopped for what it `wanted`, if it did: before it sends
    /// what cannot be taken back, or writes with nothing held for it.
    pub(super) fn holds_up(
        &self,
        halted: &Halted,
        (touches, wanted): (&Touches, Option<&Wanted>),
    ) -> bool {
        let writes = || !halted.holds() && !touches.only_reads();
        let matters = wanted.map_or_else(writes, |wanted| !wanted.only_reads());
        matters && self.bars(halted, touches)
    }

    /// Whether one of them holds a key that `reaches` says another wants.
    pub(super) fn holds_any(&self, reaches: impl Fn(&[u8]) -> bool) -> bool {
        let mut calls = self.calls.values();
        calls.any(|halted| halted.holds_any(&reaches))
    }

    /// Whether one of them may touch a key of `span`.
    pub(super) fn is_for(&self, span: &Span) -> bool {
        self.calls.values().any(|halted| halted.is_for(span))
    }

    /// Adds `halted`, last of all.
    ///
    /// # Errors
    ///
    /// [`Crowded`] when there is no room for it. One that was kept before has its
    /// own.
    pub(super) fn add(&mut self, mut halted: Halted) -> Result<(), Crowded> {
        let had_room = halted.settle();
        if !had_room && !self.has_room(&halted) {
            return Err(Crowded);
        }
        self.push(halted);
        Ok(())
    }

    /// Keeps `halted` after all others.
    fn push(&mut self, halted: Halted) {
        let last = self.calls.last_key_value();
        self.put(last.map_or(0, |(last, _)| last.saturating_add(1)), halted);
    }

    /// Keeps `halted` at `place`, where none is.
    fn put(&mut self, place: u64, halted: Halted) {
        self.ingresses.extend(halted.ingress().map(|(id, _)| id));
        self.bytes = self.bytes.saturating_add(halted.size());
        halted.claim(&mut self.claims, place);
        let _none = self.calls.insert(place, halted);
    }

    /// Whether `halted` may come to them.
    fn has_room(&self, halted: &Halted) -> bool {
        let bytes = self.bytes.saturating_add(halted.size());
        let area = halted.area();
        self.calls.len() < MOST
            && bytes <= MOST_BYTES
            && area.is_none_or(|area| self.of_area(area) < MOST_OF_EACH)
    }

    /// Takes out the one at `place`.
    fn remove(&mut self, place: u64) -> Option<Halted> {
        let halted = self.calls.remove(&place)?;
        self.forget(place, &halted);
        Some(halted)
    }

    /// That `halted`, which was the one at `place`, is none of them any more.
    fn forget(&mut self, place: u64, halted: &Halted) {
        halted.release(&mut self.claims, place);
        if let Some((id, _)) = halted.ingress() {
            let _was = self.ingresses.remove(&id);
        }
        self.bytes = self.bytes.saturating_sub(halted.size());
    }

    /// Has those that `answers` say are answered at `now`, by the members of
    /// `committee`, run again with that, after those that wait already.
    pub(super) fn hear(&mut self, answers: &Answers, committee: &Committee, now: Deadline) {
        let verdict = |question: &Question| answers.verdict(question, committee, now);
        let heard = self
            .calls
            .iter()
            .filter_map(|(place, halted)| Some((*place, halted.heard(now, verdict)?)));
        let heard: Vec<_> = heard.collect();
        for (place, those) in heard {
            if let Some(halted) = self.remove(place) {
                // One that asked has its room.
                self.push(halted.hearing(those, now));
            }
        }
    }

    /// Takes out the first that may run at `now`: nothing is in its way, or it
    /// is to take no longer.
    pub(super) fn next(&mut self, now: Deadline) -> Option<Halted> {
        let place = self.calls.iter().find(|(_, halted)| self.goes(halted, now));
        let place = place.map(|(place, _)| *place)?;
        self.remove(place)
    }

    /// Whether `halted`, one of them, may run at `now`.
    fn goes(&self, halted: &Halted, now: Deadline) -> bool {
        halted.goes(now, |touches| !self.bars(halted, touches))
    }

    /// The first moment that one of them has something to do at.
    pub(super) fn due(&self) -> Option<Deadline> {
        let due = self
            .calls
            .values()
            .map(|halted| halted.due(|touches| !self.bars(halted, touches)));
        due.min()
    }

    /// The requests that they await the answers to.
    pub(super) fn questions(&self) -> impl Iterator<Item = (Question, Request)> + '_ {
        self.calls.values().flat_map(Halted::questions)
    }

    /// Whether one of them awaits the answer to `question`.
    pub(super) fn asks(&self, question: &Question) -> bool {
        self.questions().any(|(asked, _)| asked == *question)
    }

    /// The spaces that share the shard which they are of.
    pub(super) fn tenants(&self) -> BTreeSet<Tenant> {
        self.calls.values().filter_map(Halted::tenant).collect()
    }

    /// Takes out those whose keys `here` does not hold any more, or that are of a
    /// space that `left` it.
    pub(super) fn astray(&mut self, here: &Shard, left: &BTreeSet<Tenant>) -> Vec<Halted> {
        let all = mem::take(&mut self.calls).into_iter();
        let stays = |halted: &Halted| {
            let tenant = halted.tenant();
            halted.fits(here) && tenant.is_none_or(|tenant| !left.contains(&tenant))
        };
        let (stay, gone): (BTreeMap<_, _>, BTreeMap<_, _>) =
            all.partition(|(_, halted)| stays(halted));
        self.calls = stay;
        for (place, halted) in &gone {
            self.forget(*place, halted);
        }
        gone.into_values().collect()
    }

    /// Writes `count u32 | place u64*`. Each call goes apart, a chunk of its own.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.calls.len())?;
        for place in self.calls.keys() {
            out.extend_from_slice(&place.to_le_bytes());
        }
        Ok(self.calls.values_mut().map(Halted::cut).collect())
    }

    /// Reads what [`Unfinished::cut`] wrote off `reader`, taking each call from
    /// `chunks` in turn.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, or is no such call.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut unfinished = Self::new();
        for _ in 0..read_count(reader)? {
            let place = reader.read()?;
            let halted = Halted::read(chunks.next().ok_or(DecodeError::Truncated)?)?;
            let id = halted.ingress().map(|(id, _)| id);
            let is_twice = id.is_some_and(|id| unfinished.has(id));
            let last = unfinished.calls.last_key_value();
            if last.is_some_and(|(last, _)| *last >= place) || is_twice {
                return Err(DecodeError::Invalid);
            }
            unfinished.put(place, halted);
        }
        Ok(unfinished)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_storage::{Call, Deadline};

    use super::{Crowded, Halted, Origin, Unfinished};
    use crate::order::IngressId;
    use crate::replica::pieces::Piece;
    use crate::replica::rules::fixture::shop;
    use crate::view::Time;

    /// A call that the ingress `id` brought.
    fn halted(id: u8) -> Halted {
        telling(id, 0)
    }

    /// The same, which is told `bytes` bytes.
    fn telling(id: u8, bytes: usize) -> Halted {
        let args = vec![vec![b'.'; bytes]];
        let call = Call::app(shop(), b"steps".to_vec(), Vec::new(), args);
        let origin = Origin::Ingress(IngressId::new([id; 32]), Time::new(u64::MAX));
        Halted::new(origin, call, Deadline::ZERO)
    }

    /// What reads as the calls of the ingresses `ids`, each at its place.
    fn written(ids: [(u64, u8); 2]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut head = 2_u32.to_le_bytes().to_vec();
        let mut chunks = Vec::new();
        for (place, id) in ids {
            head.extend_from_slice(&place.to_le_bytes());
            let mut alone = Unfinished::new();
            alone.add(halted(id)).unwrap();
            let pieces = alone.cut(&mut Vec::new()).unwrap();
            chunks.extend(pieces.into_iter().filter_map(Piece::into_fresh));
        }
        (head, chunks)
    }

    /// What is read of that.
    fn read(ids: [(u64, u8); 2]) -> Result<Unfinished, DecodeError> {
        let (head, chunks) = written(ids);
        let mut chunks = chunks.iter().map(Vec::as_slice);
        Unfinished::decode(&mut Reader::new(&head), &mut chunks)
    }

    #[test]
    fn calls_are_read_in_their_order_and_once() {
        let unfinished = read([(3, 1), (5, 2)]).unwrap();
        let places: Vec<_> = unfinished.calls.into_keys().collect();
        assert_eq!(places, [3, 5]);
        for bad in [[(5, 1), (3, 2)], [(3, 1), (3, 2)], [(3, 1), (5, 1)]] {
            assert_eq!(read(bad), Err(DecodeError::Invalid), "{bad:?}");
        }
    }

    #[test]
    fn calls_hold_only_so_many_bytes_together() {
        let mut unfinished = Unfinished::new();
        let of_each = 8 << 20;
        for id in 1..8 {
            unfinished.add(telling(id, of_each)).unwrap();
        }
        assert_eq!(unfinished.add(telling(8, of_each)), Err(Crowded));
        let first = unfinished.next(Deadline::ZERO).unwrap();
        // What was kept has its room, and leaves it to another once it is done.
        unfinished.add(first).unwrap();
        let _done = unfinished.next(Deadline::ZERO).unwrap();
        unfinished.add(telling(8, of_each)).unwrap();
    }
}
