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
//! The apps of a space that shares the shard ask as those of the shard do, but
//! keep what they asked for among the space's keys ([`Inquiry`]), so an answer
//! says to which [`Question`] it is.
//!
//! When no answer can reach that many any more, or none did for
//! [`WAITS`], the app is told that the members were not answered alike.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::num::NonZeroUsize;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::to_hex;
use oleaph_shard::ShardId;
use oleaph_storage::{
    Deadline, Destinations, Digest, Fetched, FieldedState, Inquiry, OutcallId, Outcalled,
    Recipient, Request, Unanswered, WriteBatch,
};

use super::super::Disallowed;
use super::super::shared::Tenant;
use super::Sitting;
use crate::committee::{Committee, Domain};
use crate::replica::pieces::{Handed, Piece};
use crate::wire::{put_count, put_node, read_count, read_node};

/// What a member's signature on an answer is over, after the domain.
const ANSWER: &[u8] = b"oleaph-outcall answer";

/// The most bytes an answer holds, encoded: every member that sends the
/// request puts its own through the shard's blocks.
const MOST: usize = 1_048_576;

/// How long after the first answer to a request the others may come.
const WAITS: Duration = Duration::from_secs(30);

/// Which request to the web of an app of a shard an answer is to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Question {
    /// The key that says it, if the app is of a space that shares the shard;
    /// else empty.
    key: Vec<u8>,
    id: OutcallId,
}

impl Question {
    /// The outcall `id` of an app of the shard's own.
    #[must_use]
    pub const fn of_shard(id: OutcallId) -> Self {
        Self {
            key: Vec::new(),
            id,
        }
    }

    /// `inquiry`, of an app of a space.
    pub(super) fn of_space(inquiry: &Inquiry) -> Self {
        Self {
            key: inquiry.key().to_vec(),
            id: inquiry.id(),
        }
    }

    /// The space of the app, if it shares the shard.
    #[must_use]
    pub fn tenant(&self) -> Option<Tenant> {
        Tenant::split(&self.key).map(|(tenant, _own)| tenant)
    }

    /// The places that whoever asked may call, as `kv` has it: none if they
    /// cannot be read.
    pub(crate) fn destinations(&self, kv: &FieldedState) -> Destinations {
        let Some(tenant) = self.tenant() else {
            return kv.destinations().clone();
        };
        let installed = kv.installed(&tenant.prefix());
        let of = installed.map(|installed| installed.destinations().clone());
        of.unwrap_or_default()
    }

    /// What a server is told that an app of `shard` asks, whichever member
    /// sends it, and however often: no other request has it. One of a space
    /// has it on every shard that the space goes to.
    #[must_use]
    pub fn name(&self, shard: ShardId) -> String {
        if self.key.is_empty() {
            format!("{}-{}", shard.get(), self.id)
        } else {
            to_hex(Digest::component(&self.key).bytes())
        }
    }

    /// The request in `kv` that a space's app awaits the answer to, if it is
    /// this one.
    fn inquiry(&self, kv: &FieldedState) -> Option<Inquiry> {
        let area = self.tenant()?.prefix();
        // A member that cannot read its keys stops at what it applies next.
        let inquiry = kv.request(&area, &self.key).ok()??;
        (inquiry.id() == self.id).then_some(inquiry)
    }

    /// Whether an app of `kv` awaits the answer.
    fn is_open(&self, kv: &FieldedState) -> bool {
        if self.key.is_empty() {
            requests(kv).any(|(awaited, _)| awaited == self.id)
        } else {
            self.inquiry(kv).is_some()
        }
    }
}

/// What a member of a committee signs in `domain` to say that `answer`, as
/// [`given`] makes it, is what came back.
pub(crate) fn statement(answer: &[u8], domain: Domain) -> Vec<u8> {
    [domain.as_bytes().as_slice(), ANSWER, answer].concat()
}

/// What a member gives that was answered so much of `question`:
/// `key | outcalled`, the key length prefixed and empty for one of the shard's
/// own apps, and [`Unanswered::TooLarge`] in its place when that is more than
/// [`MOST`] bytes.
pub(crate) fn given(question: &Question, fetched: Fetched) -> Vec<u8> {
    let encoded = |answer| encoded(question, &Outcalled::new(question.id, answer));
    encoded(fetched)
        .filter(|bytes| bytes.len() <= MOST)
        .or_else(|| encoded(Err(Unanswered::TooLarge)))
        .unwrap_or_default()
}

/// `outcalled`, the answer to `question`, as [`given`] says; `None` when it is
/// too long to write.
fn encoded(question: &Question, outcalled: &Outcalled) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    put_bytes(&mut bytes, &question.key).ok()?;
    outcalled.encode(&mut bytes).ok().map(|()| bytes)
}

/// `outcalled` as it encodes, for a chunk of its own.
pub(super) fn whole(outcalled: &Outcalled) -> Vec<u8> {
    let mut bytes = Vec::new();
    // One that did not encode could not have been given.
    let _encoded = outcalled.encode(&mut bytes);
    bytes
}

/// The requests to the web the shard's own apps of `kv` await answers to.
pub(super) fn requests(kv: &FieldedState) -> impl Iterator<Item = (OutcallId, Request)> + '_ {
    kv.outbox()
        .filter_map(|(id, sent)| match sent.outcall().sending(Deadline::MAX)? {
            Recipient::Web(request) => Some((id, request)),
            Recipient::App(_) | Recipient::Later(_) | _ => None,
        })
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

