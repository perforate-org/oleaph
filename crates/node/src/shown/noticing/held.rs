//! A shard that a node holds a replica of, and what is said of how that
//! changes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use oleaph_bft::dag::Standing;
use oleaph_consensus::{Members, NodeId, Replicated as _, Role};
use oleaph_net::{BftReplica, Replica};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::Span;

use super::trouble::Trouble;

/// A shard it holds a replica of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    part: Part,
    members: BTreeMap<NodeId, Seat>,
    keys: Vec<Span>,
}

/// What the node's replica is to its shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// It leads, since the term.
    Leads(u64),
    /// It leads, since the term, and its state is not that of these, while no
    /// majority has the same.
    Divided(u64, BTreeSet<NodeId>),
    /// It goes by a leader: by none, while it knows of none.
    Follows(Option<NodeId>),
    /// It is one of a committee, in which each leads in turn.
    Sits(Pace),
    /// It broke, for what this says.
    Broken(String),
}

impl Part {
    /// That of a replica in `role` in `term`, which knows of this `leader`.
    pub(super) fn played(role: Role, term: u64, leader: Option<NodeId>) -> Self {
        if role == Role::Leader {
            Self::Leads(term)
        } else {
            Self::Follows(leader)
        }
    }

    /// The same, once it is found that its state is not that of `unlike`.
    pub(super) fn apart(self, unlike: BTreeSet<NodeId>) -> Self {
        match self.leads() {
            Some(term) if !unlike.is_empty() => Self::Divided(term, unlike),
            _ => self,
        }
    }

    /// Since which term it leads, if it does.
    const fn leads(&self) -> Option<u64> {
        match self {
            Self::Leads(term) | Self::Divided(term, _) => Some(*term),
            Self::Follows(_) | Self::Sits(_) | Self::Broken(_) => None,
        }
    }
}

/// How the replica of a member of a committee fares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pace {
    Abreast,
    Behind,
    /// The committee signed another state at the height than it has.
    Astray(u64),
}

/// What a member does as the shard decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seat {
    Voter,
    Learner,
}

impl fmt::Display for Seat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Voter => "votes in",
            Self::Learner => "learns from",
        })
    }
}

impl Held {
    /// The shard whose `members` are these and which has these `keys`.
    pub(super) const fn new(part: Part, members: BTreeMap<NodeId, Seat>, keys: Vec<Span>) -> Self {
        Self {
            part,
            members,
            keys,
        }
    }

    /// A shard of which nothing is known but `why` its replica does not run.
    pub(super) const fn down(why: String) -> Self {
        Self::new(Part::Broken(why), BTreeMap::new(), Vec::new())
    }

    /// The same, with the members and the keys that `before` had, unless it
    /// knows its own.
    pub(super) fn after(self, before: &Self) -> Self {
        if self.members.is_empty() {
            Self::new(self.part, before.members.clone(), before.keys.clone())
        } else {
            self
        }
    }

    fn of(part: Part, shard: &Shard, members: &Members) -> Self {
        let seat = |id| {
            if members.votes(id) {
                Seat::Voter
            } else {
                Seat::Learner
            }
        };
        let members = members.peers().map(|(id, _)| (id, seat(id)));
        Self::new(part, members.collect(), shard.keys().iter().collect())
    }

    /// The shard of `replica`.
    pub(super) fn of_cft(replica: &Replica) -> Self {
        let status = replica.status();
        let runs = Part::played(status.role(), status.term(), status.leader());
        let runs = runs.apart(replica.unlike());
        let part = replica.broke().map_or(runs, Part::Broken);
        Self::of(part, &replica.shard(), &replica.members())
    }

    /// The shard of `replica`.
    pub(super) fn of_bft(replica: &BftReplica) -> Self {
        let pace = match (replica.strays(), replica.standing()) {
            (Some(height), _) => Pace::Astray(height.get()),
            (None, Standing::Abreast) => Pace::Abreast,
            (None, _) => Pace::Behind,
        };
        Self::of(Part::Sits(pace), &replica.shard(), &replica.members())
    }

    /// What is wrong with it, the shard with the id `shard`, and what is said of
    /// that.
    pub(super) fn trouble(&self, shard: ShardId) -> Option<(Trouble, String)> {
        match &self.part {
            Part::Follows(None) => Some((
                Trouble::Leaderless(shard),
                format!("{shard} has no leader that this node knows of"),
            )),
            Part::Sits(Pace::Behind) => Some((
                Trouble::Behind(shard),
                format!("the replica of {shard} is behind its committee"),
            )),
            Part::Sits(Pace::Astray(height)) => Some((
                Trouble::Astray(shard),
                format!("{shard} holds another state than its committee signed at height {height}"),
            )),
            Part::Divided(_, unlike) => {
                let unlike: Vec<String> = unlike.iter().map(ToString::to_string).collect();
                let what = format!(
                    "no majority of the replicas of {shard} holds the same state: this node, \
                     which leads it, does not agree with {}",
                    unlike.join(", ")
                );
                Some((Trouble::Divided(shard), what))
            }
            Part::Broken(why) => Some((
                Trouble::Broken(shard),
                format!("the replica of {shard} stopped: {why}"),
            )),
            Part::Leads(_) | Part::Follows(Some(_)) | Part::Sits(Pace::Abreast) => None,
        }
    }
}

/// What is said of the shard `id`, which the node held as `before`, if
/// it did, and holds as `after` now. One whose members it never knew is as if
/// it did not hold it.
pub(super) fn changes(id: ShardId, before: Option<&Held>, after: Option<&Held>) -> Vec<String> {
    let known = |held: &&Held| !held.members.is_empty();
    match (before.filter(known), after.filter(known)) {
        (None, Some(held)) => {
            let members: Vec<String> = held.members.keys().map(ToString::to_string).collect();
            let of = members.join(", ");
            vec![format!("holds a replica of {id} from now on, with {of}")]
        }
        (Some(_), None) => vec![format!("no longer holds a replica of {id}")],
        (Some(before), Some(after)) => {
            let led = lead(id, &before.part, &after.part).into_iter();
            let keys = (before.keys != after.keys)
                .then(|| format!("{id} holds other keys: it was split, or some were moved"));
            let seats = seats(id, before, after);
            led.chain(keys).chain(seats).collect()
        }
        (None, None) => Vec::new(),
    }
}

/// What is said of who leads the shard `id`, when this node took or lost the
/// lead: each change is told by those whom it concerns.
fn lead(id: ShardId, before: &Part, after: &Part) -> Option<String> {
    match (before.leads(), after.leads()) {
        (Some(was), Some(is)) if was == is => None,
        (_, Some(term)) => Some(format!("leads {id} from now on, in term {term}")),
        (Some(_), None) => Some(if let Part::Follows(Some(leader)) = after {
            format!("no longer leads {id}: {leader} does")
        } else {
            format!("no longer leads {id}")
        }),
        (None, None) => None,
    }
}

/// What is said of the members of the shard `id` that came, went, or got
/// another part.
fn seats(id: ShardId, before: &Held, after: &Held) -> Vec<String> {
    let nodes: BTreeSet<NodeId> = before
        .members
        .keys()
        .chain(after.members.keys())
        .copied()
        .collect();
    let changed = nodes.into_iter().filter_map(|node| {
        let (was, is) = (before.members.get(&node), after.members.get(&node));
        (was != is).then(|| {
            let gone = || format!("{node} is no member of {id} any more");
            is.map_or_else(gone, |seat| format!("{node} {seat} {id} from now on"))
        })
    });
    changed.collect()
}
