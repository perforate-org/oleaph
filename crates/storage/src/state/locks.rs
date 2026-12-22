//! What a state holds for transactions across shards: the parts it
//! prepared, and how it decided each transaction it was told about.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::EdgeIntents;

use crate::across::{Deadline, Primary, Stamp, TxnId};
use crate::command::batch::{KvOp, WriteBatch};
use crate::command::hand::Passage;
use crate::command::two_phase::{Decided, OutlineDigest, PartDigest, Prepare};
use crate::outcome::{Abort, Outcome};
use crate::span::{Span, Spans};

use super::standing::{Stage, Standing};
use crate::command::txn::ReadSet;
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
    /// Decisions on transactions with a deadline before this are forgotten.
    /// Never past the fence.
    forgotten: Deadline,
    prepared: BTreeMap<TxnId, Held>,
    decided: BTreeMap<TxnId, Record>,
    /// The span held still for a handover not prepared yet, if one is.
    still: Option<Passage>,
}

/// A part prepared and not decided yet, with the digest its outline names
/// it by and the moment it was prepared at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    prepare: Prepare,
    part: PartDigest,
    at: Deadline,
}

impl Held {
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
            at: self.at,
        };
        Standing::new(
            self.prepare.primary().clone(),
            self.prepare.deadline(),
            stage,
        )
    }
}

/// A decision, where its transaction is decided, whose key tells which half
/// of a split keeps it, its deadline, which tells when it may be
/// forgotten, and the outline its part here was prepared with, if it had
/// one, which tells which transaction it was.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    primary: Primary,
    deadline: Deadline,
    outline: Option<OutlineDigest>,
    decided: Decided,
}

impl Record {
    /// The record, of a decision that applied at `version`.
    fn made_at(&self, version: Version) -> Self {
        let decided = match self.decided {
            Decided::Committed(at) => Decided::Committed(Stamp::new(version, at.moment())),
            Decided::Aborted => Decided::Aborted,
        };
        Self {
            decided,
            ..self.clone()
        }
    }

    fn standing(&self) -> Standing {
        let stage = Stage::Decided {
            outline: self.outline,
            decided: self.decided,
        };
        Standing::new(self.primary.clone(), self.deadline, stage)
    }
}

const DECIDED_COMMITTED: u8 = 1;
const DECIDED_ABORTED: u8 = 2;

const UNOUTLINED: u8 = 0;
const OUTLINED: u8 = 1;

const MOVING: u8 = 0;
const STILL: u8 = 1;

impl Locks {
    /// No transaction at all.
    pub(super) const EMPTY: Self = Self {
        fence: Deadline::new(0),
        forgotten: Deadline::new(0),
        prepared: BTreeMap::new(),
        decided: BTreeMap::new(),
        still: None,
    };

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
        let mut given = self.prepared.values();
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
            arriving.is_some_and(|decisions| {
                let record = decisions.decided.get(id);
                record.is_some_and(|record| record.decided != Decided::Aborted)
            })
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

    /// The decisions kept on the transactions whose primary key is in
    /// `span`, as they go to another shard.
    pub(super) fn decisions_in(&self, span: &Span) -> Decisions {
        let within = self.decided.iter();
        Decisions {
            forgotten: self.forgotten,
            decided: within
                .filter(|(_, record)| span.contains(record.primary.key()))
                .map(|(id, record)| (*id, record.made_at(Version::ZERO)))
                .collect(),
        }
    }

    /// Lets go of the decisions whose primary key is in `span`, which
    /// another shard holds now, telling `went` of each.
    pub(super) fn give(&mut self, span: &Span, mut went: impl FnMut(TxnId)) {
        self.decided.retain(|id, record| {
            let gone = span.contains(record.primary.key());
            if gone {
                went(*id);
            }
            !gone
        });
    }

    /// Keeps `decisions`, which came with a span, made here at `version`,
    /// telling `came` of each. A part prepared here of a transaction they
    /// say aborted is dropped.
    pub(super) fn take(
        &mut self,
        decisions: Decisions,
        version: Version,
        mut came: impl FnMut(TxnId),
    ) {
        // What the other shard forgot, every shard was fenced for.
        self.forgotten = self.forgotten.max(decisions.forgotten.min(self.fence));
        for (id, record) in decisions.decided {
            if record.decided == Decided::Aborted {
                drop(self.prepared.remove(&id));
            }
            // One prepared here still, of a transaction that committed, is
            // never there: [`Locks::contends`] waited for it.
            if !self.prepared.contains_key(&id) {
                let _kept: &mut Record = self
                    .decided
                    .entry(id)
                    .or_insert_with(|| record.made_at(version));
                came(id);
            }
        }
    }

