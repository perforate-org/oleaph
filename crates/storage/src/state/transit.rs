//! Spans of keys that a state keeps but does not hold: one on its way in
//! from another shard, and what is left of those that went to another or
//! did not come after all (`specs/handover/handover.qnt`).
//!
//! What is staged of a span on its way in lies among the state's keys as
//! any does, where nothing reads it: a shard answers and applies nothing
//! outside the keys it holds, which the span joins at once when the
//! handover commits. What a state no longer holds, or never came to, lies
//! there likewise until it is swept.
//!
//! The state that takes a span reads nothing as of before: the span was
//! staged piece by piece until then.

use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};

use super::locks::{Locks, withdrawal};
use super::{Cut, Depth, Footprint, Keys};
use crate::across::{Deadline, TxnId};
use crate::command::hand::{Hand, Passage, Piece};
use crate::command::kept::Procedures;
use crate::command::two_phase::{Decide, Decisions, Handing, Prepare, Way};
use crate::command::txn::WriteBatch;
use crate::lifetime::Stored;
use crate::lifetime::{Parcel, ParcelDigest};
use crate::outcome::{Abort, Unhanded};
use crate::span::{End, Span, Spans};
use crate::version::Version;

/// The keys a sweep clears at once.
const SWEPT: usize = 512;

/// What a state keeps beside the keys it holds: see the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Transit {
    arrival: Option<Arrival>,
    /// Keys no longer held, or never, to be swept.
    litter: Spans,
    /// Those swept: no value is left of them, but versions from before are
    /// until they are dropped.
    swept: Spans,
    /// The version the last span came at: none before it reads.
    floor: Version,
}

/// A span on its way in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Arrival {
    passage: Passage,
    /// The decisions staged with it.
    decisions: Decisions,
}

/// What a tile holds: up to the first key whose draw ends it, or all there
/// is.
struct Filled {
    /// The keys, with their values as the state stores them.
    entries: Vec<(Vec<u8>, Vec<u8>)>,
    /// Where the next tile starts, if a key ended this one.
    next: Option<Vec<u8>>,
}

impl Transit {
    /// Nothing at all.
    pub(super) const EMPTY: Self = Self {
        arrival: None,
        litter: Spans::EMPTY,
        swept: Spans::EMPTY,
        floor: Version::ZERO,
    };

    /// The version before which nothing reads.
    pub(super) const fn floor(&self) -> Version {
        self.floor
    }

    /// What a lane of the state goes by of it: how far back it reads.
    pub(super) fn aside(&self) -> Self {
        Self {
            floor: self.floor,
            ..Self::EMPTY
        }
    }

    /// The span on its way in with the handover `id`.
    fn expects(&self, id: TxnId) -> Option<&Arrival> {
        self.arrival
            .as_ref()
            .filter(|arrival| arrival.passage.id() == id)
    }

    /// The decisions staged with the span on its way in with `id`.
    pub(super) fn decisions(&self, id: TxnId) -> Option<&Decisions> {
        self.expects(id).map(|arrival| &arrival.decisions)
    }

    /// Whether a span is on its way in that its carrier left: its deadline
    /// passed by `now`, and `locks` hold no part of its handover.
    fn is_abandoned(&self, locks: &Locks, now: Deadline) -> bool {
        self.arrival
            .as_ref()
            .is_some_and(|Arrival { passage, .. }| {
                passage.deadline().has_passed(now) && !locks.is_prepared(passage.id())
            })
    }

    /// Expects no span any more: what was staged is litter.
    fn drop_arrival(&mut self) {
        if let Some(arrival) = self.arrival.take() {
            self.leave(arrival.passage.span());
        }
    }

    /// Has `span`, which is held no more, be swept.
    fn leave(&mut self, span: &Span) {
        self.swept = self.swept.without(&Spans::from(span));
        self.litter.insert(span);
    }

    /// The keys kept though not held.
    fn strays(&self) -> Spans {
        let mut strays = self.litter.clone();
        self.swept.iter().for_each(|span| strays.insert(&span));
        if let Some(arrival) = &self.arrival {
            strays.insert(arrival.passage.span());
        }
        strays
    }

