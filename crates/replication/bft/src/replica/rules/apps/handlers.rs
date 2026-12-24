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

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_shard::Shard;
use oleaph_storage::{
    Call, Cause, Deadline, FieldedState, MessageId, OutcallId, Outcalled, Outcome, Version,
};

use super::answers::{self, Turn, whole};
use super::letters::Incoming;
use crate::committee::Committee;
use crate::replica::certified::{call_content, read_sent};
use crate::replica::pieces::{Handed, Piece};
use crate::wire::{put_count, read_count};

/// How long members try to run a handler of an answer across shards, in
/// milliseconds: an hour, as long as another shard may be away.
const TRIES: u64 = 3_600_000;

/// What a handler takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Due {
    /// The answer to this outcall of the shard's.
    Answer(OutcallId),
    /// This message.
    Message(MessageId),
}

impl Due {
    /// What `call` takes, if a shard makes it.
    fn of(call: &Call) -> Option<Self> {
        Some(match call.cause()? {
            Cause::Answer(id) => Self::Answer(id),
            Cause::Message(delivery) => Self::Message(delivery.id()),
            _ => return None,
        })
    }

    /// How many of `committee` go before `member` with it.
    fn place(self, member: NodeId, committee: &Committee) -> Option<usize> {
        match self {
            Self::Answer(id) => answers::place(id, member, committee),
            Self::Message(id) => {
                let first = id.bytes().first_chunk().copied().unwrap_or_default();
                answers::place_from(u64::from_le_bytes(first), member, committee)
            }
        }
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
}

/// The tag of [`Word::Answer`].
const ANSWER: u8 = 0;
/// The tag of [`Word::Message`].
const MESSAGE: u8 = 1;

impl Word {
    /// What it is for.
    fn due(&self) -> Option<Due> {
        match self {
            Self::Answer(outcalled) => Some(Due::Answer(outcalled.id())),
            Self::Message(_, call) => Due::of(call),
        }
    }

    /// The call that hands it to its handler, if one of `kv` takes it.
    fn call(&self, kv: &FieldedState) -> Option<Call> {
        match self {
            Self::Answer(outcalled) => handing(kv, outcalled),
            Self::Message(_, call) => Some(Call::clone(call)),
        }
    }

    /// The message it is, if it is one.
    fn incoming(&self) -> Option<Incoming> {
        match self {
            Self::Answer(_) => None,
            Self::Message(sent, call) => Incoming::of(*sent, call),
        }
    }

    /// Its bytes: `0` and the answer, or `1 | at u64 | index u32` and the
    /// call.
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
                Ok(Self::Message(sent, Box::new(read_sent(reader.rest())?)))
            }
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
    handed: Handed,
}

/// The call that hands `outcalled` to the handler that awaits it in the
/// outbox of `kv`, if one does.
pub(super) fn handing(kv: &FieldedState, outcalled: &Outcalled) -> Option<Call> {
    let (_, sent) = kv.outbox().find(|(id, _)| *id == outcalled.id())?;
    Some(Call::answering(outcalled, sent.clone()))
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
        let until = Deadline::new(now.millis().saturating_add(TRIES));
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
        let owed = Owed {
            until,
            word,
            handed: Handed::default(),
        };
        let _none = self.0.insert(due, owed);
    }

    /// Drops the answers no app of `kv` awaits any more: their handlers ran;
    /// and the messages for keys that `here` holds no longer, which the shard
    /// that does is brought.
    pub(super) fn clear_but(&mut self, (here, kv): (&Shard, &FieldedState)) {
        if self.0.is_empty() {
            return;
        }
        let awaited: BTreeSet<OutcallId> = kv.outbox().map(|(id, _)| id).collect();
        self.0.retain(|_, owed| match &owed.word {
            Word::Answer(outcalled) => awaited.contains(&outcalled.id()),
            Word::Message(_, call) => here.keys().contains(&call.home()),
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
                let late = Deadline::new(until.millis().saturating_add(1));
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
            Word::Message(..) => None,
        }
    }

    /// Whether `call` is what hands one of them, of an app of `kv`, what it is
    /// owed.
    pub(super) fn owes(&self, kv: &FieldedState, call: &Call) -> bool {
        let owed = Due::of(call).and_then(|due| self.0.get(&due));
        owed.and_then(|owed| owed.word.call(kv)).as_ref() == Some(call)
    }

    /// The handlers of apps of `kv` for `member` of `committee` to run at
    /// `now`.
    pub(super) fn turns(
        &self,
        (kv, now): (&FieldedState, Deadline),
        (member, committee): (NodeId, &Committee),
    ) -> Vec<Handler> {
        // Whoever runs one that a part prepared too long ago is in the way of
        // resolves that part: so a message is never past trying.
        let trying = self.0.iter().filter(|(_, owed)| match owed.word {
            Word::Answer(_) => !owed.until.has_passed(now),
            Word::Message(..) => true,
        });
        let turns = trying.filter_map(|(due, owed)| {
            let turn = match due.place(member, committee)? {
                0 => Turn::Now,
                _ => Turn::Later,
            };
            let call = owed.word.call(kv)?;
            Some(Handler {
                due: *due,
                call,
                turn,
            })
        });
        turns.collect()
    }

    /// Writes `count u32 | until u64*`. What they are owed goes apart, a chunk
    /// each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.0.len())?;
        for owed in self.0.values() {
            out.extend_from_slice(&owed.until.millis().to_le_bytes());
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
            let until = Deadline::new(reader.read()?);
            let word = Word::read(chunks.next().ok_or(DecodeError::Truncated)?)?;
            let due = word.due().ok_or(DecodeError::Invalid)?;
            let last = handlers.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= due) {
                return Err(DecodeError::Invalid);
            }
            handlers.keep(until, word);
        }
        Ok(handlers)
    }
}

#[cfg(test)]
mod tests;
