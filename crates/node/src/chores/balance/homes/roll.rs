//! Who of the nodes answers, and who is away and why.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::Peer;
use oleaph_meta::{Absence, Announcement, Away};
use oleaph_raft::NodeId;
use oleaph_storage::Deadline;

use super::plan::Presence;

/// The nodes that answered at `now`, and what the registry tells of those
/// that are away.
#[derive(Debug)]
pub(super) struct Roll<'registry> {
    answered: BTreeSet<NodeId>,
    now: Deadline,
    /// Those that did not answer before, each since when.
    silent: BTreeMap<NodeId, (Deadline, &'registry Absence)>,
    draining: BTreeSet<NodeId>,
}

impl<'registry> Roll<'registry> {
    /// The nodes `answered` did at `now`, while those of `away` were away.
    pub(super) fn new(
        away: impl IntoIterator<Item = &'registry Absence>,
        answered: BTreeSet<NodeId>,
        now: Deadline,
    ) -> Self {
        let mut roll = Self {
            answered,
            now,
            silent: BTreeMap::new(),
            draining: BTreeSet::new(),
        };
        for absence in away {
            match absence.away() {
                Away::Silent(since) => {
                    let _one = roll.silent.insert(absence.node(), (since, absence));
                }
                Away::Draining => {
                    let _new: bool = roll.draining.insert(absence.node());
                }
                _ => {}
            }
        }
        roll
    }

    /// What `node` is to the plan, where one silent for `lost_after` is lost.
    pub(super) fn presence(&self, node: NodeId, lost_after: Duration) -> Presence {
        let drained = self.draining.contains(&node);
        if self.answered.contains(&node) {
            return if drained {
                Presence::Draining
            } else {
                Presence::Here
            };
        }
        let silent = self.silent.get(&node);
        let long = silent.is_some_and(|(since, _)| self.now.since(*since) >= lost_after);
        // Its operator waits no longer for one that is drained.
        if drained || long {
            Presence::Lost
        } else {
            Presence::Quiet
        }
    }

    /// What the registry does not tell yet: who of `peers` fell silent, and
    /// who answers again.
    pub(super) fn news(&self, peers: &BTreeMap<NodeId, Peer>) -> Vec<Announcement> {
        let known = |node| self.answered.contains(node) || self.silent.contains_key(node);
        let fell = peers.iter().filter(|(node, _)| !known(node));
        let fell = fell.map(|(node, peer)| {
            let since = Away::Silent(self.now);
            Announcement::Away(Absence::new(*node, peer.clone(), since))
        });
        let back = self.answered.iter().filter_map(|node| {
            let (_, absence) = self.silent.get(node)?;
            Some(Announcement::Back((*absence).clone()))
        });
        fell.chain(back).collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::{Algorithm, SigningKey};

    use super::*;

    const AN_HOUR: Duration = Duration::from_hours(1);

    fn node(id: u64) -> NodeId {
        NodeId::new(id)
    }

    fn peer() -> Peer {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [4; 32]).verifying_key();
        Peer::new(([10, 0, 0, 4], 7000).into(), key)
    }

    fn away(id: u64, away: Away) -> Absence {
        Absence::new(node(id), peer(), away)
    }

    /// Nodes 1 to 4 are recorded to be silent, 3 to 6 to be drained; the
    /// odd ones up to 7 answer.
    fn recorded() -> Vec<Absence> {
        let silent = (1..=4).map(|id| away(id, Away::Silent(Deadline::from_millis(1_000))));
        let draining = (3..=6).map(|id| away(id, Away::Draining));
        silent.chain(draining).collect()
    }

    fn roll(recorded: &[Absence], now: Deadline) -> Roll<'_> {
        Roll::new(recorded, [1, 3, 5, 7].map(node).into(), now)
    }

    //= docs/cluster.md#where-replicas-are
    //# Once it has not answered for 30 minutes, the other nodes copy its
    //# shards from the replicas that are left.
    #[test]
    fn a_node_is_lost_once_it_is_silent_for_long_or_drained() {
        let recorded = recorded();
        let since = Deadline::from_millis(1_000);
        let at = |now| {
            let roll = roll(&recorded, now);
            (1..=8)
                .map(|id| roll.presence(node(id), AN_HOUR))
                .collect::<Vec<_>>()
        };
        let long = at(since.after(AN_HOUR));
        assert_eq!(
            long,
            [
                Presence::Here,
                Presence::Lost,
                Presence::Draining,
                Presence::Lost,
                Presence::Draining,
                Presence::Lost,
                Presence::Here,
                Presence::Quiet,
            ]
        );
        assert_eq!(at(since)[1], Presence::Quiet, "it may come back");
    }

    #[test]
    fn it_tells_who_fell_silent_and_who_is_back() {
        let recorded = recorded();
        let now = Deadline::from_millis(2_000);
        let peers = (1..=8).map(|id| (node(id), peer())).collect();
        let since = Away::Silent(Deadline::from_millis(1_000));
        assert_eq!(
            roll(&recorded, now).news(&peers),
            [
                Announcement::Away(away(6, Away::Silent(now))),
                Announcement::Away(away(8, Away::Silent(now))),
                Announcement::Back(away(1, since)),
                Announcement::Back(away(3, since)),
            ]
        );
    }
}