    /// Moves what is kept of the keys from `at` on into the transit this
    /// returns. No span may be on its way in.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        self.drop_arrival();
        let left = Span::new("", End::Before(at.to_vec())).map_or(Spans::EMPTY, Spans::from);
        let right = |spans: &mut Spans| {
            let right = spans.without(&left);
            *spans = spans.within(&left);
            right
        };
        Self {
            arrival: None,
            litter: right(&mut self.litter),
            swept: right(&mut self.swept),
            floor: self.floor,
        }
    }

    /// Does what `handing`, of the handover `id` that committed at
    /// `version`, says: a span given is litter, and one taken is no more on
    /// its way.
    pub(super) fn change_hands(
        &mut self,
        locks: &mut Locks,
        (id, version): (TxnId, Version),
        handing: &Handing,
        note: impl FnMut(TxnId),
    ) {
        match handing.way() {
            Way::Give => {
                self.leave(handing.span());
                locks.give(handing.span(), note);
            }
            Way::Take => {
                if let Some(arrival) = self.arrival.take_if(|kept| kept.passage.id() == id) {
                    locks.take(&arrival.decisions, version, note);
                }
                self.floor = version;
            }
        }
    }

    /// Expects the span of the handover `id` no more, which aborted.
    pub(super) fn turn_back(&mut self, id: TxnId) {
        if self.expects(id).is_some() {
            self.drop_arrival();
        }
    }

    /// Writes `floor u64 | litter | swept | expects u8 | (passage | decisions)?`.
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.floor.get().to_le_bytes())?;
        self.litter.encode(out)?;
        self.swept.encode(out)?;
        let Some(arrival) = &self.arrival else {
            return out.write_all(&[0]);
        };
        let mut encoded = vec![1];
        arrival.passage.encode(&mut encoded)?;
        arrival.decisions.encode(&mut encoded)?;
        out.write_all(&encoded)
    }

    /// Reads what [`Transit::encode`] wrote, its version not past `newest`.
    pub(super) fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let floor = Version::new(reader.read()?);
        let (litter, swept) = (Spans::decode(reader)?, Spans::decode(reader)?);
        let arrival = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Arrival {
                passage: Passage::decode(reader)?,
                decisions: Decisions::decode(reader)?,
            }),
            other => return Err(DecodeError::Tag(other)),
        };
        if floor > newest {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            arrival,
            litter,
            swept,
            floor,
        })
    }
}

/// A run of keys next to each other in a span that changes hands, with
/// the digest of what it holds, as its giver and its taker both cut it:
/// where one ends depends on the key and its value alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    span: Span,
    digest: Option<ParcelDigest>,
}

impl Tile {
    /// Its keys.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// The digest of the [`Parcel`] they hold, `None` when they hold
    /// nothing.
    #[must_use]
    pub const fn digest(&self) -> Option<ParcelDigest> {
        self.digest
    }

    /// The tile of `span` that holds what `digest` names.
    #[must_use]
    pub const fn new(span: Span, digest: Option<ParcelDigest>) -> Self {
        Self { span, digest }
    }
}

/// What a span holds of a state, but its values: what goes with it, and
/// what it is served with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Belongings {
    decisions: Decisions,
    apps: [u8; 32],
}

impl Belongings {
    /// Writes `apps [32] | decisions`.
    ///
    /// # Errors
    ///
    /// As [`Decisions::encode`].
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.apps)?;
        self.decisions.encode(out)
    }

    /// Reads belongings written by [`Belongings::encode`].
    ///
    /// # Errors
    ///
    /// As [`Decisions::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let apps = reader.read()?;
        let decisions = Decisions::decode(reader)?;
        Ok(Self { decisions, apps })
    }

    /// The decisions on the transactions whose primary key is in the span.
    #[must_use]
    pub const fn decisions(&self) -> &Decisions {
        &self.decisions
    }
}

/// The values a state keeps, at its newest version, whether or not the
/// shard holds their keys.
#[derive(Debug)]
pub(super) struct Kept<'a, M> {
    keys: &'a M,
    newest: Version,
}

impl<'a, M: Keys> Kept<'a, M> {
    pub(super) const fn new(keys: &'a M, newest: Version) -> Self {
        Self { keys, newest }
    }