    /// The first part prepared that is in the way of changing `edges`,
    /// or that they are in the way of.
    pub(super) fn holds_edges(&self, edges: &EdgeIntents) -> Option<Abort> {
        self.prepared
            .values()
            .find(|held| held.prepare.part().edges().contends(edges))
            .map(Held::in_the_way)
    }

    /// What `id` came to, as an outcome, if it was decided.
    pub(super) fn told(&self, id: TxnId) -> Option<Outcome> {
        Some(match self.decided.get(&id)?.decided {
            Decided::Committed(at) => Outcome::Decided(at),
            Decided::Aborted => Outcome::Aborted(Abort::RolledBack(id)),
        })
    }

    /// How `id` was decided here, if it was.
    pub(super) fn decided(&self, id: TxnId) -> Option<Decided> {
        Some(self.decided.get(&id)?.decided)
    }

    /// Where `id` stands here, if this state knows of it.
    pub(super) fn standing(&self, id: TxnId) -> Option<Standing> {
        match self.prepared.get(&id) {
            Some(held) => Some(held.standing()),
            None => Some(self.decided.get(&id)?.standing()),
        }
    }

    /// Where every transaction this state knows of stands, in id order.
    pub(super) fn standings(&self) -> impl Iterator<Item = (TxnId, Standing)> + '_ {
        let prepared = self
            .prepared
            .iter()
            .map(|(id, held)| (*id, held.standing()));
        let decided = self
            .decided
            .iter()
            .map(|(id, record)| (*id, record.standing()));
        let mut all: Vec<(TxnId, Standing)> = prepared.chain(decided).collect();
        all.sort_unstable_by_key(|(id, _)| *id);
        all.into_iter()
    }

    /// Every decision kept, in id order.
    pub(super) fn decisions(&self) -> impl Iterator<Item = (TxnId, Decided)> + '_ {
        self.decided
            .iter()
            .map(|(id, record)| (*id, record.decided))
    }

    /// The part of `id` prepared and not decided yet, if any.
    pub(super) fn prepared(&self, id: TxnId) -> Option<&Prepare> {
        self.prepared.get(&id).map(|held| &held.prepare)
    }

    /// Whether `id` is prepared and not decided yet.
    pub(super) fn is_prepared(&self, id: TxnId) -> bool {
        self.prepared(id).is_some()
    }

    /// Whether every prepared part is in `held`.
    pub(super) fn fits(&self, held: &Spans) -> bool {
        self.pending().all(|prepared| prepared.part().fits(held))
    }

    /// Whether any transaction is prepared and not decided yet.
    pub(super) fn is_locked(&self) -> bool {
        !self.prepared.is_empty()
    }

    /// The moment `id`'s part was prepared at, if it is prepared and not
    /// decided yet.
    pub(super) fn prepared_at(&self, id: TxnId) -> Option<Deadline> {
        self.prepared.get(&id).map(|held| held.at)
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
        deadline < self.forgotten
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
    pub(super) fn forget(&mut self, horizon: Deadline, mut forgot: impl FnMut(TxnId)) {
        let before = horizon.min(self.fence);
        self.forgotten = self.forgotten.max(before);
        self.decided.retain(|id, record| {
            let kept = record.deadline >= before;
            if !kept {
                forgot(*id);
            }
            kept
        });
    }

    /// Holds `prepare`, whose part the outline names by `part`, from the
    /// moment `at` until it is decided.
    pub(super) fn lock(&mut self, prepare: Prepare, part: PartDigest, at: Deadline) {
        self.lapse(prepare.id());
        drop(
            self.prepared
                .insert(prepare.id(), Held { prepare, part, at }),
        );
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
        let prepared = self.prepared.remove(&id).map(|held| held.prepare);
        let record = Record {
            primary: primary.clone(),
            deadline: prepared.as_ref().map_or(deadline, Prepare::deadline),
            outline: prepared
                .as_ref()
                .map(|prepared| prepared.outline().digest()),
            decided,
        };
        drop(self.decided.insert(id, record));
        prepared
    }

    /// Moves what belongs to the keys at or after `at` into the locks this
    /// returns: the transactions whose primary key is there. Both halves
    /// keep the fence and the horizon forgotten up to; neither holds a span
    /// still any more, which the split may have cut.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        self.still = None;
        Self {
            fence: self.fence,
            forgotten: self.forgotten,
            prepared: split_off(&mut self.prepared, |held| held.prepare.is_decided_from(at)),
            decided: split_off(&mut self.decided, |record| record.primary.is_from(at)),
            still: None,
        }
    }

    /// Writes `fence u64 | forgotten u64 | prepared u32 | (prepare | moment u64)* |
    /// decided u32 | (id u128 | primary | deadline u64 | tag u8 | stamp? |
    /// outline)* | still`, each in id order, prepares as [`Prepare`] encodes them;
    /// tag 1 is a commit at the [`Stamp`], tag 2 an abort; the outline is
    /// tag 0 for none, or 1 and its 32 bytes, and still tag 0 for none, or
    /// 1 and the [`Passage`].
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.fence.millis().to_le_bytes())?;
        out.write_all(&self.forgotten.millis().to_le_bytes())?;
        put_count(out, self.prepared.len())?;
        for held in self.prepared.values() {
            let mut encoded = Vec::new();
            held.prepare
                .encode(&mut encoded)
                .map_err(io::Error::other)?;
            held.at.encode(&mut encoded);
            out.write_all(&encoded)?;
        }
        put_records(out, &self.decided)?;
        let Some(passage) = &self.still else {
            return out.write_all(&[MOVING]);
        };
        let mut still = vec![STILL];
        passage.encode(&mut still)?;
        out.write_all(&still)
    }

    /// Reads locks written by [`Locks::encode`] off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let mut locks = Self::EMPTY;
        locks.fence = Deadline::new(reader.read()?);
        locks.forgotten = Deadline::new(reader.read()?);
        if locks.forgotten > locks.fence {
            return Err(DecodeError::Invalid);
        }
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
            locks.lock(prepared, part, Deadline::decode(reader)?);
        }
        locks.decided = read_records(reader, newest)?;
        if locks.decided.keys().any(|id| locks.is_prepared(*id)) {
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

/// The decisions of a shard on the transactions whose primary key is in a
/// span, as they go with it to another shard: how each came out, and when,
/// but not at which version, which means nothing there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decisions {
    /// Up to where the shard forgot decisions.
    forgotten: Deadline,
    decided: BTreeMap<TxnId, Record>,
}

