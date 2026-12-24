//! Handlers of what a shard's apps asked for whose keys lie on several
//! shards.
//!
//! The members hand an app the answer to an outcall, and fire its timers,
//! as they apply a height ([`errands`](super::errands)). A handler that
//! reaches keys or vertices of other shards none of them can run so: it
//! commits in two phases, as any call across shards, and someone has to
//! coordinate those.
//!
//! So the shard keeps such a handler with the answer it is owed, which its
//! members agreed on, and one member after another takes its turn to run it
//! across the shards. No shard takes the member's word for the answer:
//!
//! 1. This shard, which holds the handler's first key, prepares its part
//!    only for the very call it keeps ([`Handlers::owes`]).
//! 2. Every other shard prepares its own only on a proof that this one did,
//!    with the same outline, and so for the same call
//!    ([`grounds::heard`](super::super::grounds::heard)). A made-up answer
//!    never holds a key of theirs.
//!
//! As the call commits, the shard's outbox awaits the answer no more, and
//! the handler goes with it. One that did not run for [`TRIES`] is dropped:
//! its app was removed, say, or may not touch those keys.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_storage::{Call, Cause, Deadline, FieldedState, OutcallId, Outcalled};

use super::answers::{self, Turn, whole};
use crate::committee::Committee;
use crate::replica::pieces::{Handed, Piece};
use crate::wire::{put_count, read_count};

/// How long members try to run a handler across shards, in milliseconds:
/// an hour, as long as another shard may be away.
const TRIES: u64 = 3_600_000;

/// A handler that runs across shards, for a member to run there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handler {
    id: OutcallId,
    call: Call,
    turn: Turn,
}

impl Handler {
    /// The outcall whose answer it takes.
    #[must_use]
    pub const fn id(&self) -> OutcallId {
        self.id
    }

    /// When the member is to run it.
    #[must_use]
    pub const fn turn(&self) -> Turn {
        self.turn
    }

    /// The call that hands it the answer.
    #[must_use]
    pub fn into_call(self) -> Call {
        self.call
    }
}

/// An answer a handler is owed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owed {
    /// Until when members try to run it.
    until: Deadline,
    outcalled: Outcalled,
    handed: Handed,
}

/// The call that hands `outcalled` to the handler that awaits it in the
/// outbox of `kv`, if one does.
pub(super) fn handing(kv: &FieldedState, outcalled: &Outcalled) -> Option<Call> {
    let (_, sent) = kv.outbox().find(|(id, _)| *id == outcalled.id())?;
    Some(Call::answering(outcalled, sent.clone()))
}

/// The answers a shard owes handlers that run across shards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Handlers(BTreeMap<OutcallId, Owed>);

impl Handlers {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Keeps `outcalled`, at `now`, for its handler to be run across shards.
    pub(super) fn owe(&mut self, outcalled: Outcalled, now: Deadline) {
        let owed = Owed {
            until: Deadline::new(now.millis().saturating_add(TRIES)),
            outcalled,
            handed: Handed::default(),
        };
        let _none = self.0.insert(owed.outcalled.id(), owed);
    }

    /// Drops those no app of `kv` awaits any more: they ran.
    pub(super) fn clear_but(&mut self, kv: &FieldedState) {
        if self.0.is_empty() {
            return;
        }
        let awaited: BTreeSet<OutcallId> = kv.outbox().map(|(id, _)| id).collect();
        self.0.retain(|id, _| awaited.contains(id));
    }

    /// Until when members try to run the handler of `id`, if it is one of
    /// these.
    pub(super) fn until(&self, id: OutcallId) -> Option<Deadline> {
        self.0.get(&id).map(|owed| owed.until)
    }

    /// The answer the handler of `id` is owed.
    pub(super) fn answer(&self, id: OutcallId) -> Option<&Outcalled> {
        self.0.get(&id).map(|owed| &owed.outcalled)
    }

    /// Whether `call` is what hands one of them, which an app of `kv`
    /// awaits, its answer.
    pub(super) fn owes(&self, kv: &FieldedState, call: &Call) -> bool {
        let Some(Cause::Answer(id)) = call.cause() else {
            return false;
        };
        let owed = self.answer(id).and_then(|answer| handing(kv, answer));
        owed.as_ref() == Some(call)
    }

    /// The handlers that apps of `kv` await, for `member` of `committee` to
    /// run at `now`.
    pub(super) fn turns(
        &self,
        (kv, now): (&FieldedState, Deadline),
        (member, committee): (NodeId, &Committee),
    ) -> Vec<Handler> {
        let trying = self
            .0
            .iter()
            .filter(|(_, owed)| !owed.until.has_passed(now));
        let turns = trying.filter_map(|(id, owed)| {
            let turn = match answers::place(*id, member, committee)? {
                0 => Turn::Now,
                _ => Turn::Later,
            };
            let call = handing(kv, &owed.outcalled)?;
            Some(Handler {
                id: *id,
                call,
                turn,
            })
        });
        turns.collect()
    }

    /// Writes `count u32 | until u64*`. The answers come back to go apart,
    /// a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.0.len())?;
        for owed in self.0.values() {
            out.extend_from_slice(&owed.until.micros().to_le_bytes());
        }
        let owed = self.0.values_mut();
        Ok(owed
            .map(|owed| owed.handed.cut(|| whole(&owed.outcalled)))
            .collect())
    }

    /// Reads what [`Handlers::cut`] wrote off `reader`, taking each answer
    /// from `chunks` in turn.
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
            let until = Deadline::from_micros(reader.read()?);
            let mut chunk = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
            let outcalled = Outcalled::decode(&mut chunk)?;
            chunk.finish()?;
            let last = handlers.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= outcalled.id()) {
                return Err(DecodeError::Invalid);
            }
            let handed = Handed::default();
            let owed = Owed {
                until,
                outcalled,
                handed,
            };
            let _none = handlers.0.insert(owed.outcalled.id(), owed);
        }
        Ok(handlers)
    }
}

#[cfg(test)]
mod tests;