    /// The values kept in `span`, alive or not, whether or not the shard
    /// holds it.
    fn values_in(
        &self,
        span: &Span,
    ) -> impl Iterator<Item = Result<(Vec<u8>, Vec<u8>), M::Error>> + use<'a, M> {
        let newest = self.newest;
        self.keys
            .range(
                Bound::Included(span.start()),
                span.end().bound(),
                Depth::last(newest),
            )
            .filter_map(move |record| match record {
                Ok((key, history)) => {
                    let stored = history.at(newest)?.to_vec();
                    Some(Ok((key.into_owned(), stored)))
                }
                Err(error) => Some(Err(error)),
            })
    }

    /// Whether nothing at all is kept in `span`: no value, nor what is left
    /// of one until its versions are dropped.
    fn is_clear(&self, span: &Span) -> Result<bool, M::Error> {
        let (start, end) = (Bound::Included(span.start()), span.end().bound());
        let mut histories = self.keys.range(start, end, Depth::last(self.newest));
        Ok(histories.next().transpose()?.is_none())
    }

    /// `span` cut into tiles: see [`Moving::tiles`].
    fn tiles(&self, span: &Span) -> Result<io::Result<Vec<Tile>>, M::Error> {
        let mut tiles = Vec::new();
        let mut rest = Some(span.clone());
        while let Some(left) = rest {
            let Filled { entries, next } = self.first_tile(&left)?;
            let digest = Parcel::of(entries).map(|parcel| parcel.digest());
            let digest = match digest.transpose() {
                Ok(digest) => digest,
                Err(error) => return Ok(Err(error)),
            };
            // The last tile, which no key ends, goes on to the span's end.
            let cut = next.and_then(|next| left.split_at(&next));
            let (tile, after) = cut.map_or((left, None), |(tile, after)| (tile, Some(after)));
            rest = after;
            tiles.push(Tile::new(tile, digest));
        }
        Ok(Ok(tiles))
    }

    /// What the first tile of `span` holds.
    fn first_tile(&self, span: &Span) -> Result<Filled, M::Error> {
        let mut entries = Vec::new();
        let mut held = Footprint::ZERO;
        for entry in self.values_in(span) {
            let (key, value) = entry?;
            let taken = Footprint::of_entry(&key, &value);
            held = held.saturating_add(taken);
            let ends = Cut::DEFAULT.ends_after(&key, taken, held.bytes());
            let next = ends.then(|| [key.as_slice(), &[0]].concat());
            entries.push((key, value));
            if next.is_some() {
                return Ok(Filled { entries, next });
            }
        }
        Ok(Filled {
            entries,
            next: None,
        })
    }

    /// The writes that leave `span` with the values of `parcel` and no
    /// others.
    fn instead(&self, span: &Span, parcel: Option<Parcel>) -> Result<WriteBatch, M::Error> {
        let mut wanted = parcel.into_iter().flat_map(Parcel::into_stored).peekable();
        let mut writes = WriteBatch::new();
        for entry in self.values_in(span) {
            let (key, stored) = entry?;
            while let Some((new, value)) = wanted.next_if(|(new, _)| *new < key) {
                writes = put(writes, new, &value);
            }
            match wanted.next_if(|(new, _)| *new == key) {
                Some((_, value)) if value == stored => {}
                Some((_, value)) => writes = put(writes, key, &value),
                None => writes = writes.delete(key),
            }
        }
        Ok(wanted.fold(writes, |writes, (key, value)| put(writes, key, &value)))
    }
}

/// The spans a state keeps but does not hold, and what of a span it holds
/// goes with it to another shard.
#[derive(Debug)]
pub struct Moving<'a, M> {
    kept: Kept<'a, M>,
    transit: &'a Transit,
    locks: &'a Locks,
    procedures: &'a Procedures,
    /// The moment on the state's clock.
    now: Deadline,
}

impl<'a, M: Keys> Moving<'a, M> {
    /// Those of `transit`, at the moment `now` of the state's clock, beside
    /// what else the state holds.
    pub(super) const fn new(
        kept: Kept<'a, M>,
        (transit, locks): (&'a Transit, &'a Locks),
        procedures: &'a Procedures,
        now: Deadline,
    ) -> Self {
        Self {
            kept,
            transit,
            locks,
            procedures,
            now,
        }
    }

    /// The keys kept here though the shard does not hold them: a span on
    /// its way in, and what is left of others, as a chunk or a checkpoint
    /// of the state may hold them.
    #[must_use]
    pub fn strays(&self) -> Spans {
        self.transit.strays()
    }

    /// Whether a leader is to have the state swept with [`Hand::Sweep`]:
    /// values may be left of a span that is gone, or a span that was on its
    /// way in comes no more: its carrier left it past its deadline.
    #[must_use]
    pub fn is_littered(&self) -> bool {
        self.is_abandoned() || !self.transit.litter.is_empty()
    }

    /// Whether the carrier of a span on its way in left it: its deadline
    /// passed, and no part of its handover is prepared here.
    fn is_abandoned(&self) -> bool {
        self.transit.is_abandoned(self.locks, self.now)
    }

