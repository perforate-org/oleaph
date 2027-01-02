//! What a state holds for transactions across shards: the parts it
//! prepared, and how it decided each transaction it was told about.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Change, EdgeIntents, Touched};

use crate::across::{Deadline, Moments, Primary, TxnId};
use crate::command::hand::Passage;
use crate::command::outcall::cause::Cause;
use crate::command::two_phase::{Decide, Decided, Decision, PartDigest, Prepare};
use crate::command::two_phase::{Decisions, Record, split_off};
use crate::command::txn::{KvOp, ReadSet, WriteBatch};
use crate::group::meets;
use crate::outcome::{Abort, Outcome};
use crate::span::{Span, Spans};

use super::standing::{Stage, Standing};
use crate::version::Version;

/// The transactions across shards a state took part in.
///
/// A prepared transaction locks every key it read or writes: a write to a
/// key it read or writes, and a read of a key it writes, conflict with it
/// until it is decided. Decisions are kept, so a transaction is decided
/// once whatever is told twice, until a [`Collect`](crate::Collect)
/// forgets them: behind the fence nothing is prepared any more, and behind
/// the horizon forgotten up to nothing is decided any more, so forgotten
/// decisions are not missed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Locks {
    fence: Deadline,
    prepared: BTreeMap<TxnId, Arc<Held>>,
    /// Those made here, forgotten up to the fence at most.
    decisions: Decisions,
    /// The span held still for a handover not prepared yet, if one is.
    still: Option<Passage>,
}

/// A part prepared and not decided yet, with the digest its outline names
/// it by, the moment it was prepared at, and that from which a value it read
/// alive has expired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    prepare: Prepare,
    part: PartDigest,
    at: Deadline,
    until: Deadline,
}

impl Held {
    /// The moments its transaction may commit at, for all this part knows.
    fn moments(&self) -> Moments {
        Moments::past(self.at).until(self.until)
    }

    /// It is in the way until it is decided.
    fn in_the_way(&self) -> Abort {
        Abort::Held {
            by: self.prepare.id(),
            primary: self.prepare.primary().clone(),
            deadline: self.prepare.deadline(),
        }
    }

    /// Where it stands.
    fn standing(&self) -> Standing {
        let stage = Stage::Prepared {
            outline: self.prepare.outline().digest(),
            part: self.part,
            turn: self.prepare.turn(),
            moments: self.moments(),
        };
        Standing::new(
            self.prepare.primary().clone(),
            self.prepare.deadline(),
            stage,
        )
    }
}

const MOVING: u8 = 0;
const STILL: u8 = 1;

/// What aborts the handover `passage`.
pub(super) fn withdrawal(passage: &Passage) -> Decide {
    let (id, primary) = (passage.id(), passage.primary().clone());
    Decide::new(id, primary, passage.deadline(), Decision::Abort)
}

impl Locks {
    /// No transaction at all.
    pub(super) fn none() -> Self {
        Self {
            fence: Deadline::ZERO,
            prepared: BTreeMap::new(),
            decisions: Decisions::none(),
            still: None,
        }
    }

    /// What a lane of the state goes by of them: the parts prepared, and the
    /// span held still, which commands on keys run into.
    pub(super) fn aside(&self) -> Self {
        Self {
            prepared: self.prepared.clone(),
            still: self.still.clone(),
            ..Self::none()
        }
    }

    /// The first lock that reading `reads` and writing `writes` runs into.
    pub(super) fn conflict(&self, reads: &ReadSet, writes: &WriteBatch) -> Option<Abort> {
        let mut keys = writes.ops().iter().map(KvOp::key);
        if let Some(abort) = keys.find_map(|key| self.shuts(key)) {
            return Some(abort);
        }
        self.pending().find_map(|prepared| {
            let theirs = prepared.transaction();
            let written = writes
                .ops()
                .iter()
                .map(KvOp::key)
                .find(|key| theirs.writes_key(key) || theirs.read_key(key));
            let read = || reads.keys().iter().find(|key| theirs.writes_key(key));
            let scanned = || {
                theirs
                    .writes()
                    .ops()
                    .iter()
                    .map(KvOp::key)
                    .find(|key| reads.ranges().iter().any(|range| range.contains(key)))
            };
            let key = written
                .or_else(|| read().map(Vec::as_slice))
                .or_else(scanned)?;
            Some(Abort::Locked {
                key: key.to_vec(),
                by: prepared.id(),
                primary: prepared.primary().clone(),
                deadline: prepared.deadline(),
            })
        })
    }

