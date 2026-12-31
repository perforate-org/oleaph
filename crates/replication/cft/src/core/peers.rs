//! What a leader knows of its followers.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use crate::members::Members;
use crate::message::{Answer, Voice};
use crate::position::{Incarnation, Index, Time};

/// A follower's answer to an append, as a leader reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ack {
    answer: Answer,
    stamp: Option<Time>,
    incarnation: Incarnation,
    voice: Voice,
}

impl Ack {
    /// `answer`, which echoes `stamp`, of a follower in `incarnation` that
    /// speaks with `voice`.
    pub(crate) const fn new(
        answer: Answer,
        stamp: Option<Time>,
        (incarnation, voice): (Incarnation, Voice),
    ) -> Self {
        Self {
            answer,
            stamp,
            incarnation,
            voice,
        }
    }
}

/// What a leader knows of one follower.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Progress {
    /// The index of the next entry to send.
    next: Index,
    /// How much of the leader's log the follower holds, as its latest
    /// incarnation the leader heard from told.
    matched: Index,
    /// The follower's latest incarnation the leader heard from, or the one
    /// it named to the follower as it dismissed it.
    incarnation: Option<Incarnation>,
    /// The entry the leader appended when it first heard of that
    /// incarnation, if the follower was empty then and is not whole yet, as
    /// far as the leader heard.
    since: Option<Index>,
    /// The latest stamp it echoed: since the leader's clock read it, the
    /// follower has waited for the leader and voted for nobody.
    stamp: Option<Time>,
}

/// What a follower's answer asks of the leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Told {
    /// Nothing: it is out of date, or its sender is no member.
    Nothing,
    /// To count what it holds.
    Holds,
    /// To send it what it lacks.
    Lacks,
}

/// Whether a follower's answer is the first of an incarnation that found
/// its disk empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Emptied {
    /// The leader is to append an entry now, for others to hold before it
    /// vouches for the follower: see [`Peers::addressed`].
    Now,
    No,
}

/// What a leader knows of every member but itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Peers {
    known: BTreeMap<NodeId, Progress>,
    /// The latest incarnation it heard from of each that is no member any
    /// more. An answer of an earlier one may still come once it joins again.
    left: BTreeMap<NodeId, Incarnation>,
}

impl Peers {
    /// Keeps track of `members` alone from now on, but not of `me`: one
    /// that joins is sent the log from `next` on, and is in the
    /// incarnation it was dismissed into, if it was, by `dismissed`.
    pub(crate) fn track(
        &mut self,
        me: NodeId,
        members: &Members,
        next: Index,
        dismissed: &mut BTreeMap<NodeId, Incarnation>,
    ) {
        let everyone = members.everyone();
        for (peer, progress) in &self.known {
            if let Some(heard) = progress.incarnation.filter(|_| !everyone.contains(peer)) {
                let last = self.left.entry(*peer).or_default();
                *last = (*last).max(heard);
            }
        }
        self.known.retain(|peer, _| everyone.contains(peer));
        for peer in everyone.into_iter().filter(|peer| *peer != me) {
            let _progress = self.known.entry(peer).or_insert_with(|| Progress {
                next,
                matched: Index::ZERO,
                incarnation: dismissed.remove(&peer),
                since: None,
                stamp: None,
            });
        }
    }

    /// Whom it knows of.
    pub(crate) fn ids(&self) -> Vec<NodeId> {
        self.known.keys().copied().collect()
    }

    /// How much of the log each holds.
    pub(crate) fn held(&self) -> impl Iterator<Item = (NodeId, Index)> {
        self.known
            .iter()
            .map(|(&peer, progress)| (peer, progress.matched))
    }

    /// How much of the log `peer` holds, nothing for one it knows not of.
    pub(crate) fn matched(&self, peer: NodeId) -> Index {
        self.known
            .get(&peer)
            .map_or(Index::ZERO, |progress| progress.matched)
    }

    /// The voters of `members` that acknowledged some of the log, and the
    /// latest incarnation in which each did: none it knows to be over.
    pub(crate) fn holding(&self, members: &Members) -> BTreeMap<NodeId, Incarnation> {
        self.known
            .iter()
            .filter(|(peer, progress)| members.votes(**peer) && progress.matched > Index::ZERO)
            .filter_map(|(peer, progress)| Some((*peer, progress.incarnation?)))
            .filter(|(peer, heard)| self.left.get(peer).is_none_or(|last| last <= heard))
            .collect()
    }

