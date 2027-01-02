//! How the replicas find one whose state is no longer that of the others,
//! though all applied the same log: another release that does a command
//! otherwise, a processor that computes wrong, memory or a disk that lost a
//! bit.
//!
//! Each machine keeps a [`Footprint`] of all that its commands did. The leader
//! asks the others now and then what theirs was at an index, and counts. Where
//! a majority of the voters had the same, whoever had another stops, the leader
//! too. Where none is a majority, nobody can tell which state is right, so
//! nobody stops, and the leader says who differs ([`Status::unlike`]).
//!
//! `specs/alike` models it.
//!
//! [`Status::unlike`]: super::Status::unlike

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use super::Stopped;
use crate::core::Time;
use crate::image::Footprint;
use crate::members::Members;
use crate::position::Index;

/// How often a leader asks, in milliseconds, while there is more to compare.
const INTERVAL: u64 = 500;

/// How long it waits for those who do not answer before it asks again, in
/// milliseconds.
const PATIENCE: u64 = 10_000;

/// Of how many of the entries it applied last a replica knows its footprint.
/// A question tends to come before the entry it is of is applied, as a
/// follower hears later than its leader what committed.
const KNOWN: usize = 64;

const ASKS: u8 = 32;
const TELLS: u8 = 33;
const ASTRAY: u8 = 34;

/// What replicas tell each other of their footprints.
///
/// ```text
/// likeness = 32 index u64 | 33 index u64 footprint u128 | 34 index u64 footprint u128
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Likeness {
    /// A leader asks for the footprint once the log up to this index was
    /// applied.
    Asks(Index),
    /// It was this.
    Tells(Index, Footprint),
    /// A majority of the voters had this one there, and whom it is sent to
    /// told of another.
    Astray(Index, Footprint),
}

impl Likeness {
    /// Whether `tag` starts one.
    pub(super) const fn tags(tag: u8) -> bool {
        matches!(tag, ASKS | TELLS | ASTRAY)
    }

    /// Appends its binary form to `out`.
    pub fn encode(self, out: &mut Vec<u8>) {
        let (tag, at, footprint) = match self {
            Self::Asks(at) => (ASKS, at, None),
            Self::Tells(at, footprint) => (TELLS, at, Some(footprint)),
            Self::Astray(at, footprint) => (ASTRAY, at, Some(footprint)),
        };
        out.push(tag);
        out.extend_from_slice(&at.get().to_le_bytes());
        if let Some(footprint) = footprint {
            out.extend_from_slice(&footprint.get().to_le_bytes());
        }
    }

    /// Reads one that takes up all of `bytes`.
    ///
    /// # Errors
    ///
    /// When they are not one.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let tag = reader.read::<u8>()?;
        let at = Index::new(reader.read()?);
        let likeness = match tag {
            ASKS => Self::Asks(at),
            TELLS => Self::Tells(at, Footprint::new(reader.read()?)),
            ASTRAY => Self::Astray(at, Footprint::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(likeness)
    }
}

/// What a leader asked last, and heard.
#[derive(Debug)]
struct Round {
    at: Index,
    since: Time,
    /// Whom it asked, and itself.
    members: Members,
    /// The footprint of each who answered, and its own.
    heard: BTreeMap<NodeId, Footprint>,
}

impl Round {
    /// Whether each of the members answered.
    fn is_whole(&self) -> bool {
        let everyone = self.members.everyone();
        everyone.iter().all(|node| self.heard.contains_key(node))
    }

    /// The footprint that a majority of the voters had, if one did.
    fn agreed(&self) -> Option<Footprint> {
        self.heard.values().copied().find(|footprint| {
            let alike = self.heard.iter().filter(|(_, other)| *other == footprint);
            self.members.quorum(&alike.map(|(node, _)| *node).collect())
        })
    }

    /// Who had another footprint than `footprint`.
    fn unlike(&self, footprint: Footprint) -> impl Iterator<Item = NodeId> {
        let others = self.heard.iter();
        others
            .filter(move |(_, other)| **other != footprint)
            .map(|(node, _)| *node)
    }
}

/// A replica's part in the comparison.
#[derive(Debug, Default)]
pub(super) struct Comparing {
    /// Its footprint at each of the last indices, the newest last.
    marks: VecDeque<(Index, Footprint)>,
    /// The last question that it did not apply enough of the log to answer.
    asked: Option<(NodeId, Index)>,
    /// As the leader, what it asked last.
    round: Option<Round>,
    /// As the leader, who had another footprint than it where none was that of
    /// a majority.
    unlike: BTreeSet<NodeId>,
}

impl Comparing {
    /// That of a replica whose state holds the log up to `at`, where its
    /// footprint is `footprint`: of what came before, it knows none.
    pub(super) fn from(at: Index, footprint: Footprint) -> Self {
        Self {
            marks: VecDeque::from([(at, footprint)]),
            ..Self::default()
        }
    }