    /// The spans no write goes to: one held still, and those of the parts
    /// prepared that give them away; each with the abort that says so, but
    /// not the one of `but`.
    fn shut(&self, but: Option<TxnId>) -> impl Iterator<Item = (&Span, Abort)> {
        let still = self.still.iter().map(|passage| {
            let abort = Abort::Held {
                by: passage.id(),
                primary: passage.primary().clone(),
                deadline: passage.deadline(),
            };
            (passage.id(), passage.span(), abort)
        });
        let given = self.prepared.iter().filter_map(|(id, held)| {
            let span = held.prepare.part().gives()?;
            Some((*id, span, held.in_the_way()))
        });
        still
            .chain(given)
            .filter(move |(id, ..)| Some(*id) != but)
            .map(|(_, span, abort)| (span, abort))
    }

    /// The part prepared that gives away the span of `key`, if one does.
    pub(super) fn gives(&self, key: &[u8]) -> Option<Abort> {
        let mut given = self.prepared.values().map(Arc::as_ref);
        given
            .find(|held| {
                let span = held.prepare.part().gives();
                span.is_some_and(|span| span.contains(key))
            })
            .map(Held::in_the_way)
    }

    /// What holds the span of `key` still, if anything: it takes no write.
    pub(super) fn shuts(&self, key: &[u8]) -> Option<Abort> {
        self.shut(None)
            .find_map(|(span, abort)| span.contains(key).then_some(abort))
    }

    /// What keeps `prepare` from being prepared, of the handovers here: it
    /// touches a span held still, or gives away one that a part prepared
    /// touches, or it takes one with the decision on a part still prepared
    /// here, which is told that decision first.
    pub(super) fn contends(
        &self,
        prepare: &Prepare,
        arriving: Option<&Decisions>,
    ) -> Option<Abort> {
        let shut = self.shut(Some(prepare.id()));
        if let Some((_, abort)) = shut.into_iter().find(|(span, _)| prepare.touches(span)) {
            return Some(abort);
        }
        let given = prepare.part().gives();
        let decided = |id: &TxnId| {
            let told = arriving.and_then(|decisions| decisions.decided(*id));
            told.is_some_and(|decided| decided != Decided::Aborted)
        };
        self.prepared
            .iter()
            .find(|(id, held)| given.is_some_and(|span| held.prepare.touches(span)) || decided(id))
            .map(|(_, held)| held.in_the_way())
    }

    /// Holds the span of `passage` still, unless another is, or its
    /// transaction came further already.
    pub(super) fn hold_still(&mut self, passage: Passage) -> Result<(), Abort> {
        let id = passage.id();
        if let Some(outcome) = self.told(id) {
            return outcome.into_result().map(drop);
        }
        if self.is_fenced(passage.deadline()) {
            return Err(Abort::Fenced(id));
        }
        if self.is_prepared(id) {
            return Ok(());
        }
        if let Some((_, abort)) = self.shut(Some(id)).next() {
            return Err(abort);
        }
        self.still = Some(passage);
        Ok(())
    }

    /// What aborts the handover whose span is held still, if one is.
    pub(super) fn withdrawal(&self) -> Option<Decide> {
        self.still.as_ref().map(withdrawal)
    }