    /// The span on its way in, if one is.
    #[must_use]
    pub fn arrival(&self) -> Option<&'a Passage> {
        self.transit.arrival.as_ref().map(|kept| &kept.passage)
    }

    /// What aborts each handover under way whose part is not prepared yet:
    /// that of a span on its way in, and of one held still.
    pub fn withdrawals(&self) -> impl Iterator<Item = Decide> {
        let arrival = self.arrival().map(withdrawal);
        arrival.into_iter().chain(self.locks.withdrawal())
    }

    /// `span` cut into tiles, one after another from its start to its end,
    /// as [`Export`](super::Export) cuts parcels by [`Cut::DEFAULT`]; but
    /// of every value stored, alive or not, for a clock is a shard's own.
    ///
    /// # Errors
    ///
    /// The outer error when the medium fails, and the inner one when a key
    /// or a value is too long for its prefix.
    pub fn tiles(&self, span: &Span) -> Result<io::Result<Vec<Tile>>, M::Error> {
        self.kept.tiles(span)
    }

    /// The values of `span`, as one of its tiles: `None` when it holds none.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn parcel_in(&self, span: &Span) -> Result<Option<Parcel>, M::Error> {
        let kept = self.kept.values_in(span).collect::<Result<Vec<_>, _>>()?;
        Ok(Parcel::of(kept))
    }

    /// What goes with `span`, held here or on its way in.
    ///
    /// # Errors
    ///
    /// When a setting is too long for its prefix.
    pub fn belongings(&self, span: &Span) -> io::Result<Belongings> {
        let arriving = self.transit.arrival.as_ref();
        let decisions = arriving
            .filter(|arrival| arrival.passage.span() == span)
            .map_or_else(
                || self.locks.decisions_in(span),
                |arrival| arrival.decisions.clone(),
            );
        Ok(Belongings {
            decisions,
            apps: self.procedures.fingerprint()?,
        })
    }

    /// Whether `prepare`, looked at anew, may be prepared beside the
    /// handovers here.
    pub(super) fn passes(&self, prepare: &Prepare) -> Result<(), Abort> {
        let arriving = self.transit.decisions(prepare.id());
        if let Some(abort) = self.locks.contends(prepare, arriving) {
            return Err(abort);
        }
        let Some(handing) = prepare.part().hands() else {
            return Ok(());
        };
        let part = prepare.part();
        if !(part.edges().is_empty() && part.transaction().is_empty()) {
            return Err(Unhanded::Unfit.into());
        }
        let span = handing.span();
        let expected = || {
            let arrival = self.transit.expects(prepare.id());
            arrival.is_some_and(|arrival| arrival.passage.span() == span)
        };
        match handing.way() {
            Way::Give if span.contains(prepare.primary().key()) => Err(Unhanded::Unfit.into()),
            Way::Give if self.procedures.is_at_work_in(span, self.now) => {
                Err(Unhanded::Busy.into())
            }
            Way::Take if !expected() => Err(Unhanded::Unexpected.into()),
            Way::Give | Way::Take => Ok(()),
        }
    }

    /// Whether a span on its way in keeps the state from splitting: until
    /// it is decided, or its deadline passes with no part prepared.
    #[must_use]
    pub fn is_expecting(&self) -> bool {
        self.arrival()
            .is_some_and(|passage| !passage.deadline().has_passed(self.now))
    }
}

/// A state's spans in transit, and its locks, as a handover changes them.
#[derive(Debug)]
pub(super) struct Mover<'a, M> {
    kept: Kept<'a, M>,
    transit: &'a mut Transit,
    locks: &'a mut Locks,
    /// The moment on the state's clock.
    now: Deadline,
}

impl<'a, M: Keys> Mover<'a, M> {
    /// The mover of `transit` and `locks`, at the moment `now` of the
    /// state's clock.
    pub(super) const fn new(
        kept: Kept<'a, M>,
        transit: &'a mut Transit,
        locks: &'a mut Locks,
        now: Deadline,
    ) -> Self {
        Self {
            kept,
            transit,
            locks,
            now,
        }
    }

    /// Takes `step`: what the state is to write for it.
    pub(super) fn hand(&mut self, step: Hand) -> Result<Result<WriteBatch, Abort>, M::Error> {
        let nothing = |()| WriteBatch::new();
        match step {
            Hand::Open(passage) => Ok(self.open_for(passage).map(nothing)),
            Hand::Still(passage) => Ok(self.locks.hold_still(passage).map(nothing)),
            Hand::Stage(id, piece) => self.stage(id, piece),
            // The shard's graph is what it is for.
            Hand::Apart(_) => Ok(Ok(WriteBatch::new())),
            Hand::Sweep => self.sweep().map(Ok),
        }
    }

