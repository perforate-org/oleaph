//! What a leader knows of its followers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use oleaph_consensus::NodeId;

use super::config::{AWAY, Flow, PRESENT};
use crate::log::Base;
use crate::members::Members;
use crate::message::{Answer, Voice};
use crate::position::{Incarnation, Index, Position, Time};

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

/// What an append takes besides its entries, about: so that a leader has no
/// more than so many small ones under way either.
const BESIDES: usize = 1024;

/// Whether a follower is known to take what it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pace {
    /// It holds what it was sent since the leader last went back, as far as
    /// it told.
    Streaming,
    /// It lacked what came before what it was sent, or a snapshot, and did
    /// not answer since that it holds anything.
    Probing,
}

/// When the leader went back to what a follower lacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rewound {
    at: Time,
    /// Where the follower's log ended, as it told.
    end: Index,
}

/// The appends under way to a follower.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct UnderWay {
    /// Where each ends, and what it takes.
    appends: VecDeque<(Index, usize)>,
    /// What they take together.
    bytes: usize,
}

impl UnderWay {
    fn sent(&mut self, end: Index, bytes: usize) {
        self.appends.push_back((end, bytes));
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Those that end at `upto` or before have come.
    fn came(&mut self, upto: Index) {
        while let Some((_, bytes)) = self.appends.front().filter(|(end, _)| *end <= upto) {
            self.bytes = self.bytes.saturating_sub(*bytes);
            let _taken = self.appends.pop_front();
        }
    }
}

/// What a leader knows of one follower.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    pace: Pace,
    under_way: UnderWay,
    /// When it last went back, if it did.
    rewound: Option<Rewound>,
    /// When the leader last heard from it, or first knew of it.
    heard: Time,
    /// Where the follower's log ended by its latest answer, none before the
    /// first.
    ends: Option<Index>,
    /// The snapshot whose image it was offered, until it took that.
    taking: Option<Base>,
}

impl Progress {
    /// Its log ends at `at`, as it answered.
    fn ends(&mut self, at: Index) {
        self.ends = Some(at);
        let _taken = self.taking.take_if(|base| base.last().index() <= at);
    }

    /// What of the log it needs next: what follows this index.
    fn needs(&self) -> Option<Index> {
        let taking = self.taking.as_ref().map(|base| base.last().index());
        taking.or(self.ends)
    }

    /// The follower holds the log up to `upto`. If that is more than it held
    /// when the leader went back, it answers what was sent since.
    fn came(&mut self, upto: Index) {
        self.under_way.came(upto);
        if self.rewound.is_none_or(|rewound| upto > rewound.end) {
            self.rewound = None;
            self.pace = Pace::Streaming;
        }
    }

    /// Goes back to send from the entry after `end` on, which a follower
    /// whose log ends there lacks, at `now`: unless the follower answered, in
    /// its answer to an append stamped `stamp`, something sent before the
    /// leader last went back. One lost append makes it answer so for each of
    /// those sent after it.
    fn rewind(&mut self, end: Index, stamp: Option<Time>, now: Time) -> Told {
        let late = |rewound: Rewound| stamp <= Some(rewound.at) && end >= rewound.end;
        if self.rewound.is_some_and(late) {
            return Told::Nothing;
        }
        self.rewound = Some(Rewound { at: now, end });
        self.pace = Pace::Probing;
        self.under_way = UnderWay::default();
        let after = end.next().unwrap_or(end);
        self.next = self.next.min(after).max(Index::new(1));
        Told::Lacks
    }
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
    /// To send it more, though it does not hold what came yet.
    Took,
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
    /// The latest incarnation it had heard from of each member when the
    /// members changed. An answer of an earlier one may still come once one
    /// that left joins again.
    before: BTreeMap<NodeId, Incarnation>,
}

