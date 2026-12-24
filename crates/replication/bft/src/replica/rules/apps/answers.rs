//! What the web answered the requests of a shard's apps, as the members
//! of its committee say.
//!
//! No member may be trusted to say alone what a server answered. As on the
//! Internet Computer, several send the request, and the app is handed what
//! enough of them were answered alike: one more than the committee's
//! faults, so that an honest one is among them. Those many send it at
//! first; the others only once these did not agree, or kept silent, so
//! that a server is asked no more often than it must be. Each gives its
//! answer to the shard in a command it signs, and every member counts them
//! as it applies the heights, so that all hand on the same at the same
//! height.
//!
//! When no answer can reach that many any more, or none did for
//! [`WAITS`], the app is told that the members were not answered alike.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::num::NonZeroUsize;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_storage::{
    Deadline, Digest, FieldedState, OutcallId, Outcalled, Recipient, Request, Unanswered,
};

use super::super::Disallowed;
use crate::committee::{Committee, Domain};
use crate::replica::pieces::{Handed, Piece};
use crate::wire::{put_count, put_node, read_count, read_node};

/// What a member's signature on an answer is over, after the domain.
const ANSWER: &[u8] = b"oleaph-outcall answer";

/// The most bytes an answer holds, encoded: every member that sends the
/// request puts its own through the shard's blocks.
const MOST: usize = 1_048_576;

/// How long after the first answer to a request the others may come, in
/// milliseconds.
const WAITS: u64 = 30_000;

/// What a member of a committee signs in `domain` to say that `answer`, an
/// [`Outcalled`] as it encodes, is what came back.
pub(crate) fn statement(answer: &[u8], domain: Domain) -> Vec<u8> {
    [domain.as_bytes().as_slice(), ANSWER, answer].concat()
}

/// `outcalled` as a member gives it: [`Unanswered::TooLarge`] in its place
/// when it holds more than [`MOST`] bytes.
pub(crate) fn given(outcalled: &Outcalled) -> Vec<u8> {
    let encoded = |answer: &Outcalled| {
        let mut bytes = Vec::new();
        let written = answer.encode(&mut bytes);
        written.ok().map(|()| bytes)
    };
    encoded(outcalled)
        .filter(|bytes| bytes.len() <= MOST)
        .or_else(|| encoded(&Outcalled::new(outcalled.id(), Err(Unanswered::TooLarge))))
        .unwrap_or_default()
}

/// `outcalled` as it encodes, for a chunk of its own.
pub(super) fn whole(outcalled: &Outcalled) -> Vec<u8> {
    let mut bytes = Vec::new();
    // One that did not encode could not have been given.
    let _encoded = outcalled.encode(&mut bytes);
    bytes
}

/// The requests to the web the apps of `kv` await answers to.
pub(super) fn requests(kv: &FieldedState) -> impl Iterator<Item = (OutcallId, Request)> + '_ {
    kv.outbox().filter_map(
        |(id, sent)| match sent.outcall().sending(Deadline::new(u64::MAX))? {
            Recipient::Web(request) => Some((id, request)),
            Recipient::App(_) | Recipient::Later(_) | _ => None,
        },
    )
}

/// When a member is to send a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Turn {
    /// At once: it is among the first, or the first did not agree.
    Now,
    /// Only if the first take long.
    Later,
    /// Only if this many others, each of whom would do it alone, take long.
    After(NonZeroUsize),
}

impl Turn {
    /// The turn of a member with `place` others before it at what one does
    /// alone.
    pub(super) const fn alone(place: usize) -> Self {
        match NonZeroUsize::new(place) {
            Some(before) => Self::After(before),
            None => Self::Now,
        }
    }
}

/// How many of `committee` go before `member` with the outcall `id`: each
/// has others go first, so that none does more than its share.
pub(super) fn place(id: OutcallId, member: NodeId, committee: &Committee) -> Option<usize> {
    let (at, _) = id.parts();
    place_from(at.get(), member, committee)
}