    /// Expects the span of `passage`, instead of one whose deadline passed.
    fn open_for(&mut self, passage: Passage) -> Result<(), Abort> {
        let id = passage.id();
        if let Some(outcome) = self.locks.told(id) {
            return outcome.into_result().map(drop);
        }
        if self.locks.is_fenced(passage.deadline()) {
            return Err(Abort::Fenced(id));
        }
        if let Some(Arrival { passage: other, .. }) = &mut self.transit.arrival {
            if other.is_renewed_by(&passage) {
                *other = passage;
                return Ok(());
            }
            let held = Abort::Held {
                by: other.id(),
                primary: other.primary().clone(),
                deadline: other.deadline(),
            };
            if !self.transit.is_abandoned(self.locks, self.now) {
                return Err(held);
            }
        }
        self.transit.drop_arrival();
        // What is left there of before is staged over.
        let span = Spans::from(passage.span());
        self.transit.litter = self.transit.litter.without(&span);
        self.transit.swept = self.transit.swept.without(&span);
        self.transit.arrival = Some(Arrival {
            passage,
            decisions: Decisions::none(),
        });
        Ok(())
    }

    /// Stages `piece` of the span on its way in with `id`: what it writes.
    fn stage(&mut self, id: TxnId, piece: Piece) -> Result<Result<WriteBatch, Abort>, M::Error> {
        let expected = !self.locks.is_prepared(id);
        let arrival = self.transit.arrival.as_mut();
        let Some(arrival) = arrival.filter(|kept| expected && kept.passage.id() == id) else {
            return Ok(Err(Unhanded::Unexpected.into()));
        };
        match piece {
            Piece::Keys { span, parcel } => {
                let whole = Spans::from(arrival.passage.span());
                if !whole.holds(Bound::Included(span.start()), span.end().bound()) {
                    return Ok(Err(Unhanded::Unexpected.into()));
                }
                self.kept.instead(&span, parcel).map(Ok)
            }
            Piece::Decisions(decisions) => {
                arrival.decisions = decisions;
                Ok(Ok(WriteBatch::new()))
            }
            // The shard's graph stages them.
            Piece::Pages(_) => Ok(Ok(WriteBatch::new())),
        }
    }

    /// Clears a little of the litter, what was staged of a span its carrier
    /// left among it, and forgets what is clear of what was swept.
    ///
    /// It goes on where the last one stopped: what is left of the values it
    /// cleared lies there still, and is not gone over again each time.
    fn sweep(&mut self) -> Result<WriteBatch, M::Error> {
        if self.transit.is_abandoned(self.locks, self.now) {
            self.transit.drop_arrival();
        }
        let mut swept = Spans::EMPTY;
        for span in self.transit.swept.iter() {
            if !self.kept.is_clear(&span)? {
                swept.insert(&span);
            }
        }
        let mut writes = WriteBatch::new();
        for span in self.transit.litter.clone().iter() {
            let room = SWEPT.saturating_sub(writes.ops().len());
            let mut held = self.kept.values_in(&span);
            for entry in held.by_ref().take(room) {
                writes = writes.delete(entry?.0);
            }
            let stopped = held.next().transpose()?.map(|(key, _)| key);
            let clean = match &stopped {
                Some(next) => span.split_at(next).map(|(clean, _rest)| clean),
                None => Some(span),
            };
            if let Some(clean) = clean {
                self.transit.litter = self.transit.litter.without(&Spans::from(&clean));
                swept.insert(&clean);
            }
            if stopped.is_some() {
                break;
            }
        }
        self.transit.swept = swept;
        Ok(writes)
    }
}

/// `writes`, and `value` as a state stores it, at `key`.
fn put(writes: WriteBatch, key: Vec<u8>, value: &[u8]) -> WriteBatch {
    match Stored::read(value) {
        Some(stored) => writes.put_for(key, stored.value(), stored.lifetime()),
        // Every value read as stored when it entered its parcel.
        None => writes,
    }
}