    /// Notes that its footprint is `footprint` now that it applied the log up
    /// to `at`. If it was asked for that one, what to answer whom.
    pub(super) fn applied(
        &mut self,
        at: Index,
        footprint: Footprint,
    ) -> Option<(NodeId, Likeness)> {
        if self.marks.len() >= KNOWN {
            let _oldest = self.marks.pop_front();
        }
        self.marks.push_back((at, footprint));
        let (from, _) = self.asked.take_if(|(_, asked)| *asked == at)?;
        Some((from, Likeness::Tells(at, footprint)))
    }

    /// Its footprint at `at`, if it knows.
    fn mark(&self, at: Index) -> Option<Footprint> {
        let mut marks = self.marks.iter().rev();
        marks.find(|(index, _)| *index == at).map(|(_, mark)| *mark)
    }

    /// Learns that it does not lead.
    pub(super) fn follows(&mut self) {
        self.round = None;
        self.unlike.clear();
    }

    /// Whether it is time `now` for a leader to ask, and there is more to
    /// compare than it has.
    pub(super) fn is_due(&self, now: Time) -> bool {
        self.round.as_ref().is_none_or(|round| {
            if round.is_whole() {
                let newest = self.marks.back().map(|(at, _)| *at);
                newest > Some(round.at) && now.since(round.since) >= INTERVAL
            } else {
                now.since(round.since) >= PATIENCE
            }
        })
    }

    /// What the leader `me` of `members` asks `now`, and whom.
    pub(super) fn asks(
        &mut self,
        me: NodeId,
        members: Members,
        now: Time,
    ) -> Vec<(NodeId, Likeness)> {
        let Some(&(at, mark)) = self.marks.back() else {
            return Vec::new();
        };
        self.close(me);
        let others = members.everyone().into_iter();
        let others = others.filter(|other| *other != me);
        self.round = Some(Round {
            at,
            since: now,
            members,
            heard: BTreeMap::from([(me, mark)]),
        });
        others.map(|other| (other, Likeness::Asks(at))).collect()
    }

    /// Takes what `from` says to `me`: what it says back, and to whom.
    ///
    /// # Errors
    ///
    /// When a majority of the voters had another footprint than it: its state
    /// is not theirs.
    pub(super) fn hears(
        &mut self,
        (from, likeness): (NodeId, Likeness),
        me: NodeId,
    ) -> Result<Vec<(NodeId, Likeness)>, Stopped> {
        match likeness {
            Likeness::Asks(at) => {
                if self.marks.back().is_none_or(|(newest, _)| *newest < at) {
                    self.asked = Some((from, at));
                }
                let mark = self.mark(at).into_iter();
                Ok(mark.map(|mark| (from, Likeness::Tells(at, mark))).collect())
            }
            Likeness::Tells(at, footprint) => self.counts((from, at, footprint), me),
            // It may have taken another's state since.
            Likeness::Astray(at, footprint) => match self.mark(at) {
                Some(own) if own != footprint => Err(Stopped::Astray(at)),
                _ => Ok(Vec::new()),
            },
        }
    }

    /// Counts that `from` had `footprint` at `at`: whom to tell that they had
    /// another than a majority.
    fn counts(
        &mut self,
        (from, at, footprint): (NodeId, Index, Footprint),
        me: NodeId,
    ) -> Result<Vec<(NodeId, Likeness)>, Stopped> {
        let Some(round) = self.round.as_mut().filter(|round| round.at == at) else {
            return Ok(Vec::new());
        };
        let _again = round.heard.insert(from, footprint);
        let (agreed, is_whole) = (round.agreed(), round.is_whole());
        let astray: Vec<_> = agreed.map_or_else(Vec::new, |agreed| {
            let unlike = round.unlike(agreed);
            unlike
                .map(|node| (node, Likeness::Astray(at, agreed)))
                .collect()
        });
        if astray.iter().any(|(node, _)| *node == me) {
            return Err(Stopped::Astray(at));
        }
        if is_whole {
            self.close(me);
        }
        Ok(astray)
    }