/// How many of `committee` go before `member`, when the one that `first`
/// falls on goes first.
pub(super) fn place_from(first: u64, member: NodeId, committee: &Committee) -> Option<usize> {
    let size = committee.members().count();
    let first = usize::try_from(first).unwrap_or_default();
    let first = first.checked_rem(size)?;
    committee
        .members()
        .skip(first)
        .chain(committee.members().take(first))
        .position(|sitting| sitting == member)
}

/// One of the answers to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    outcalled: Outcalled,
    handed: Handed,
}

impl Held {
    /// The answer `bytes` hold, and its digest.
    fn read(bytes: &[u8]) -> Result<(Digest, Self), DecodeError> {
        let mut reader = Reader::new(bytes);
        let outcalled = Outcalled::decode(&mut reader)?;
        reader.finish()?;
        let handed = Handed::default();
        Ok((Digest::component(bytes), Self { outcalled, handed }))
    }

    const fn id(&self) -> OutcallId {
        self.outcalled.id()
    }

    /// Its chunk, for a checkpoint.
    fn cut(&mut self) -> Piece {
        self.handed.cut(|| given(&self.outcalled))
    }
}

/// The answers the members gave to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tally {
    /// Until when the others may come.
    until: Deadline,
    /// Whose answer is which.
    given: BTreeMap<NodeId, Digest>,
    held: BTreeMap<Digest, Held>,
}

impl Tally {
    /// The answer of enough members of `committee`, or that there will be
    /// none; `None` while there may be one at `now`.
    fn verdict(&self, id: OutcallId, committee: &Committee, now: Deadline) -> Option<Outcalled> {
        let mut alike: BTreeMap<Digest, usize> = BTreeMap::new();
        let mut silent = 0_usize;
        for member in committee.members() {
            if let Some(answer) = self.given.get(&member) {
                let count = alike.entry(*answer).or_default();
                *count = count.saturating_add(1);
            } else {
                silent = silent.saturating_add(1);
            }
        }
        let most = alike.into_iter().max_by_key(|(_, count)| *count);
        let (answer, count) = most.map_or((None, 0), |(answer, count)| (Some(answer), count));
        if count > committee.faults() {
            return self.held.get(&answer?).map(|held| held.outcalled.clone());
        }
        let hopeless = count.saturating_add(silent) <= committee.faults();
        (hopeless || self.until <= now).then(|| Outcalled::new(id, Err(Unanswered::Disagreed)))
    }

    /// Reads the tally of one request, and which that is, as
    /// [`Answers::cut`] wrote them.
    fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<(OutcallId, Self), DecodeError> {
        let until = Deadline::from_micros(reader.read()?);
        let count = read_count(reader)?;
        // Which of the answers each member gave, by its place.
        let mut which = Vec::new();
        for _ in 0..read_count(reader)? {
            let member = read_node(reader)?;
            let place = usize::try_from(read_count(reader)?);
            which.push((member, place.map_err(|_| DecodeError::Invalid)?));
        }
        let mut about = None;
        let mut held: BTreeMap<Digest, Held> = BTreeMap::new();
        for _ in 0..count {
            let bytes = chunks.next().ok_or(DecodeError::Truncated)?;
            let (digest, answer) = Held::read(bytes)?;
            let in_order = held.last_key_value().is_none_or(|(last, _)| *last < digest);
            if !in_order
                || about
                    .replace(answer.id())
                    .is_some_and(|other| other != answer.id())
            {
                return Err(DecodeError::Invalid);
            }
            let _none = held.insert(digest, answer);
        }
        let given = which
            .into_iter()
            .map(|(member, at)| Some((member, *held.keys().nth(at)?)))
            .collect::<Option<BTreeMap<_, _>>>()
            .ok_or(DecodeError::Invalid)?;
        let id = about.ok_or(DecodeError::Invalid)?;
        Ok((id, Self { until, given, held }))
    }
}

/// The answers the members gave to the requests a shard's apps await.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Answers(BTreeMap<OutcallId, Tally>);

impl Answers {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Drops the answers to the requests no app of `kv` awaits.
    pub(super) fn clear_but(&mut self, kv: &FieldedState) {
        if self.0.is_empty() {
            return;
        }
        let awaited: BTreeSet<OutcallId> = kv.outbox().map(|(id, _)| id).collect();
        self.0.retain(|id, _| awaited.contains(id));
    }

