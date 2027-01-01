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

/// What all the commands a machine applied did to its state, in short.
///
/// Two machines that applied the same log have the same one if each command did
/// the same to both, and do not have the same again once one did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Footprint(u128);

impl Footprint {
    /// That of a machine that applied nothing.
    pub const NONE: Self = Self(0);

    /// The one of this number.
    #[must_use]
    pub const fn new(footprint: u128) -> Self {
        Self(footprint)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }
}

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
            TELLS => Self::Tells(at, Footprint(reader.read()?)),
            ASTRAY => Self::Astray(at, Footprint(reader.read()?)),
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
mod tests;