    /// Notes what came of the round, as `me` heard it.
    fn close(&mut self, me: NodeId) {
        let Some(round) = &self.round else {
            return;
        };
        let own = round.heard.get(&me).copied();
        self.unlike = match own {
            Some(own) if round.agreed().is_none() => round.unlike(own).collect(),
            _ => BTreeSet::new(),
        };
    }

    /// As the leader, who had another footprint than it when it last asked,
    /// where none was that of a majority of the voters.
    pub(super) const fn unlike(&self) -> &BTreeSet<NodeId> {
        &self.unlike
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u64) -> NodeId {
        NodeId::new(id)
    }

    fn members(voters: &[u64], learners: &[u64]) -> Members {
        let of = |ids: &[u64]| ids.iter().copied().map(node).collect();
        Members::new(of(voters), of(learners))
    }

    const fn at(index: u64) -> Index {
        Index::new(index)
    }

    const RIGHT: Footprint = Footprint::new(7);
    const WRONG: Footprint = Footprint::new(8);

    /// When the leader of [`asking`] asked.
    const ASKED: Time = Time::from_millis(1_000);

    /// What `leader`, the node 1 of `members`, asks at `now`, if it is time to.
    fn asks(leader: &mut Comparing, members: &Members, now: Time) -> Vec<(NodeId, Likeness)> {
        if leader.is_due(now) {
            leader.asks(node(1), members.clone(), now)
        } else {
            Vec::new()
        }
    }

    /// The leader 1 of `members`, which asked them all of the index 5, where it
    /// had `own`.
    fn asking(members: &Members, own: Footprint) -> Comparing {
        let mut leader = Comparing::from(at(5), own);
        let asked = asks(&mut leader, members, ASKED);
        let others = members.everyone().into_iter().skip(1);
        let all: Vec<_> = others.map(|to| (to, Likeness::Asks(at(5)))).collect();
        assert_eq!(asked, all, "every other member");
        leader
    }

    /// What `leader` says once `from` told it of `footprint` at 5.
    fn told(
        leader: &mut Comparing,
        (from, footprint): (u64, Footprint),
    ) -> Result<Vec<(NodeId, Likeness)>, Stopped> {
        let tells = Likeness::Tells(at(5), footprint);
        leader.hears((node(from), tells), node(1))
    }

    #[test]
    fn whoever_is_unlike_a_majority_is_told() {
        let members = members(&[1, 2, 3], &[4]);
        let mut leader = asking(&members, RIGHT);
        assert!(told(&mut leader, (3, WRONG)).unwrap().is_empty());
        assert!(
            told(&mut leader, (4, WRONG)).unwrap().is_empty(),
            "a learner has no say"
        );
        assert!(leader.unlike().is_empty(), "not all have answered");
        let astray = Likeness::Astray(at(5), RIGHT);
        assert_eq!(
            told(&mut leader, (2, RIGHT)).unwrap(),
            vec![(node(3), astray), (node(4), astray)]
        );
        assert!(leader.unlike().is_empty(), "a majority is known");
    }

    #[test]
    fn a_leader_unlike_a_majority_stops() {
        let members = members(&[1, 2, 3], &[]);
        let mut leader = asking(&members, WRONG);
        assert!(told(&mut leader, (2, RIGHT)).unwrap().is_empty());
        let stopped = told(&mut leader, (3, RIGHT));
        assert!(matches!(stopped, Err(Stopped::Astray(index)) if index == at(5)));
    }

    #[test]
    fn where_none_is_a_majority_the_leader_says_who_differs() {
        let two = members(&[1, 2], &[]);
        let mut leader = asking(&two, RIGHT);
        assert!(told(&mut leader, (2, WRONG)).unwrap().is_empty());
        assert_eq!(*leader.unlike(), BTreeSet::from([node(2)]));
        leader.follows();
        assert!(leader.unlike().is_empty(), "only a leader knows");
    }

    #[test]
    fn the_leader_no_longer_says_who_differed_once_they_are_alike() {
        let two = members(&[1, 2], &[]);
        let mut leader = asking(&two, RIGHT);
        assert!(told(&mut leader, (2, WRONG)).unwrap().is_empty());
        let _none = leader.applied(at(6), RIGHT);
        let later = ASKED.after(INTERVAL);
        assert_eq!(asks(&mut leader, &two, later).len(), 1, "asks again");
        assert_eq!(leader.unlike().len(), 1, "which is no answer yet");
        let tells = Likeness::Tells(at(6), RIGHT);
        let said = leader.hears((node(2), tells), node(1));
        assert!(said.unwrap().is_empty());
        assert!(leader.unlike().is_empty(), "they are alike now");
    }