    /// The index of the next entry to send `peer`.
    pub(crate) fn next(&self, peer: NodeId) -> Option<Index> {
        self.known.get(&peer).map(|progress| progress.next)
    }

    /// Notes that it sent `peer` every entry before `next`.
    pub(crate) fn sent(&mut self, peer: NodeId, next: Index) {
        if let Some(progress) = self.known.get_mut(&peer) {
            progress.next = next;
        }
    }

    /// Those that echoed a stamp `fresh` lets pass.
    pub(crate) fn echoed(&self, fresh: impl Fn(Time) -> bool) -> BTreeSet<NodeId> {
        self.known
            .iter()
            .filter(|(_, progress)| progress.stamp.is_some_and(&fresh))
            .map(|(peer, _)| *peer)
            .collect()
    }

    /// Whether others than `peer` vouch for it: some of every quorum of
    /// `members`, but not it, hold the entry at `since`, which the leader
    /// `me` appended itself, and counts itself for its log up to `held`.
    ///
    /// `peer` may have voted for a candidate of a later term before, and lost
    /// that. The candidate's log lacks the entry, so none of those votes for
    /// it from then on, and one that did so before takes no entry of the
    /// leader: with the lost vote or without, no quorum elects it.
    pub(crate) fn vouch(
        &self,
        (me, held): (NodeId, Index),
        members: &Members,
        (peer, since): (NodeId, Index),
    ) -> bool {
        let own = std::iter::once((me, held));
        let holders = self.held().chain(own).filter(|(_, upto)| *upto >= since);
        let others = holders.map(|(node, _)| node).filter(|node| *node != peer);
        let others = others.collect();
        members.blocks(&others)
    }

    /// The incarnation the leader `own` addresses `peer` in: the latest it
    /// heard from. One that was empty it addresses once others vouch for it
    /// ([`Self::vouch`]) since it first heard of that incarnation.
    pub(crate) fn addressed(
        &self,
        own: (NodeId, Index),
        members: &Members,
        peer: NodeId,
    ) -> Option<Incarnation> {
        let progress = self.known.get(&peer)?;
        match progress.since {
            Some(since) if !self.vouch(own, members, (peer, since)) => None,
            _ => progress.incarnation,
        }
    }

    /// Takes the answer `ack` of `from`, of a leader that appends the entry
    /// at `next` next.
    pub(crate) fn hear(&mut self, from: NodeId, ack: &Ack, next: Index) -> (Told, Emptied) {
        let mut emptied = Emptied::No;
        let Some(progress) = self.known.get_mut(&from) else {
            return (Told::Nothing, emptied);
        };
        // One from an empty follower counts for nothing but that it is
        // there, in its incarnation.
        if ack.voice == Voice::Counts {
            progress.stamp = progress.stamp.max(ack.stamp);
        }
        // A later incarnation may have lost what an earlier one told; an
        // earlier one tells nothing.
        let heard = Some(ack.incarnation);
        if heard < progress.incarnation {
            return (Told::Nothing, emptied);
        }
        if heard > progress.incarnation {
            progress.incarnation = heard;
            progress.matched = Index::ZERO;
            progress.since = None;
            if ack.voice == Voice::Idle {
                progress.since = Some(next);
                emptied = Emptied::Now;
                progress.stamp = None;
            }
        }
        if ack.voice == Voice::Counts {
            progress.since = None;
        }
        let told = match ack.answer {
            Answer::Holds(index) => {
                if ack.voice == Voice::Counts {
                    progress.matched = progress.matched.max(index);
                }
                progress.next = progress.next.max(index.next().unwrap_or(index));
                Told::Holds
            }
            Answer::Lacks(end) => {
                progress.next = progress
                    .next
                    .min(end.next().unwrap_or(end))
                    .max(Index::new(1));
                Told::Lacks
            }
        };
        (told, emptied)
    }

    /// The latest incarnation each was heard from, the entry appended then if
    /// it was empty, and the latest stamp it echoed.
    #[cfg(test)]
    pub(crate) fn told(&self, peer: NodeId) -> (Option<Incarnation>, Option<Index>, Option<Time>) {
        self.known
            .get(&peer)
            .map_or((None, None, None), |p| (p.incarnation, p.since, p.stamp))
    }
}