impl Decisions {
    /// None at all.
    pub(super) const NONE: Self = Self {
        forgotten: Deadline::new(0),
        decided: BTreeMap::new(),
    };

    /// Appends `forgotten u64 | records`, as the locks of a state write
    /// theirs.
    ///
    /// # Errors
    ///
    /// When there are too many or a key is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.forgotten.millis().to_le_bytes())?;
        put_records(out, &self.decided)
    }

    /// Reads decisions written by [`Decisions::encode`].
    ///
    /// # Errors
    ///
    /// When they do not decode, or name a version.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            forgotten: Deadline::decode(reader)?,
            decided: read_records(reader, Version::ZERO)?,
        })
    }
}

/// Writes `decided u32 | (id u128 | primary | deadline u64 | tag u8 |
/// stamp? | outline)*`, as [`Locks::encode`] says.
fn put_records(
    out: &mut (impl Write + ?Sized),
    decided: &BTreeMap<TxnId, Record>,
) -> io::Result<()> {
    put_count(out, decided.len())?;
    for (id, record) in decided {
        let mut encoded = Vec::new();
        id.encode(&mut encoded);
        record.primary.encode(&mut encoded)?;
        record.deadline.encode(&mut encoded);
        match record.decided {
            Decided::Committed(at) => {
                encoded.push(DECIDED_COMMITTED);
                at.encode(&mut encoded);
            }
            Decided::Aborted => encoded.push(DECIDED_ABORTED),
        }
        match record.outline {
            Some(outline) => {
                encoded.push(OUTLINED);
                encoded.extend_from_slice(outline.as_bytes());
            }
            None => encoded.push(UNOUTLINED),
        }
        out.write_all(&encoded)?;
    }
    Ok(())
}