    #[test]
    fn a_leader_tells_who_differs_though_one_does_not_answer() {
        let members = members(&[1, 2, 3], &[]);
        let mut leader = asking(&members, RIGHT);
        assert!(told(&mut leader, (2, WRONG)).unwrap().is_empty());
        assert!(leader.unlike().is_empty());
        let _asked = asks(&mut leader, &members, ASKED.after(PATIENCE));
        assert_eq!(*leader.unlike(), BTreeSet::from([node(2)]));
    }

    #[test]
    fn a_leader_asks_again_once_there_is_more_or_someone_did_not_answer() {
        let members = members(&[1, 2], &[]);
        let mut leader = asking(&members, RIGHT);
        let again = |by: &mut Comparing, after| {
            let asked = asks(by, &members, ASKED.after(after));
            !asked.is_empty()
        };
        assert!(!again(&mut leader, PATIENCE - 1), "it waits for the answer");
        assert!(again(&mut leader, PATIENCE), "which may be lost");

        leader = asking(&members, RIGHT);
        assert!(told(&mut leader, (2, RIGHT)).unwrap().is_empty());
        assert!(!again(&mut leader, PATIENCE), "nothing was applied since");
        let _none = leader.applied(at(6), RIGHT);
        assert!(!again(&mut leader, INTERVAL - 1), "not so soon");
        assert!(again(&mut leader, INTERVAL));
    }

    #[test]
    fn an_answer_to_an_earlier_question_does_not_count() {
        let members = members(&[1, 2, 3], &[]);
        let mut leader = asking(&members, RIGHT);
        for index in [4, 6] {
            let tells = Likeness::Tells(at(index), WRONG);
            for from in [2, 3] {
                let said = leader.hears((node(from), tells), node(1));
                assert!(said.unwrap().is_empty());
            }
        }
        leader.follows();
        for from in [2, 3] {
            let said = told(&mut leader, (from, WRONG));
            assert!(said.unwrap().is_empty(), "it leads no more");
        }
    }

    #[test]
    fn a_replica_answers_for_the_index_it_is_asked_of() {
        let mut replica = Comparing::from(at(4), WRONG);
        let asked = |of: &mut Comparing, index| {
            let asks = (node(1), Likeness::Asks(at(index)));
            of.hears(asks, node(2)).unwrap()
        };
        assert!(asked(&mut replica, 6).is_empty(), "it is not there yet");
        assert_eq!(asked(&mut replica, 4).len(), 1, "it is here, and owes that");
        assert_eq!(replica.applied(at(5), WRONG), None, "nor now");
        let tells = (node(1), Likeness::Tells(at(6), RIGHT));
        assert_eq!(replica.applied(at(6), RIGHT), Some(tells));
        assert_eq!(replica.applied(at(7), WRONG), None, "it answers once");
        assert_eq!(asked(&mut replica, 6), vec![tells], "it still knows");
        assert!(asked(&mut replica, 3).is_empty(), "it does not know");

        for index in 8..=70 {
            assert_eq!(replica.applied(at(index), RIGHT), None);
        }
        assert_eq!(asked(&mut replica, 7).len(), 1, "the 64th last");
        assert!(asked(&mut replica, 6).is_empty(), "it forgot");
    }

    #[test]
    fn a_replica_told_that_it_is_astray_stops_if_it_finds_so_itself() {
        let mut replica = Comparing::from(at(5), WRONG);
        let mut hears = |index, footprint| {
            let astray = (node(1), Likeness::Astray(at(index), footprint));
            replica.hears(astray, node(3))
        };
        assert!(hears(5, WRONG).unwrap().is_empty(), "it had the same");
        assert!(
            hears(4, RIGHT).unwrap().is_empty(),
            "it took another's since"
        );
        let stopped = hears(5, RIGHT);
        assert!(matches!(stopped, Err(Stopped::Astray(index)) if index == at(5)));
    }

    #[test]
    fn a_tag_of_something_else_is_none() {
        assert_eq!(Likeness::decode(&[35; 9]), Err(DecodeError::Tag(35)));
        let mut out = Vec::new();
        Likeness::Asks(at(1)).encode(&mut out);
        out.push(0);
        assert!(Likeness::decode(&out).is_err(), "more than one");
    }
}
