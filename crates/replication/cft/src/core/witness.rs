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
//! never done. `specs/curp/curp.qnt` models it.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use crate::log::{Fast, FastId, Testimony};
use crate::members::Members;
use crate::position::Term;

#[cfg(test)]
mod tests;

/// What a replica made of a write it was asked to witness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Witnessed {
    /// It holds a record of the write, made in this term.
    Recorded(Term),
    /// It holds another write that touches one of its keys.
    Clashes(FastId),
    /// It leads: the write goes to it as the leader, which appends it.
    Leads,
    /// It votes in no group, so its record would count for nothing.
    Outside,
}

/// The records a replica holds, by write and by key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pool {
    records: BTreeMap<FastId, Testimony>,
    keys: BTreeMap<Vec<u8>, FastId>,
}

impl Pool {
    /// Records `fast` in `term`, unless another write it holds touches
    /// one of its keys. A write it holds already keeps its record.
    pub(crate) fn witness(&mut self, fast: Fast, term: Term) -> Witnessed {
        if let Some(held) = self.records.get(&fast.id()) {
            return Witnessed::Recorded(held.term());
        }
        if let Some(other) = fast.keys().iter().find_map(|key| self.keys.get(key)) {
            return Witnessed::Clashes(*other);
        }
        self.put(fast, term);
        Witnessed::Recorded(term)
    }

    /// Records `fast` in `term` whatever else it holds, as the leader that
    /// appended it does: a write it holds already is recorded anew.
    pub(crate) fn accept(&mut self, fast: Fast, term: Term) {
        self.forget(fast.id());
        self.put(fast, term);
    }

    fn put(&mut self, fast: Fast, term: Term) {
        let id = fast.id();
        for key in fast.keys() {
            let _held = self.keys.insert(key.clone(), id);
        }
        let _held = self.records.insert(id, Testimony::new(fast, term));
    }

    /// Forgets its record of `id`, if it holds one.
    pub(crate) fn forget(&mut self, id: FastId) {
        let Some(record) = self.records.remove(&id) else {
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
            .filter(|(_, record)| record.term() < term)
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
        self.records.values().cloned().collect()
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
    /// Takes `records` from `voter`.
    pub(crate) fn take(&mut self, voter: NodeId, records: Vec<Testimony>) {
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