/// Reads what [`put_records`] wrote, in id order, none committed at a
/// version past `newest`.
fn read_records(
    reader: &mut Reader<'_>,
    newest: Version,
) -> Result<BTreeMap<TxnId, Record>, DecodeError> {
    let mut records: BTreeMap<TxnId, Record> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let id = TxnId::decode(reader)?;
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::new(reader.read()?);
        let decided = match reader.read::<u8>()? {
            DECIDED_COMMITTED => Decided::Committed(Stamp::decode(reader)?),
            DECIDED_ABORTED => Decided::Aborted,
            other => return Err(DecodeError::Tag(other)),
        };
        let outline = match reader.read::<u8>()? {
            UNOUTLINED => None,
            OUTLINED => Some(OutlineDigest::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let ordered = records.last_key_value().is_none_or(|(last, _)| *last < id);
        let past = !matches!(decided, Decided::Committed(at) if at.version() > newest);
        if !ordered || !past {
            return Err(DecodeError::Invalid);
        }
        let record = Record {
            primary,
            deadline,
            outline,
            decided,
        };
        drop(records.insert(id, record));
    }
    Ok(records)
}

/// Moves the entries of `map` that belong `right` into the map it returns.
fn split_off<V>(map: &mut BTreeMap<TxnId, V>, right: impl Fn(&V) -> bool) -> BTreeMap<TxnId, V> {
    let (moved, kept) = std::mem::take(map)
        .into_iter()
        .partition(|(_, value)| right(value));
    *map = kept;
    moved
}

/// Writes `len` as a `u32` count.
fn put_count(out: &mut (impl Write + ?Sized), len: usize) -> io::Result<()> {
    let count = u32::try_from(len).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{DECIDED_ABORTED, DECIDED_COMMITTED, Locks, MOVING, UNOUTLINED};
    use crate::across::{Deadline, Primary, Stamp, TxnId};
    use crate::command::two_phase::Prepare;
    use crate::draft::Draft;
    use crate::span::NamespaceId;
    use crate::version::Version;

    /// Locks fenced at `fence` with the transactions `prepared`, then
    /// `decided`, each committed at its version or aborted; every deadline
    /// is 1.
    fn encode(fence: u64, prepared: &[u128], decided: &[(u128, Option<u64>)]) -> Vec<u8> {
        let mut out = fence.to_le_bytes().to_vec();
        out.extend_from_slice(&0_u64.to_le_bytes());
        out.extend_from_slice(&u32::try_from(prepared.len()).unwrap().to_le_bytes());
        for id in prepared {
            let prepare = Prepare::alone(
                TxnId::new(*id),
                Primary::new(NamespaceId::DEFAULT, "p"),
                Deadline::new(1),
                Draft::new(Version::ZERO).into_part(NamespaceId::DEFAULT),
            )
            .unwrap();
            prepare.encode(&mut out).unwrap();
            Deadline::new(1).encode(&mut out);
        }
        out.extend_from_slice(&u32::try_from(decided.len()).unwrap().to_le_bytes());
        for (id, committed) in decided {
            out.extend_from_slice(&id.to_le_bytes());
            Primary::new(NamespaceId::DEFAULT, "p")
                .encode(&mut out)
                .unwrap();
            out.extend_from_slice(&1_u64.to_le_bytes());
            match committed {
                Some(version) => {
                    out.push(DECIDED_COMMITTED);
                    Stamp::new(Version::new(*version), Deadline::new(1)).encode(&mut out);
                }
                None => out.push(DECIDED_ABORTED),
            }
            out.push(UNOUTLINED);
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
    fn nothing_is_forgotten_past_the_fence() {
        let forgotten = |up_to: u64| {
            let mut encoded = encode(2, &[], &[]);
            let horizon = up_to.to_le_bytes();
            drop(encoded.splice(8..16, horizon));
            decode(&encoded)
        };
        let locks = forgotten(2).unwrap();
        assert!(locks.is_forgotten(Deadline::new(1)), "before the horizon");
        assert!(!locks.is_forgotten(Deadline::new(2)), "at it");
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