#[cfg(test)]
mod tests {
    use super::{Abort, Arrival, Decisions, Hand, Handing, Kept, Mover, Moving, Passage, Prepare};
    use super::{Procedures, SWEPT, Transit, Unhanded, Way};
    use crate::across::{Deadline, Primary, TxnId};
    use crate::command::Command;
    use crate::command::call::Call;
    use crate::command::install::{DaemonName, Fuel, Install};
    use crate::command::outcall::daemon::{DaemonCall, DaemonTurn};
    use crate::command::outcall::message::{Delivery, MessageId};
    use crate::command::script::asked::Asked;
    use crate::command::two_phase::{Contents, Decided, Record};
    use crate::command::txn::WriteBatch;
    use crate::db::draft::Draft;
    use crate::lifetime::{Lifetime, Parcel, Stored};
    use crate::outcome::Interpreted;
    use crate::span::{End, SpaceId, Span, Spans};
    use crate::state::{KvState, Locks, Sure as _};
    use crate::telling::Telling;
    use crate::version::Version;

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.into())).unwrap()
    }

    /// A state of `entries`, written by one command.
    fn state(entries: &[(&str, &str)]) -> KvState {
        let mut state = KvState::default();
        let batch = entries
            .iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(*key, *value)
            });
        let _applied = state.apply(Version::new(1), Command::Kv(batch)).sure();
        state
    }

    #[test]
    fn a_split_shares_out_what_is_to_be_swept() {
        let passage = Passage::new(
            TxnId::new(1),
            Primary::new(SpaceId::DEFAULT, "z"),
            Deadline::from_millis(9),
            span("m", "p"),
        );
        let mut left = Transit {
            arrival: Some(Arrival {
                passage,
                decisions: Decisions::none(),
            }),
            litter: Spans::from(span("a", "f")),
            swept: Spans::from(span("f", "h")),
            floor: Version::new(4),
        };
        let right = left.split_off(b"c");
        let mut rest = Spans::from(span("c", "f"));
        rest.insert(&span("m", "p"));
        let of = |litter, swept| Transit {
            arrival: None,
            litter,
            swept,
            floor: Version::new(4),
        };
        assert_eq!(left, of(Spans::from(span("a", "c")), Spans::EMPTY));
        let swept = Spans::from(span("f", "h"));
        assert_eq!(right, of(rest, swept), "with the span that did not come");
    }

    #[test]
    fn a_span_given_is_litter_and_one_taken_is_here() {
        let id = TxnId::new(1);
        let primary = Primary::new(SpaceId::DEFAULT, "n");
        let mut decisions = Decisions::none();
        let record = Record::new(
            primary.clone(),
            Deadline::from_millis(9),
            None,
            Decided::Aborted,
        );
        decisions.record(TxnId::new(7), record);
        let passage = Passage::new(id, primary, Deadline::from_millis(9), span("m", "p"));
        let mut transit = Transit {
            arrival: Some(Arrival { passage, decisions }),
            ..Transit::EMPTY
        };
        let mut locks = Locks::none();
        let mut change = |way, from, to| {
            let handing = Handing::new(way, span(from, to), Contents::new([0; 32]));
            let mut noted = Vec::new();
            let at = (id, Version::new(4));
            transit.change_hands(&mut locks, at, &handing, |one: TxnId| noted.push(one.get()));
            (transit.clone(), noted)
        };
        let litter = Spans::from(span("a", "c"));
        let (gave, noted) = change(Way::Give, "a", "c");
        assert_eq!((gave.litter, noted), (litter.clone(), Vec::new()));
        let taken = Transit {
            arrival: None,
            litter,
            swept: Spans::EMPTY,
            floor: Version::new(4),
        };
        let came = change(Way::Take, "m", "p");
        assert_eq!(came, (taken, vec![7]), "with its decisions");
        let went = change(Way::Give, "m", "p");
        assert_eq!(went.1, [7], "which go with it again");
    }

    #[test]
    fn a_span_is_expected_once_it_is_opened_and_no_other_beside_it() {
        let state = state(&[]);
        let passage = |id| {
            let primary = Primary::new(SpaceId::DEFAULT, "z");
            Passage::new(
                TxnId::new(id),
                primary,
                Deadline::from_millis(9),
                span("m", "p"),
            )
        };
        let mut transit = Transit {
            litter: Spans::from(span("m", "z")),
            swept: Spans::from(span("a", "n")),
            ..Transit::EMPTY
        };
        let mut locks = Locks::none();
        let mut open = |arriving| {
            let kept = Kept::new(&state.keys, Version::ZERO);
            let mut mover = Mover::new(kept, &mut transit, &mut locks, Deadline::from_millis(1));
            mover.hand(Hand::Open(arriving)).sure()
        };
        assert_eq!(open(passage(1)), Ok(WriteBatch::new()));
        let beside = open(passage(2));
        assert!(
            matches!(beside, Err(Abort::Held { by, .. }) if by == TxnId::new(1)),
            "{beside:?}"
        );
        let expected = Transit {
            arrival: Some(Arrival {
                passage: passage(1),
                decisions: Decisions::none(),
            }),
            litter: Spans::from(span("p", "z")),
            swept: Spans::from(span("a", "m")),
            ..Transit::EMPTY
        };
        assert_eq!(transit, expected, "what is left there is staged over");
    }

    #[test]
    fn a_lane_reads_as_far_back_as_the_state() {
        let floor = Version::new(4);
        let transit = Transit {
            litter: Spans::from(span("a", "f")),
            floor,
            ..Transit::EMPTY
        };
        let of_lane = Transit {
            floor,
            ..Transit::EMPTY
        };
        assert_eq!(transit.aside(), of_lane);
    }

    #[test]
    fn a_sweep_goes_on_where_the_last_one_stopped() {
        let keys: Vec<String> = (0..=SWEPT).map(|at| format!("b{at:04}")).collect();
        let held: Vec<(&str, &str)> = keys.iter().map(|key| (key.as_str(), "1")).collect();
        let mut state = state(&held);
        let mut transit = Transit {
            litter: Spans::from(span("b", "c")),
            ..Transit::EMPTY
        };
        let mut locks = Locks::none();
        let mut sweep = |of: &KvState, version| {
            let kept = Kept::new(&of.keys, Version::new(version));
            let mut mover = Mover::new(kept, &mut transit, &mut locks, Deadline::from_millis(1));
            let writes = mover.hand(Hand::Sweep).sure().unwrap();
            (writes, transit.litter.clone(), transit.swept.clone())
        };
        let last = keys.last().unwrap();
        let (writes, litter, swept) = sweep(&state, 1);
        assert_eq!(writes.ops().len(), SWEPT);
        assert_eq!(litter, Spans::from(span(last, "c")), "the last is left");
        assert_eq!(swept, Spans::from(span("b", last)));
        let _applied = state.apply(Version::new(2), Command::Kv(writes)).sure();
        let all = Spans::from(span("b", "c"));
        let rest = WriteBatch::new().delete(last.as_str());
        assert_eq!(sweep(&state, 2), (rest, Spans::EMPTY, all));
        // What was left of the values is gone once their versions are.
        assert_eq!(sweep(&state, 2).2, Spans::from(span("b", "c")));
        assert_eq!(sweep(&KvState::default(), 2).2, Spans::EMPTY);
    }

    #[test]
    fn a_span_that_was_swept_is_swept_again_once_it_came_and_went() {
        let mut transit = Transit {
            swept: Spans::from(span("m", "z")),
            ..Transit::EMPTY
        };
        assert_eq!(transit.strays(), Spans::from(span("m", "z")));
        transit.leave(&span("m", "p"));
        assert_eq!(transit.litter, Spans::from(span("m", "p")));
        assert_eq!(transit.swept, Spans::from(span("p", "z")));
        assert_eq!(transit.strays(), Spans::from(span("m", "z")));
    }

    #[test]
    fn a_span_is_clear_only_with_no_key() {
        let state = state(&[("b", "1")]);
        let kept = Kept::new(&state.keys, Version::new(1));
        assert!(!kept.is_clear(&span("a", "c")).sure());
        assert!(kept.is_clear(&span("c", "e")).sure());
    }

    #[test]
    fn staging_a_parcel_writes_only_what_differs() {
        let state = state(&[("b", "1"), ("c", "2"), ("d", "3"), ("x", "9")]);
        let kept = Kept::new(&state.keys, Version::new(1));
        let parcel = |entries: &[(&str, &str)]| {
            let stored = |value: &str| Stored::new(value.as_bytes(), Lifetime::Lasting).encode();
            let entries = entries
                .iter()
                .map(|(key, value)| (key.as_bytes().to_vec(), stored(value)));
            Parcel::of(entries.collect())
        };
        let writes = |entries| kept.instead(&span("a", "f"), parcel(entries)).sure();
        assert_eq!(
            writes(&[("a", "0"), ("b", "1"), ("c", "7"), ("e", "4")]),
            WriteBatch::new()
                .put("a", "0")
                .put("c", "7")
                .delete("d")
                .put("e", "4"),
            "the same value is not written again"
        );
        let none = WriteBatch::new().delete("b").delete("c").delete("d");
        assert_eq!(writes(&[]), none);
    }

    #[test]
    fn what_goes_with_a_span_tells_shards_whose_apps_differ_apart() {
        let all = span("a", "z");
        let (one, mut other) = (state(&[]), state(&[]));
        assert_eq!(
            one.moving().belongings(&all).unwrap(),
            other.moving().belongings(&all).unwrap()
        );
        let install = Command::Install(Install::Fuel(Fuel::new(7)));
        let _applied = other.apply(Version::new(2), install).sure();
        assert_ne!(
            one.moving().belongings(&all).unwrap(),
            other.moving().belongings(&all).unwrap()
        );
    }

    #[test]
    fn a_span_an_app_is_at_work_in_is_not_given() {
        let state = state(&[]);
        let shop = "shop".parse().unwrap();
        let call = Call::app(shop, b"p".to_vec(), Vec::new(), Vec::new());
        let home = call.home();
        let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::from_millis(9));
        let ran = |made: &Call| {
            let mut procedures = Procedures::default();
            let took = procedures.ran(
                (Version::new(1), Deadline::from_millis(1)),
                made,
                (
                    &Interpreted::Replied(Vec::new()),
                    &WriteBatch::new(),
                    &oleaph_graph::Touched::NONE,
                ),
                Asked::nothing(),
            );
            assert_eq!(took, Ok((Vec::new(), Vec::new())));
            procedures
        };
        let bot: DaemonName = "bot".parse().unwrap();
        let numbered = DaemonCall::new(bot.clone(), DaemonTurn::new(1, 1, 1), [1; 32]);
        let of_daemon = ran(&call.clone().from_daemon(bot, Some(numbered)));
        let took = ran(&call.delivering(delivery));
        let gives = |procedures: &Procedures, given: Span, now: u64| {
            let nothing = Draft::new(Version::ZERO).into_part(SpaceId::DEFAULT);
            let handing = Handing::new(Way::Give, given, Contents::new([0; 32]));
            let prepare = Prepare::alone(
                TxnId::new(1),
                Primary::new(SpaceId::DEFAULT, "z"),
                Deadline::from_millis(9),
                nothing.handing(handing),
            );
            let kept = Kept::new(&state.keys, Version::ZERO);
            let beside = (&state.transit, &state.locks);
            let moving = Moving::new(kept, beside, procedures, Deadline::from_millis(now));
            moving.passes(&prepare.unwrap())
        };
        let gives_at = |given, now| gives(&took, given, now);
        let next = [home.as_slice(), &[0]].concat();
        let there = Span::new(home, End::Before(next.clone())).unwrap();
        let beside = Span::new(next.clone(), End::Before([next, vec![0]].concat())).unwrap();
        // An hour past the message's moment.
        let last = 9 + 3_600_000;
        assert_eq!(gives_at(there.clone(), 1), Err(Unhanded::Busy.into()));
        assert_eq!(gives_at(there.clone(), last), Err(Unhanded::Busy.into()));
        assert_eq!(gives_at(there.clone(), last + 1), Ok(()), "forgotten");
        assert_eq!(gives_at(beside, 1), Ok(()));
        let busy = gives(&of_daemon, there, last + 1);
        assert_eq!(busy, Err(Unhanded::Busy.into()), "never forgotten");
        let elsewhere = Span::new("y", End::Before(b"yy".to_vec())).unwrap();
        assert_eq!(gives(&of_daemon, elsewhere, 1), Ok(()));
    }
    #[test]
    fn what_hands_a_span_on_does_nothing_else() {
        let state = state(&[]);
        let procedures = Procedures::default();
        let given = |draft: Draft| {
            let span = Span::new("y", End::Before(b"yy".to_vec())).unwrap();
            let handing = Handing::new(Way::Give, span, Contents::new([0; 32]));
            let prepare = Prepare::alone(
                TxnId::new(1),
                Primary::new(SpaceId::DEFAULT, "z"),
                Deadline::from_millis(9),
                draft.into_part(SpaceId::DEFAULT).handing(handing),
            );
            let kept = Kept::new(&state.keys, Version::ZERO);
            let beside = (&state.transit, &state.locks);
            let moving = Moving::new(kept, beside, &procedures, Deadline::from_millis(1));
            moving.passes(&prepare.unwrap())
        };
        let nothing = || Draft::new(Version::ZERO);
        assert_eq!(given(nothing()), Ok(()));
        let mut writes = nothing();
        writes.put("k", "1");
        assert_eq!(given(writes), Err(Unhanded::Unfit.into()));
        let mut tells = nothing();
        tells.tell(Telling::new("k", "hello").unwrap());
        assert_eq!(given(tells), Err(Unhanded::Unfit.into()));
    }
}