    /// Takes the answer `bytes` that `member` gave at `now` to a request
    /// an app of `kv` awaits.
    ///
    /// # Errors
    ///
    /// Why it does not count. Nothing changed then.
    pub(super) fn take(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        member: NodeId,
        bytes: &[u8],
    ) -> Result<(), Disallowed> {
        if bytes.len() > MOST {
            return Err(Disallowed::new(format_args!(
                "an answer holds {MOST} bytes at most"
            )));
        }
        let (digest, held) = Held::read(bytes).map_err(|_| Disallowed::new("not an answer"))?;
        let id = held.id();
        if !requests(kv).any(|(awaited, _)| awaited == id) {
            return Err(Disallowed::new("no app awaits the answer"));
        }
        let tally = self.0.entry(id).or_insert_with(|| Tally {
            until: Deadline::new(now.millis().saturating_add(WAITS)),
            given: BTreeMap::new(),
            held: BTreeMap::new(),
        });
        if tally.given.contains_key(&member) {
            return Err(Disallowed::new("the member answered already"));
        }
        let _first = tally.given.insert(member, digest);
        let _held = tally.held.entry(digest).or_insert(held);
        Ok(())
    }

    /// What the app that awaits `id` is told at `now`, by the members of
    /// `committee`; `None` while it waits.
    pub(super) fn verdict(
        &self,
        id: OutcallId,
        committee: &Committee,
        now: Deadline,
    ) -> Option<Outcalled> {
        self.0.get(&id)?.verdict(id, committee, now)
    }

    /// From when on there is a verdict on `id` whoever else answers;
    /// `None` while no one answered.
    pub(super) fn decided(&self, id: OutcallId, committee: &Committee) -> Option<Deadline> {
        let tally = self.0.get(&id)?;
        let start = Deadline::new(0);
        let already = tally.verdict(id, committee, start).is_some();
        Some(if already { start } else { tally.until })
    }

    /// When `member` of `committee` is to send the request `id`; `None`
    /// when it need not, having answered, or as the answer stands.
    pub(super) fn turn(
        &self,
        id: OutcallId,
        member: NodeId,
        committee: &Committee,
    ) -> Option<Turn> {
        let _sits = committee.key(member)?;
        let tally = self.0.get(&id);
        let answered = tally.is_some_and(|tally| tally.given.contains_key(&member));
        if answered || self.decided(id, committee) == Some(Deadline::new(0)) {
            return None;
        }
        let place = place(id, member, committee)?;
        let came = tally.map_or(0, |tally| tally.given.len());
        let faults = committee.faults();
        Some(if place <= faults || came > faults {
            Turn::Now
        } else {
            Turn::Later
        })
    }

    /// Writes `count u32 | (until u64 | held u32 | count u32 | (member u64
    /// | which u32)*)*`: how many answers to each request there are, and
    /// which of them each member gave. The answers come back to go apart,
    /// a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.0.len())?;
        for tally in self.0.values() {
            out.extend_from_slice(&tally.until.micros().to_le_bytes());
            put_count(out, tally.held.len())?;
            put_count(out, tally.given.len())?;
            for (member, answer) in &tally.given {
                put_node(out, *member)?;
                put_count(out, tally.held.range(..answer).count())?;
            }
        }
        let held = self
            .0
            .values_mut()
            .flat_map(|tally| tally.held.values_mut());
        Ok(held.map(Held::cut).collect())
    }

    /// Reads what [`Answers::cut`] wrote off `reader`, taking each answer
    /// from `chunks` in turn.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, or they are not as [`Answers::cut`] puts
    /// them.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut answers = Self::default();
        for _ in 0..read_count(reader)? {
            let (id, tally) = Tally::decode(reader, chunks)?;
            let last = answers.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= id) {
                return Err(DecodeError::Invalid);
            }
            let _none = answers.0.insert(id, tally);
        }
        Ok(answers)
    }
}

#[cfg(test)]
mod tests;
