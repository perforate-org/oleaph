//! What a replica keeps as a witness of writes on the fast path (CURP),
//! and what a new leader takes back from its voters' records.
//!
//! A writer sends a write on the fast path to the leader and to every
//! replica at once. A replica records it, with the term it is in, if no
//! write it holds touches one of its keys; the leader appends it to its
//! log and records it in its own term. The write is done once the leader
//! appended it and a superquorum of replicas, f + ⌈f/2⌉ + 1 of n = 2f + 1,
//! the leader among them, recorded it in the leader's term. A replica
//! forgets a record once its log committed the write. A voter sends its
//! records with its vote, and a new leader appends each write that
//! ⌈f/2⌉ + 1 of a quorum's voters hold and its log lacks, and then its
//! blank entry: once that commits, so did every write done before its
//! term, and a replica forgets its records of earlier terms, of writes
//! never done.
//!
//! A replica that lost its disk lost its records too, though it told a
//! writer of them. So the leader names, with its answer, the incarnation in
//! which it last heard from each other voter, and the writer counts no
//! record of another ([`Witnesses`]).
//!
//! A replica tells the leader of a record it held for long, of a write
//! its log does not hold, as one whose writer reached the witnesses but
//! not the leader may be: the leader drops the write, which never
//! applies from then on, and the replicas forget their records once the
//! drop commits. `specs/curp` models it, and `lean/Raft/Theorems.lean`
//! proves that no write that is done is lost.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use crate::log::{Fast, FastId, Testimony};
use crate::members::Members;
use crate::message::{Disk, MOST_UNHEARD};
use crate::position::{Incarnation, Term, Time};

#[cfg(test)]
mod tests;

/// What a replica made of a write it was asked to witness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Witnessed {
    /// It holds a record of the write.
    Recorded {
        /// The term it made the record in.
        term: Term,
        /// The incarnation it holds the record in.
        incarnation: Incarnation,
    },
    /// It holds another write that touches one of its keys.
    Clashes(FastId),
    /// It leads: the write goes to it as the leader, which appends it.
    Leads,
    /// It votes in no group, so its record would count for nothing.
    Outside,
}

/// Whose records of a write on the fast path the writer counts, beside the
/// leader's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Witnesses {
    voters: BTreeMap<NodeId, Incarnation>,
    needed: usize,
}

impl Witnesses {
    /// `needed` of `voters`, if there are as many.
    pub(crate) fn of(voters: BTreeMap<NodeId, Incarnation>, needed: usize) -> Option<Self> {
        (voters.len() >= needed).then_some(Self { voters, needed })
    }

    /// The other voters that acknowledged the leader in its term, and in
    /// which incarnation: a record that one holds in another does not count,
    /// as it may be lost already.
    #[must_use]
    pub const fn voters(&self) -> &BTreeMap<NodeId, Incarnation> {
        &self.voters
    }

    /// How many of them must have recorded the write in the leader's term
    /// for it to be done.
    #[must_use]
    pub const fn needed(&self) -> usize {
        self.needed
    }
}

/// The records a replica holds, by write and by key, and since when it
/// held each, or last told the leader of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pool {
    records: BTreeMap<FastId, (Testimony, Time)>,
    keys: BTreeMap<Vec<u8>, FastId>,
}

impl Pool {
    /// Records `fast` in `term` at `now`, unless another write it holds
    /// touches one of its keys: the term of its record, or that write. A
    /// write it holds already keeps its record.
    pub(crate) fn witness(&mut self, fast: Fast, term: Term, now: Time) -> Result<Term, FastId> {
        if let Some((held, _)) = self.records.get(&fast.id()) {
            return Ok(held.term());
        }
        if let Some(other) = fast.keys().iter().find_map(|key| self.keys.get(key)) {
            return Err(*other);
        }
        self.put(fast, term, now);
        Ok(term)
    }

    /// Records `fast` in `term` at `now` whatever else it holds, as the
    /// leader that appended it does: a write it holds already is recorded
    /// anew.
    pub(crate) fn accept(&mut self, fast: Fast, term: Term, now: Time) {
        self.forget(fast.id());
        self.put(fast, term, now);
    }

    fn put(&mut self, fast: Fast, term: Term, now: Time) {
        let id = fast.id();
        for key in fast.keys() {
            let _held = self.keys.insert(key.clone(), id);
        }
        let _held = self.records.insert(id, (Testimony::new(fast, term), now));
    }

    /// The writes it held, or last told of, at `before` or earlier, which
    /// it tells of now: at most [`MOST_UNHEARD`] of them.
    pub(crate) fn unheard(&mut self, before: Time, now: Time) -> Vec<FastId> {
        let mut unheard = Vec::new();
        for (id, (_, since)) in &mut self.records {
            if unheard.len() == MOST_UNHEARD {
                break;
            }
            if *since <= before {
                *since = now;
                unheard.push(*id);
            }
        }
        unheard
    }

    /// Forgets its record of `id`, if it holds one.
    pub(crate) fn forget(&mut self, id: FastId) {
        let Some((record, _)) = self.records.remove(&id) else {
            return;
        };
        for key in record.fast().keys() {
            if self.keys.get(key) == Some(&id) {
                let _gone = self.keys.remove(key);
            }
        }
    }

    /// Forgets the records made in terms before `term`.
    pub(crate) fn forget_before(&mut self, term: Term) {
        let gone: Vec<FastId> = self
            .records
            .iter()
            .filter(|(_, (record, _))| record.term() < term)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.forget(id);
        }
    }

    /// Keeps the records of the writes `keep` names, and forgets the rest.
    pub(crate) fn retain(&mut self, keep: impl Fn(FastId) -> bool) {
        let gone: Vec<FastId> = self
            .records
            .keys()
            .copied()
            .filter(|id| !keep(*id))
            .collect();
        for id in gone {
            self.forget(id);
        }
    }

    /// Its records, for a vote.
    pub(crate) fn testimony(&self) -> Vec<Testimony> {
        self.records
            .values()
            .map(|(record, _)| record.clone())
            .collect()
    }

    /// Whether it holds a record of `id`.
    #[cfg(test)]
    pub(crate) fn holds(&self, id: FastId) -> bool {
        self.records.contains_key(&id)
    }
}

/// The records a candidate gathered from the voters that granted it their
/// vote, itself among them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gathered {
    by: BTreeMap<NodeId, BTreeSet<FastId>>,
    writes: BTreeMap<FastId, Fast>,
}

impl Gathered {
    /// Takes `records` from `voter`. One whose disk lost something may have
    /// lost records with it, and others may lack in its place, so its records
    /// say nothing of whether enough of the voters made them.
    pub(crate) fn take(&mut self, (voter, disk): (NodeId, Disk), records: Vec<Testimony>) {
        if disk == Disk::Lost {
            return;
        }
        let held = self.by.entry(voter).or_default();
        for record in records {
            let (fast, _term) = record.into_parts();
            let _new: bool = held.insert(fast.id());
            let _known = self.writes.entry(fast.id()).or_insert(fast);
        }
    }

    /// The writes to take back, in the order of their ids: each that
    /// enough of the voters of `members` hold.
    pub(crate) fn recovered(self, members: &Members) -> Vec<Fast> {
        let Self { by, writes } = self;
        writes
            .into_values()
            .filter(|fast| {
                let holders: BTreeSet<NodeId> = by
                    .iter()
                    .filter(|(_, held)| held.contains(&fast.id()))
                    .map(|(voter, _)| *voter)
                    .collect();
                members.takes_back(&holders)
            })
            .collect()
    }
}