    /// How every transaction decided here came out, in id order.
    pub(super) fn decisions(&self) -> impl Iterator<Item = (TxnId, Decided)> + '_ {
        self.decisions.iter()
    }

    /// The decisions kept on the transactions whose primary key is in
    /// `span`, as they go to another shard.
    pub(super) fn decisions_in(&self, span: &Span) -> Decisions {
        self.decisions.within(span)
    }

    /// Lets go of the decisions whose primary key is in `span`, which
    /// another shard holds now, telling `went` of each.
    pub(super) fn give(&mut self, span: &Span, went: impl FnMut(TxnId)) {
        self.decisions.drop_in(span, went);
    }

    /// Keeps `decisions`, which came with a span, made here at `version`,
    /// telling `came` of each. A part prepared here of a transaction they
    /// say aborted is dropped.
    pub(super) fn take(
        &mut self,
        decisions: &Decisions,
        version: Version,
        mut came: impl FnMut(TxnId),
    ) {
        for (id, decided) in decisions.iter() {
            if decided == Decided::Aborted {
                drop(self.prepared.remove(&id));
            }
        }
        // One prepared here still, of a transaction that committed, is
        // never there: [`Locks::contends`] waited for it.
        let prepared = &self.prepared;
        self.decisions.join(decisions, version, self.fence, |id| {
            let kept = !prepared.contains_key(&id);
            if kept {
                came(id);
            }
            kept
        });
    }

    /// The first part prepared that is in the way of changing `edges`,
    /// or that they are in the way of.
    pub(super) fn holds_edges(&self, edges: &EdgeIntents) -> Option<Abort> {
        let mut prepared = self.prepared.values().map(Arc::as_ref);
        prepared
            .find(|held| held.prepare.part().edges().contends(edges))
            .map(Held::in_the_way)
    }

    /// The first part prepared that read a list that `addition` may add to.
    pub(super) fn holds_lists(&self, addition: &Change) -> Option<Abort> {
        let mut prepared = self.prepared.values().map(Arc::as_ref);
        prepared
            .find(|held| held.prepare.part().edges().listed_before(addition))
            .map(Held::in_the_way)
    }

    /// What keeps a call from committing that read `reads`, wrote `writes` and
    /// `touched` the graph. What it leaves for its first key, `home`, besides
    /// its writes, stays there.
    pub(super) fn bars(
        &self,
        home: &[u8],
        (reads, writes): (&ReadSet, &WriteBatch),
        touched: &Touched,
    ) -> Option<Abort> {
        self.conflict(reads, writes)
            .or_else(|| self.shuts(home))
            .or_else(|| self.holds_touched(touched))
    }

    /// The first part prepared that is in the way of what a call `touched`
    /// in the graph, or what holds a partition of it still for a handover.
    pub(super) fn holds_touched(&self, touched: &Touched) -> Option<Abort> {
        let mut prepared = self.prepared.values().map(Arc::as_ref);
        let contends = |held: &&Held| touched.contends(held.prepare.part().edges());
        prepared.find(contends).map(Held::in_the_way).or_else(|| {
            let is_reached = |span| touched.reached().any(|vgps| meets(span, &vgps));
            let mut shut = self.shut(None);
            shut.find_map(|(span, abort)| is_reached(span).then_some(abort))
        })
    }

    /// The part prepared of a call that `cause` brought, if there is one:
    /// whether it ran is known once it is decided.
    pub(super) fn meets(&self, cause: &Cause) -> Option<Abort> {
        let mut prepared = self.prepared.values().map(Arc::as_ref);
        let meets = |held: &&Held| {
            let another = held.prepare.part().cause();
            another.is_some_and(|another| another.is_of(cause))
        };
        prepared.find(meets).map(Held::in_the_way)
    }

    /// What a prepare of transaction `id`, meant to be decided by
    /// `deadline`, comes to at `version` whatever its part: it was decided
    /// already, is behind the fence, or is prepared.
    pub(super) fn settled(
        &self,
        version: Version,
        (id, deadline): (TxnId, Deadline),
    ) -> Option<Outcome> {
        if let Some(outcome) = self.told(id) {
            return Some(outcome);
        }
        if self.is_fenced(deadline) {
            return Some(Outcome::Aborted(Abort::Fenced(id)));
        }
        let moments = self.moments(id)?;
        Some(Outcome::Prepared { version, moments })
    }

    /// What `id` came to, as an outcome, if it was decided.
    pub(super) fn told(&self, id: TxnId) -> Option<Outcome> {
        Some(match self.decided(id)? {
            Decided::Committed(at) => Outcome::Decided(at),
            Decided::Aborted => Outcome::Aborted(Abort::RolledBack(id)),
        })
    }

    /// How `id` was decided here, if it was.
    pub(super) fn decided(&self, id: TxnId) -> Option<Decided> {
        self.decisions.decided(id)
    }

    /// Where `id` stands here, if this state knows of it.
    pub(super) fn standing(&self, id: TxnId) -> Option<Standing> {
        match self.prepared.get(&id) {
            Some(held) => Some(held.standing()),
            None => Some(standing(self.decisions.get(id)?)),
        }
    }

    /// Where every transaction this state knows of stands, in id order.
    pub(super) fn standings(&self) -> impl Iterator<Item = (TxnId, Standing)> + '_ {
        let prepared = self
            .prepared
            .iter()
            .map(|(id, held)| (*id, held.standing()));
        let decided = self
            .decisions
            .records()
            .map(|(id, record)| (id, standing(record)));
        let mut all: Vec<(TxnId, Standing)> = prepared.chain(decided).collect();
        all.sort_unstable_by_key(|(id, _)| *id);
        all.into_iter()
    }

    /// The part of `id` prepared and not decided yet, if any.
    pub(super) fn prepared(&self, id: TxnId) -> Option<&Prepare> {
        self.prepared.get(&id).map(|held| &held.prepare)
    }

    /// Whether every prepared part is in `held`.
    pub(super) fn fits(&self, held: &Spans) -> bool {
        self.pending().all(|prepared| prepared.part().fits(held))
    }

    /// Whether any transaction is prepared and not decided yet.
    pub(super) fn is_locked(&self) -> bool {
        !self.prepared.is_empty()
    }

    /// Whether nothing is in the way of any read: no transaction is prepared and
    /// not decided yet, and no span held still.
    pub(super) fn is_clear(&self) -> bool {
        !self.is_locked() && self.shut(None).next().is_none()
    }

    /// Whether `id` is prepared and not decided yet.
    pub(super) fn is_prepared(&self, id: TxnId) -> bool {
        self.prepared(id).is_some()
    }

    /// The moments `id` may commit at, for its part here, if that is
    /// prepared and not decided yet.
    pub(super) fn moments(&self, id: TxnId) -> Option<Moments> {
        self.prepared.get(&id).map(|held| held.moments())
    }

    /// The earliest moment a part held here was prepared at, if any is
    /// held.
    pub(super) fn earliest(&self) -> Option<Deadline> {
        self.prepared.values().map(|held| held.at).min()
    }

    /// The part held here that was prepared first, as what is in the way
    /// of `moment`, if it was prepared before it.
    pub(super) fn held_before(&self, moment: Deadline) -> Option<Abort> {
        let first = self.prepared.values().min_by_key(|held| held.at)?;
        (first.at < moment).then(|| first.in_the_way())
    }

    /// Whether a part held here that is not decided yet, and was prepared
    /// before `moment`, changes something if it commits.
    pub(super) fn may_change_before(&self, moment: Deadline) -> bool {
        let mut before = self.prepared.values().filter(|held| held.at < moment);
        before.any(|held| !held.prepare.part().only_reads())
    }

    /// The transactions prepared and not decided yet.
    pub(super) fn pending(&self) -> impl Iterator<Item = &Prepare> {
        self.prepared.values().map(|held| &held.prepare)
    }

    /// Whether a transaction with `deadline` is behind the fence: one
    /// this state prepares no part of any more.
    pub(super) fn is_fenced(&self, deadline: Deadline) -> bool {
        deadline < self.fence
    }

    /// Whether a decision on a transaction with `deadline` may have been
    /// forgotten: one this state does not know of may have been decided.
    pub(super) fn is_forgotten(&self, deadline: Deadline) -> bool {
        deadline < self.decisions.forgotten()
    }

    /// Moves the fence up to `horizon`, unless a transaction with a
    /// deadline before it is prepared: then that transaction.
    pub(super) fn fence(&mut self, horizon: Deadline) -> Result<(), Abort> {
        let held = self
            .prepared
            .values()
            .find(|held| held.prepare.deadline() < horizon);
        if let Some(held) = held {
            return Err(held.in_the_way());
        }
        self.fence = self.fence.max(horizon);
        // Its transaction is not prepared here any more.
        drop(self.still.take_if(|passage| passage.deadline() < horizon));
        Ok(())
    }

    /// Forgets the decisions on the transactions whose deadline is before
    /// `horizon` and the fence, telling `forgot` of each.
    pub(super) fn forget(&mut self, horizon: Deadline, forgot: impl FnMut(TxnId)) {
        self.decisions.forget(horizon.min(self.fence), forgot);
    }

    /// Holds `prepare`, whose part the outline names by `part`, from the
    /// moment `at` until it is decided. A value it read expires at `until`.
    pub(super) fn lock(
        &mut self,
        prepare: Prepare,
        part: PartDigest,
        (at, until): (Deadline, Deadline),
    ) {
        self.lapse(prepare.id());
        let held = Held {
            prepare,
            part,
            at,
            until,
        };
        drop(self.prepared.insert(held.prepare.id(), Arc::new(held)));
    }

    /// Lets go of the part of `id` held for an earlier turn than `turn` of the
    /// same transaction, decided at `primary` by `deadline`, if one is: for what is
    /// to take its place, or for [`Locks::restore`].
    ///
    /// Whoever lets a later turn in knows by then that the primary holds that
    /// too, and so commits none before it.
    pub(super) fn lift(
        &mut self,
        id: TxnId,
        (primary, deadline, turn): (&Primary, Deadline, u32),
    ) -> Option<Arc<Held>> {
        let held = &self.prepared.get(&id)?.prepare;
        let same = held.primary() == primary && held.deadline() == deadline;
        if !same || held.turn() >= turn {
            return None;
        }
        self.prepared.remove(&id)
    }

    /// Holds `lifted` again, as nothing took its place.
    pub(super) fn restore(&mut self, lifted: Arc<Held>) {
        drop(self.prepared.insert(lifted.prepare.id(), lifted));
    }

    /// Holds the span of the handover `id` still no more.
    fn lapse(&mut self, id: TxnId) {
        drop(self.still.take_if(|passage| passage.id() == id));
    }

    /// Records that `id`, decided at `primary`, whose deadline is
    /// `deadline`, came to `decided`, and hands back its
    /// prepared part, if it had one. The deadline its part was prepared
    /// with stands over `deadline`.
    pub(super) fn decide(
        &mut self,
        id: TxnId,
        primary: &Primary,
        deadline: Deadline,
        decided: Decided,
    ) -> Option<Prepare> {
        self.lapse(id);
        let prepared = self.prepared.remove(&id);
        let prepared = prepared.map(|held| Arc::unwrap_or_clone(held).prepare);
        if let Some(prepared) = &prepared {
            self.settle(prepared, decided);
        } else {
            let record = Record::new(primary.clone(), deadline, None, decided);
            self.decisions.record(id, record);
        }
        prepared
    }

    /// Records that the transaction of `prepare`, held no more or never,
    /// came to `decided`.
    pub(super) fn settle(&mut self, prepare: &Prepare, decided: Decided) {
        let (primary, outline) = (prepare.primary().clone(), prepare.outline().digest());
        let record = Record::new(primary, prepare.deadline(), Some(outline), decided);
        self.decisions.record(prepare.id(), record);
    }

    /// Moves what belongs to the keys at or after `at` into the locks this
    /// returns: the transactions whose primary key is there. Both halves
    /// keep the fence and the horizon forgotten up to; neither holds a span
    /// still any more, which the split may have cut.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        self.still = None;
        Self {
            fence: self.fence,
            prepared: split_off(&mut self.prepared, |held| held.prepare.is_decided_from(at)),
            decisions: self.decisions.split_off(at),
            still: None,
        }
    }

    /// Writes `fence u64 | prepared u32 | (prepare | moment u64 |
    /// until u64)* | decisions | still`, the prepares in id order as [`Prepare`] encodes
    /// them and the decisions as [`Decisions`] does; still is tag 0 for none,
    /// or 1 and the [`Passage`].
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.fence.nanos().to_le_bytes())?;
        let count = u32::try_from(self.prepared.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for held in self.prepared.values() {
            let mut encoded = Vec::new();
            held.prepare
                .encode(&mut encoded)
                .map_err(io::Error::other)?;
            held.at.encode(&mut encoded);
            held.until.encode(&mut encoded);
            out.write_all(&encoded)?;
        }
        self.decisions.encode(out)?;
        let Some(passage) = &self.still else {
            return out.write_all(&[MOVING]);
        };
        let mut still = vec![STILL];
        passage.encode(&mut still)?;
        out.write_all(&still)
    }

    /// Reads locks written by [`Locks::encode`] off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let mut locks = Self::none();
        locks.fence = Deadline::from_nanos(reader.read()?);
        for _ in 0..reader.read::<u32>()? {
            let prepared = Prepare::decode(reader)?;
            let after = locks
                .prepared
                .last_key_value()
                .is_none_or(|(last, _)| *last < prepared.id());
            let part = prepared.listed().ok_or(DecodeError::Invalid)?;
            if !after || locks.is_fenced(prepared.deadline()) {
                return Err(DecodeError::Invalid);
            }
            let moments = (Deadline::decode(reader)?, Deadline::decode(reader)?);
            locks.lock(prepared, part, moments);
        }
        locks.decisions = Decisions::read(reader, newest)?;
        let both = |(id, _)| locks.is_prepared(id);
        if locks.decisions.forgotten() > locks.fence || locks.decisions.iter().any(both) {
            return Err(DecodeError::Invalid);
        }
        locks.still = match reader.read::<u8>()? {
            MOVING => None,
            STILL => Some(Passage::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(locks)
    }
}

