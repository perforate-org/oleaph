//! Handlers of a shard's apps whose keys lie on several shards: of what
//! they asked for, and of the messages other apps send them.
//!
//! The members hand an app the answer to an outcall, fire its timers and
//! bring it its messages, as they apply a height
//! ([`errands`](super::errands)). A handler that reaches keys or vertices of
//! other shards none of them can run so: it commits in two phases, as any
//! call across shards, and someone has to coordinate those.
//!
//! So the shard that holds the handler's first key keeps what the handler is
//! owed: an answer its members agreed on, or a message its app sent itself or
//! another shard proved to it. One member after another takes its turn to run
//! the handler across the shards. No shard takes the member's word for what
//! the handler takes:
//!
//! 1. This shard prepares its part only for the very call it keeps
//!    ([`Handlers::owes`]).
//! 2. Every other shard prepares its own only on a proof that this one did,
//!    with the same outline, and so for the same call
//!    ([`grounds::heard`](super::super::grounds::heard)). A made-up answer
//!    or message never holds a key of theirs.
//!
//! As the call commits, the shard's outbox awaits the answer no more, or its
//! record says that it took the message, and what the handler was owed goes
//! with it. An answer whose handler did not run for [`TRIES`] is dropped: its
//! app was removed, say, or may not touch those keys. A message is given up
//! once its own moment passes, as one that comes too late anywhere
//! ([`FieldedState::became`]).
//!
//! # Random values
//!
//! A call across shards that draws random values asks the shard of its first
//! key for one ([`Handlers::pledge`]). Whoever asked sees the value and may
//! stop there if they dislike it, so the shard owes the call too, from then on
//! until it ran: the members run it if nobody else does ([`HEAD_START`]).
//! A handler that draws is given its value the same way. Neither the shard nor,
//! as they need its proof, any other prepares a part of it with another
//! (`specs/ahead/ahead.qnt`).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_levels::Release;
use oleaph_shard::Shard;
use oleaph_storage::{
    Abort, Call, Cause, Deadline, FieldedState, MessageId, OutcallId, Outcalled, Outcome, Pledge,
    Random, Version,
};

use super::Sitting;
use super::answers::{Turn, whole};
use super::letters::Incoming;
use crate::replica::certified::{call_content, read_sent};
use crate::replica::pieces::{Handed, Piece};
use crate::wire::{put_count, read_count};

/// How long members try to run a handler of an answer across shards: an
/// hour, as long as another shard may be away.
const TRIES: Duration = Duration::from_secs(3_600);

/// How long a call that was given a value may take to run, unless what brought
/// it says so itself: as long as a request that its user signs may.
const PLEDGED: Duration = Duration::from_secs(300);

/// How many members' turns whoever asked for a value has to run the call, before
/// the first member does.
const HEAD_START: usize = 2;

/// How many calls a shard owes at a time as it gave them values.
const MOST_PLEDGED: usize = 1_024;

/// How many bytes those may take.
const MOST_PLEDGED_BYTES: usize = 64 << 20;

/// What a handler takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Due {
    /// The answer to this outcall of the shard's.
    Answer(OutcallId),
    /// This message: also one that a user or nobody sent, whose call was given a
    /// random value.
    Message(MessageId),
    /// What this call of a daemon, which was given a random value, is made of.
    Daemon(MessageId),
}

impl Due {
    /// What `call`, which runs once, takes.
    fn of(call: &Call) -> Option<Self> {
        Some(match call.cause()? {
            Cause::Answer(id) => Self::Answer(*id),
            Cause::Message(delivery) => Self::Message(delivery.id()),
            Cause::Daemon(_) => Self::Daemon(call.of_daemon()?),
            _ => return None,
        })
    }

    /// How many go before the member `sitting` with it.
    fn place(self, sitting: Sitting<'_>) -> Option<usize> {
        sitting.place(match self {
            Self::Answer(id) => id.parts().0.get(),
            Self::Message(id) | Self::Daemon(id) => {
                let first = id.bytes().first_chunk().copied().unwrap_or_default();
                u64::from_le_bytes(first)
            }
        })
    }
}

/// A handler that runs across shards, for a member to run there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handler {
    due: Due,
    call: Call,
    turn: Turn,
}

impl Handler {
    /// What it takes.
    #[must_use]
    pub const fn due(&self) -> Due {
        self.due
    }

    /// When the member is to run it.
    #[must_use]
    pub const fn turn(&self) -> Turn {
        self.turn
    }

    /// The call that hands it what it takes.
    #[must_use]
    pub fn into_call(self) -> Call {
        self.call
    }
}