/// One of the answers to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    question: Question,
    outcalled: Outcalled,
    handed: Handed,
}

impl Held {
    /// The answer `bytes` hold, and its digest.
    fn read(bytes: &[u8]) -> Result<(Digest, Self), DecodeError> {
        let mut reader = Reader::new(bytes);
        let key = reader.bytes()?.to_vec();
        let outcalled = Outcalled::decode(&mut reader)?;
        reader.finish()?;
        let held = Self {
            question: Question {
                key,
                id: outcalled.id(),
            },
            outcalled,
            handed: Handed::default(),
        };
        Ok((Digest::component(bytes), held))
    }

    /// Its chunk, for a checkpoint.
    fn cut(&mut self) -> Piece {
        self.handed
            .cut(|| encoded(&self.question, &self.outcalled).unwrap_or_default())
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
    ) -> Result<(Question, Self), DecodeError> {
        let until = Deadline::from_nanos(reader.read()?);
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
                    .replace(answer.question.clone())
                    .is_some_and(|other| other != answer.question)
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
        let question = about.ok_or(DecodeError::Invalid)?;
        Ok((question, Self { until, given, held }))
    }
}

/// The answers the members gave to the requests a shard's apps await.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Answers(BTreeMap<Question, Tally>);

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
        self.0.retain(|question, _| {
            if question.key.is_empty() {
                awaited.contains(&question.id)
            } else {
                question.is_open(kv)
            }
        });
    }

    /// Takes the answer `bytes` that `member` gave at `now` to a request
    /// an app of `kv` awaits, and returns its space, if that shares the shard.
    ///
    /// # Errors
    ///
    /// Why it does not count. Nothing changed then.
    pub(super) fn take(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        member: NodeId,
        bytes: &[u8],
    ) -> Result<Option<Tenant>, Disallowed> {
        if bytes.len() > MOST {
            return Err(Disallowed::new(format_args!(
                "an answer holds {MOST} bytes at most"
            )));
        }
        let (digest, held) = Held::read(bytes).map_err(|_| Disallowed::new("not an answer"))?;
        let question = held.question.clone();
        if !question.is_open(kv) {
            return Err(Disallowed::new("no app awaits the answer"));
        }
        let tenant = question.tenant();
        let tally = self.0.entry(question).or_insert_with(|| Tally {
            until: now.after(WAITS),
            given: BTreeMap::new(),
            held: BTreeMap::new(),
        });
        if tally.given.contains_key(&member) {
            return Err(Disallowed::new("the member answered already"));
        }
        let _first = tally.given.insert(member, digest);
        let _held = tally.held.entry(digest).or_insert(held);
        Ok(tenant)
    }

    /// What the app that asked `question` is told at `now`, by the members of
    /// `committee`; `None` while it waits.
    pub(super) fn verdict(
        &self,
        question: &Question,
        committee: &Committee,
        now: Deadline,
    ) -> Option<Outcalled> {
        let tally = self.0.get(question)?;
        tally.verdict(question.id, committee, now)
    }

    /// Takes off the answers that the apps of the spaces of `kv` are told at
    /// `now`, by the members of `committee`: what has the shard do so, each.
    pub(super) fn land(
        &mut self,
        kv: &FieldedState,
        committee: &Committee,
        now: Deadline,
    ) -> Vec<WriteBatch> {
        let landed = self.0.iter().filter_map(|(question, tally)| {
            let _tenant = question.tenant()?;
            let outcalled = tally.verdict(question.id, committee, now)?;
            Some((question.clone(), outcalled))
        });
        let landed: BTreeMap<_, _> = landed.collect();
        self.0.retain(|question, _| !landed.contains_key(question));
        let told = landed.iter().filter_map(|(question, outcalled)| {
            question.inquiry(kv)?.answered(outcalled, now).ok()
        });
        told.collect()
    }

    /// When there is something to [land](Answers::land) next.
    pub(super) fn landing(&self, committee: &Committee) -> Option<Deadline> {
        let theirs = self.0.keys().filter(|question| !question.key.is_empty());
        theirs
            .filter_map(|question| self.decided(question, committee))
            .min()
    }

    /// From when on there is a verdict on `question` whoever else answers;
    /// `None` while no one answered.
    pub(super) fn decided(&self, question: &Question, committee: &Committee) -> Option<Deadline> {
        let tally = self.0.get(question)?;
        let start = Deadline::ZERO;
        let already = tally.verdict(question.id, committee, start).is_some();
        Some(if already { start } else { tally.until })
    }

    /// When the member `sitting` is to send the request of `question`; `None`
    /// when it need not, having answered, or as the answer stands.
    pub(super) fn turn(&self, question: &Question, sitting: Sitting<'_>) -> Option<Turn> {
        let (member, committee) = (sitting.member(), sitting.committee());
        let tally = self.0.get(question);
        let answered = tally.is_some_and(|tally| tally.given.contains_key(&member));
        if answered || self.decided(question, committee) == Some(Deadline::ZERO) {
            return None;
        }
        let (at, _) = question.id.parts();
        let place = sitting.place(at.get())?;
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
            out.extend_from_slice(&tally.until.nanos().to_le_bytes());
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
            let (question, tally) = Tally::decode(reader, chunks)?;
            let last = answers.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= question) {
                return Err(DecodeError::Invalid);
            }
            let _none = answers.0.insert(question, tally);
        }
        Ok(answers)
    }
}

#[cfg(test)]
mod tests;