/// Where the transaction `record` tells of stands.
fn standing(record: &Record) -> Standing {
    let stage = Stage::Decided {
        outline: record.outline(),
        decided: record.decided(),
    };
    Standing::new(record.primary().clone(), record.deadline(), stage)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Locks, MOVING};
    use crate::across::{Deadline, Primary, Stamp, TxnId};
    use crate::command::hand::Passage;
    use crate::command::two_phase::{Decided, Prepare};
    use crate::db::draft::Draft;
    use crate::span::{End, SpaceId, Span};
    use crate::version::Version;

    /// Locks fenced at `fence` with the transactions `prepared`, then
    /// `decided`, each committed at its version or aborted; every deadline
    /// is 1.
    fn encode(fence: u64, prepared: &[u128], decided: &[(u128, Option<u64>)]) -> Vec<u8> {
        let mut out = fence.to_le_bytes().to_vec();
        out.extend_from_slice(&u32::try_from(prepared.len()).unwrap().to_le_bytes());
        for id in prepared {
            let prepare = Prepare::alone(
                TxnId::new(*id),
                Primary::new(SpaceId::DEFAULT, "p"),
                Deadline::from_nanos(1),
                Draft::new(Version::ZERO).into_part(SpaceId::DEFAULT),
            )
            .unwrap();
            prepare.encode(&mut out).unwrap();
            Deadline::from_nanos(1).encode(&mut out);
            Deadline::MAX.encode(&mut out);
        }
        // Nothing is forgotten.
        out.extend_from_slice(&0_u64.to_le_bytes());
        out.extend_from_slice(&u32::try_from(decided.len()).unwrap().to_le_bytes());
        for (id, committed) in decided {
            out.extend_from_slice(&id.to_le_bytes());
            Primary::new(SpaceId::DEFAULT, "p")
                .encode(&mut out)
                .unwrap();
            out.extend_from_slice(&1_u64.to_le_bytes());
            match committed {
                Some(version) => {
                    out.push(1);
                    Stamp::new(Version::new(*version), Deadline::from_nanos(1)).encode(&mut out);
                }
                None => out.push(2),
            }
            // No outline.
            out.push(0);
        }
        out.push(MOVING);
        out
    }

    /// The locks `encoded` holds, read back as of version 3.
    fn decode(encoded: &[u8]) -> Result<Locks, DecodeError> {
        let mut reader = Reader::new(encoded);
        let locks = Locks::decode(&mut reader, Version::new(3))?;
        reader.finish()?;
        Ok(locks)
    }

    #[test]
    fn a_span_is_held_still_until_decided_or_fenced() {
        let id = TxnId::new(1);
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        let span = Span::new("b", End::Unbounded).unwrap();
        let held = || {
            let mut locks = decode(&encode(0, &[], &[])).unwrap();
            let passage = Passage::new(id, primary.clone(), Deadline::from_millis(5), span.clone());
            locks.hold_still(passage).unwrap();
            locks
        };
        let mut locks = held();
        locks.fence(Deadline::from_millis(5)).unwrap();
        assert_eq!(locks, {
            let mut same = held();
            same.fence = Deadline::from_millis(5);
            same
        });
        locks.fence(Deadline::from_millis(6)).unwrap();
        assert_eq!(locks.still, None, "past its deadline");
        for (other, still) in [(id, false), (TxnId::new(2), true)] {
            let mut decided = held();
            let _none = decided.decide(other, &primary, Deadline::from_millis(5), Decided::Aborted);
            assert_eq!(decided.still.is_some(), still, "{other} decided");
        }
    }

    #[test]
    fn a_read_is_clear_of_locks_where_nothing_is_prepared_or_held_still() {
        let clear = |prepared: &[u128]| decode(&encode(0, prepared, &[(2, None)])).unwrap();
        assert!(clear(&[]).is_clear());
        assert!(!clear(&[1]).is_clear(), "one is not decided");
        let mut still = clear(&[]);
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        let span = Span::new("b", End::Unbounded).unwrap();
        let passage = Passage::new(TxnId::new(1), primary, Deadline::from_millis(5), span);
        still.hold_still(passage).unwrap();
        assert!(!still.is_clear(), "a span is held still");
    }

    #[test]
    fn a_lane_goes_by_the_span_held_still() {
        let mut locks = decode(&encode(0, &[], &[])).unwrap();
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        let span = Span::new("b", End::Unbounded).unwrap();
        let passage = Passage::new(TxnId::new(1), primary, Deadline::from_millis(5), span);
        locks.hold_still(passage).unwrap();
        let of_lane = locks.aside();
        assert_eq!(of_lane.still, locks.still);
    }

    #[test]
    fn nothing_is_forgotten_past_the_fence() {
        let forgotten = |up_to: u64| {
            let mut encoded = encode(2, &[], &[]);
            let horizon = up_to.to_le_bytes();
            drop(encoded.splice(12..20, horizon));
            decode(&encoded)
        };
        let locks = forgotten(2).unwrap();
        assert!(
            locks.is_forgotten(Deadline::from_nanos(1)),
            "before the horizon"
        );
        assert!(!locks.is_forgotten(Deadline::from_nanos(2)), "at it");
        assert_eq!(forgotten(3), Err(DecodeError::Invalid), "past it");
    }

    #[test]
    fn malformed_locks_are_rejected() {
        let valid = encode(1, &[1], &[(2, Some(3)), (3, None)]);
        assert!(decode(&valid).is_ok(), "valid");
        let behind = encode(2, &[], &[(2, Some(3))]);
        assert!(decode(&behind).is_ok(), "a decision behind the fence");
        for (fence, prepared, decided, what) in [
            (0, &[1, 1][..], &[][..], "prepared twice"),
            (0, &[2, 1], &[], "prepared out of order"),
            (0, &[], &[(2, None), (2, None)], "decided twice"),
            (0, &[], &[(3, None), (2, None)], "decided out of order"),
            (0, &[], &[(2, Some(4))], "committed after the state"),
            (0, &[1], &[(1, None)], "prepared and decided"),
            (2, &[1], &[], "prepared behind the fence"),
        ] {
            let malformed = encode(fence, prepared, decided);
            assert_eq!(decode(&malformed), Err(DecodeError::Invalid), "{what}");
        }
    }
}