/// What a handler is owed, as its shard knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Word {
    /// An answer, which an app of the shard awaits.
    Answer(Outcalled),
    /// A message sent as this outcall, which makes this call.
    Message(OutcallId, Box<Call>),
    /// That this call, which the shard gave a random value, runs.
    Pledge(Box<Call>),
}

/// The tag of [`Word::Answer`].
const ANSWER: u8 = 0;
/// The tag of [`Word::Message`].
const MESSAGE: u8 = 1;
/// The tag of [`Word::Pledge`].
const PLEDGE: u8 = 2;

impl Word {
    /// What it is for.
    fn due(&self) -> Option<Due> {
        match self {
            Self::Answer(outcalled) => Some(Due::Answer(outcalled.id())),
            Self::Message(_, call) | Self::Pledge(call) => Due::of(call),
        }
    }

    /// The call that hands it to its handler, if one of `kv` takes it.
    fn call(&self, kv: &FieldedState) -> Option<Call> {
        match self {
            Self::Answer(outcalled) => handing(kv, outcalled),
            Self::Message(_, call) | Self::Pledge(call) => Some(Call::clone(call)),
        }
    }

    /// The message it is, if it is one.
    fn incoming(&self) -> Option<Incoming> {
        match self {
            Self::Answer(_) | Self::Pledge(_) => None,
            Self::Message(sent, call) => Incoming::of(*sent, call),
        }
    }

    /// Its bytes: `0` and the answer, `1 | at u64 | index u32` and the
    /// call, or `2` and the call.
    fn content(&self) -> Vec<u8> {
        match self {
            Self::Answer(outcalled) => [&[ANSWER][..], &whole(outcalled)].concat(),
            Self::Message(sent, call) => {
                let (at, index) = sent.parts();
                let mut bytes = vec![MESSAGE];
                bytes.extend_from_slice(&at.get().to_le_bytes());
                bytes.extend_from_slice(&index.to_le_bytes());
                bytes.extend_from_slice(&call_content(Call::clone(call)));
                bytes
            }
            Self::Pledge(call) => [vec![PLEDGE], call_content(Call::clone(call))].concat(),
        }
    }