impl Peers {
    /// Keeps track of `members` alone from now on, but not of `me`: one
    /// that joins, `now`, is sent the log from `next` on, and is in the
    /// incarnation it was dismissed into, if it was, by `dismissed`.
    pub(crate) fn track(
        &mut self,
        me: NodeId,
        members: &Members,
        (next, now): (Index, Time),
        dismissed: &mut BTreeMap<NodeId, Incarnation>,
    ) {
        let everyone = members.everyone();
        for (peer, progress) in &self.known {
            if let Some(heard) = progress.incarnation {
                let last = self.before.entry(*peer).or_default();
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
                pace: Pace::Streaming,
                under_way: UnderWay::default(),
                rewound: None,
                heard: now,
                ends: None,
                taking: None,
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

    /// How far some quorum of `members` holds the log, with what `me`, the
    /// leader, `held` of it.
    pub(crate) fn agreed(&self, members: &Members, (me, held): (NodeId, Index)) -> Index {
        members.agreed(|node| if node == me { held } else { self.matched(node) })
    }

    /// The voters of `members` that acknowledged some of the log, and the
    /// latest incarnation in which each did: none it knows to be over.
    pub(crate) fn holding(&self, members: &Members) -> BTreeMap<NodeId, Incarnation> {
        self.known
            .iter()
            .filter(|(peer, progress)| members.votes(**peer) && progress.matched > Index::ZERO)
            .filter_map(|(peer, progress)| Some((*peer, progress.incarnation?)))
            .filter(|(peer, heard)| self.before.get(peer).is_none_or(|last| last <= heard))
            .collect()
    }

    /// The index of the next entry to send `peer`.
    pub(crate) fn next(&self, peer: NodeId) -> Option<Index> {
        self.known.get(&peer).map(|progress| progress.next)
    }

    /// Whether `peer` is to be sent more now, or first to answer what is
    /// under way to it.
    pub(crate) fn has_room(&self, peer: NodeId, flow: Flow) -> bool {
        self.known.get(&peer).is_some_and(|progress| {
            let most = match progress.pace {
                Pace::Streaming => flow.window(),
                Pace::Probing => flow.piece(),
            };
            progress.under_way.bytes < most
        })
    }

    /// Notes that it sent `peer` an append of entries of `bytes` that end
    /// before `next`.
    pub(crate) fn sent(&mut self, peer: NodeId, next: Index, bytes: usize) {
        if let Some(progress) = self.known.get_mut(&peer) {
            progress.next = next;
            let bytes = bytes.saturating_add(BESIDES);
            progress.under_way.sent(next.prev(), bytes);
        }
    }

    /// Notes that it sent `peer` a snapshot. What follows that in the log,
    /// which ends before `next`, the follower asks for once it took the
    /// snapshot, and cannot take before.
    pub(crate) fn sent_snapshot(&mut self, peer: NodeId, next: Index) {
        if let Some(progress) = self.known.get_mut(&peer) {
            progress.next = next;
            progress.pace = Pace::Probing;
        }
    }

    /// Notes that `peer` was offered the image of the snapshot `base`.
    pub(crate) fn offered(&mut self, peer: NodeId, base: Base) {
        if let Some(progress) = self.known.get_mut(&peer) {
            progress.taking = Some(base);
        }
    }

    /// The snapshot whose image `peer` is taking, if it is.
    pub(crate) fn taking(&self, peer: NodeId) -> Option<&Base> {
        self.known.get(&peer)?.taking.as_ref()
    }

    /// Where the snapshots end whose images followers are taking.
    pub(crate) fn awaited(&self) -> impl Iterator<Item = Position> {
        let taking = self
            .known
            .values()
            .filter_map(|progress| progress.taking.as_ref());
        taking.map(Base::last)
    }

    /// Has those not heard from for [`AWAY`] before `now`, and those that take
    /// a snapshot whose end the log no longer `follows`, take the leader's
    /// newest once it hears from them.
    pub(crate) fn give_up(&mut self, now: Time, follows: impl Fn(Index) -> bool) {
        for progress in self.known.values_mut() {
            let away = now.since(progress.heard) >= AWAY;
            let _given_up = progress
                .taking
                .take_if(|base| away || !follows(base.last().index()));
        }
    }

    /// Those heard from within [`AWAY`] before `now`.
    fn here(&self, now: Time) -> impl Iterator<Item = &Progress> {
        let all = self.known.values();
        all.filter(move |progress| now.since(progress.heard) < AWAY)
    }

    /// The index after which some follower heard from within [`AWAY`] before
    /// `now` needs the log yet.
    pub(crate) fn needs(&self, now: Time) -> Option<Index> {
        self.here(now).filter_map(Progress::needs).min()
    }

    /// The indexes after which it sends the log to those heard from within
    /// [`AWAY`] before `now` that take no image first.
    pub(crate) fn reads(&self, now: Time) -> Vec<Index> {
        self.here(now)
            .filter(|progress| progress.taking.is_none())
            .map(|progress| progress.next.prev())
            .collect()
    }

    /// Those heard from within [`PRESENT`] before `now` that hold the log up
    /// to `base`.
    pub(crate) fn abreast(&self, now: Time, base: Index) -> impl Iterator<Item = NodeId> {
        let all = self.known.iter();
        let here = all.filter(move |(_, progress)| {
            now.since(progress.heard) < PRESENT && progress.matched >= base
        });
        here.map(|(peer, _)| *peer)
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
    /// at `next` next, at `now`.
    pub(crate) fn hear(
        &mut self,
        from: NodeId,
        ack: &Ack,
        (next, now): (Index, Time),
    ) -> (Told, Emptied) {
        let mut emptied = Emptied::No;
        let Some(progress) = self.known.get_mut(&from) else {
            return (Told::Nothing, emptied);
        };
        progress.heard = now;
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
            progress.ends = None;
            progress.taking = None;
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
                progress.came(index);
                progress.ends(index);
                Told::Holds
            }
            Answer::Lacks(end) => {
                progress.ends(end);
                progress.rewind(end, ack.stamp, now)
            }
            Answer::Took(index) => {
                progress.came(index);
                Told::Took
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