    /// Reads what [`Word::content`] wrote, all of `content`.
    fn read(content: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(content);
        match reader.read::<u8>()? {
            ANSWER => {
                let outcalled = Outcalled::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Answer(outcalled))
            }
            MESSAGE => {
                let sent = OutcallId::new(Version::new(reader.read()?), reader.read()?);
                Ok(Self::Message(
                    sent,
                    Box::new(read_sent(Release::OURS.newest(), reader.rest())?),
                ))
            }
            PLEDGE => Ok(Self::Pledge(Box::new(read_sent(
                Release::OURS.newest(),
                reader.rest(),
            )?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What a handler is owed, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owed {
    /// Until when it is.
    until: Deadline,
    word: Word,
    /// The random value its handler was given, if it asked for one.
    drawn: Option<[u8; 32]>,
    /// How many bytes it takes, where those are counted.
    weight: usize,
    handed: Handed,
}

impl Owed {
    /// The call that hands it to its handler, if one of `kv` takes it.
    fn call(&self, kv: &FieldedState) -> Option<Call> {
        let call = self.word.call(kv)?;
        Some(match self.drawn {
            Some(value) => call.drawing(Some(Random::Given(value))),
            None => call,
        })
    }

    /// Whether anyone is to try to run it at `now`, for which `kv` owes it.
    ///
    /// Whoever runs one that a part prepared too long ago is in the way of
    /// resolves that part: so a message is never past trying.
    fn is_tried(&self, now: Deadline) -> bool {
        match self.word {
            Word::Answer(_) => !self.until.has_passed(now),
            Word::Message(..) | Word::Pledge(_) => true,
        }
    }
}

/// The call that hands `outcalled` to the handler that awaits it in the
/// outbox of `kv`, if one does.
pub(super) fn handing(kv: &FieldedState, outcalled: &Outcalled) -> Option<Call> {
    let sent = kv.awaited(outcalled.id())?;
    Some(Call::answering(outcalled, sent))
}

/// What a shard owes handlers that run across shards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Handlers(BTreeMap<Due, Owed>);

impl Handlers {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Keeps `outcalled`, at `now`, for its handler to be run across shards.
    pub(super) fn owe(&mut self, outcalled: Outcalled, now: Deadline) {
        let until = now.after(TRIES);
        self.keep(until, Word::Answer(outcalled));
    }

    /// Keeps the message sent as `sent`, which makes `call`, for the app it is
    /// for to be handed across shards.
    pub(super) fn owe_message(&mut self, sent: OutcallId, call: Box<Call>) {
        if let Some(delivery) = call.delivery() {
            self.keep(delivery.until(), Word::Message(sent, call));
        }
    }

    fn keep(&mut self, until: Deadline, word: Word) {
        let Some(due) = word.due() else {
            return;
        };
        let weight = match &word {
            Word::Answer(_) | Word::Message(..) => 0,
            Word::Pledge(_) => word.content().len(),
        };
        let owed = Owed {
            until,
            word,
            drawn: None,
            weight,
            handed: Handed::default(),
        };
        let _none = self.0.insert(due, owed);
    }

    /// Gives `call` a random value at `now`, made of `drawn`, that of the height
    /// where it asks, and owes it from then on until it ran with that: what tells
    /// so, and how many bytes the shard is to keep for it anew. A call it gave
    /// one before has that.
    ///
    /// # Errors
    ///
    /// [`Abort::Undrawn`] where the height has no value, and [`Abort::Crowded`]
    /// when the shard owes too many.
    pub(super) fn pledge(
        &mut self,
        call: Call,
        (drawn, now): (Option<[u8; 32]>, Deadline),
    ) -> Result<(Pledge, usize), Abort> {
        if let Some(given) = self.given(&call) {
            return Ok((Pledge::new(given, None), 0));
        }
        let drawn = drawn.ok_or(Abort::Undrawn)?;
        let pledge = call.pledging(drawn, now.after(PLEDGED));
        let pledge = pledge.ok_or(Abort::Undrawn)?;
        if let Some(owed) = Due::of(&call).and_then(|due| self.0.get_mut(&due)) {
            owed.drawn = Some(pledge.value());
            return Ok((pledge, 0));
        }
        let until = match call.cause() {
            None => now.after(PLEDGED),
            Some(Cause::Message(delivery)) => delivery.until(),
            Some(_) => now.after(TRIES),
        };
        let word = Word::Pledge(Box::new(call.pledged(&pledge)));
        let weight = word.content().len();
        let pledged = self.0.values().map(|owed| owed.weight);
        let (count, bytes) = pledged
            .filter(|each| *each > 0)
            .fold((0_usize, weight), |(count, bytes), each| {
                (count.saturating_add(1), bytes.saturating_add(each))
            });
        if count >= MOST_PLEDGED || bytes > MOST_PLEDGED_BYTES {
            return Err(Abort::Crowded);
        }
        self.keep(until, word);
        Ok((pledge, weight))
    }

    /// The random value that the shard gave `call`, or another that the same
    /// brought, and owes it with.
    pub(super) fn given(&self, call: &Call) -> Option<[u8; 32]> {
        let owed = self.0.get(&Due::of(call)?)?;
        match &owed.word {
            Word::Answer(_) | Word::Message(..) => owed.drawn,
            Word::Pledge(pledged) => match pledged.draw()? {
                Random::Given(value) => Some(value),
                Random::Wanted => None,
            },
        }
    }

    /// Owes the calls that `other`, of a shard whose keys came here, gave values.
    pub(super) fn join(&mut self, other: &Self) {
        let pledged = other.0.iter();
        let pledged = pledged.filter(|(_, owed)| matches!(owed.word, Word::Pledge(_)));
        self.0
            .extend(pledged.map(|(due, owed)| (*due, owed.clone())));
    }

    /// Drops the answers no app of `kv` awaits any more: their handlers ran;
    /// the messages for keys that `here` holds no longer, which the shard
    /// that does is brought; and the calls given values that are for those, which
    /// went there with them, that ran, or that may run no more at `now`.
    pub(super) fn clear_but(&mut self, (here, kv): (&Shard, &FieldedState), now: Deadline) {
        if self.0.is_empty() {
            return;
        }
        let awaited: BTreeSet<OutcallId> = kv.outbox().map(|(id, _)| id).collect();
        self.0.retain(|_, owed| match &owed.word {
            Word::Answer(outcalled) => awaited.contains(&outcalled.id()),
            Word::Message(_, call) => here.keys().contains(&call.home()),
            Word::Pledge(call) => {
                here.keys().contains(&call.home()) && is_open((kv, now), call, owed.until)
            }
        });
    }

    /// Takes out the messages that `kv` tells at `now` what they came to,
    /// each with that.
    pub(super) fn settle(&mut self, kv: &FieldedState, now: Deadline) -> Vec<(Incoming, Outcome)> {
        let mut settled = Vec::new();
        self.0.retain(|_, owed| {
            let came = owed.word.incoming().and_then(|incoming| {
                let outcome = kv.became(incoming.delivery(), now)?;
                Some((incoming, outcome))
            });
            let stays = came.is_none();
            settled.extend(came);
            stays
        });
        settled
    }

    /// The first moment a message of these comes too late, unless a part
    /// prepared in `kv` takes it.
    pub(super) fn lapse(&self, kv: &FieldedState) -> Option<Deadline> {
        let messages = self.0.values().filter_map(|owed| owed.word.incoming());
        messages
            .filter_map(|incoming| {
                let until = incoming.delivery().until();
                let late = until.next();
                kv.became(incoming.delivery(), late).map(|_| late)
            })
            .min()
    }

    /// Until when the handler of `due` is owed it, if it is one of these.
    pub(super) fn until(&self, due: Due) -> Option<Deadline> {
        self.0.get(&due).map(|owed| owed.until)
    }

    /// The answer to `id` that a handler is owed.
    pub(super) fn answer(&self, id: OutcallId) -> Option<&Outcalled> {
        match &self.0.get(&Due::Answer(id))?.word {
            Word::Answer(outcalled) => Some(outcalled),
            Word::Message(..) | Word::Pledge(_) => None,
        }
    }

    /// Whether `call` is what hands one of them, of an app of `kv`, what it is
    /// owed, or asks for the random value to do so with.
    pub(super) fn owes(&self, kv: &FieldedState, call: &Call) -> bool {
        let owed = Due::of(call).and_then(|due| self.0.get(&due));
        owed.and_then(|owed| owed.call(kv)).is_some_and(|owed| {
            if call.awaits_draw() {
                owed.drawing(call.draw()) == *call
            } else {
                owed == *call
            }
        })
    }

    /// The handlers of apps of `kv` for the member `sitting` to run at
    /// `now`.
    pub(super) fn turns(
        &self,
        (kv, now): (&FieldedState, Deadline),
        sitting: Sitting<'_>,
    ) -> Vec<Handler> {
        let trying = self.0.iter().filter(|(_, owed)| owed.is_tried(now));
        let turns = trying.filter_map(|(due, owed)| {
            let ahead = match owed.word {
                Word::Answer(_) | Word::Message(..) => 0,
                Word::Pledge(_) => HEAD_START,
            };
            let turn = Turn::alone(due.place(sitting)?.saturating_add(ahead));
            let call = owed.call(kv)?;
            Some(Handler {
                due: *due,
                call,
                turn,
            })
        });
        turns.collect()
    }

    /// Writes `count u32 | (until u64 | 0 | 1 value [u8; 32])*`. What they are
    /// owed goes apart, a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.0.len())?;
        for owed in self.0.values() {
            out.extend_from_slice(&owed.until.nanos().to_le_bytes());
            out.push(u8::from(owed.drawn.is_some()));
            out.extend(owed.drawn.iter().flatten());
        }
        let owed = self.0.values_mut();
        Ok(owed
            .map(|owed| owed.handed.cut(|| owed.word.content()))
            .collect())
    }

    /// Reads what [`Handlers::cut`] wrote off `reader`, taking what each is
    /// owed from `chunks` in turn.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, or they are not as [`Handlers::cut`] puts
    /// them.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut handlers = Self::new();
        for _ in 0..read_count(reader)? {
            let until = Deadline::from_nanos(reader.read()?);
            let drawn = match reader.read::<u8>()? {
                0 => None,
                1 => Some(reader.read()?),
                other => return Err(DecodeError::Tag(other)),
            };
            let word = Word::read(chunks.next().ok_or(DecodeError::Truncated)?)?;
            let due = word.due().ok_or(DecodeError::Invalid)?;
            let last = handlers.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= due) {
                return Err(DecodeError::Invalid);
            }
            handlers.keep(until, word);
            if let Some(owed) = handlers.0.get_mut(&due) {
                owed.drawn = drawn;
            }
        }
        Ok(handlers)
    }
}

/// Whether `call`, which was given a value to run with until `until`, may run
/// on `kv` at `now` still, or a part of it is prepared there.
fn is_open((kv, now): (&FieldedState, Deadline), call: &Call, until: Deadline) -> bool {
    match kv.comes_to(call) {
        None => !until.has_passed(now),
        Some(Outcome::Aborted(Abort::Held { .. })) => true,
        Some(_) => false,
    }
}

#[cfg(test)]
mod tests;
