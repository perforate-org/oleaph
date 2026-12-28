//! The nodes that hold no replicas for long: one that fell silent, and one
//! that its operator drains.
//!
//! The meta shard records each under `away/<node u64 BE><why u8>`, with
//! where the node is reached and, of a silent one, since when it is silent.
//! The meta shard's leader records a silence once, as it begins, so that the
//! next leader counts on from there, and removes it once the node answers.
//! A node may be silent and drained at once.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};
use oleaph_storage::{Deadline, KvStateOn, Medium};

use crate::Unread;

/// The prefix of every absence's key.
const AWAY: &[u8] = b"away/";
/// The first key after every absence's.
const AWAY_END: &[u8] = b"away0";

const SILENT: u8 = 0;
const DRAINING: u8 = 1;

/// Why a node is to hold no replicas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Away {
    /// It has not answered since then.
    Silent(Deadline),
    /// Its operator takes it out of use.
    Draining,
}

impl Away {
    /// What the record's key names it by.
    const fn tag(self) -> u8 {
        match self {
            Self::Silent(_) => SILENT,
            Self::Draining => DRAINING,
        }
    }
}

/// A node that is to hold no replicas, why, and where it is reached: it is
/// kept a member of the meta shard by that, also after another votes there
/// in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absence {
    node: NodeId,
    peer: Peer,
    away: Away,
}

impl Absence {
    /// `node`, reached as `peer`, is `away`.
    #[must_use]
    pub const fn new(node: NodeId, peer: Peer, away: Away) -> Self {
        Self { node, peer, away }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Where it is reached.
    #[must_use]
    pub const fn peer(&self) -> &Peer {
        &self.peer
    }

    /// Why it is away.
    #[must_use]
    pub const fn away(&self) -> Away {
        self.away
    }

    /// What tells its record from the others.
    const fn id(&self) -> (NodeId, u8) {
        (self.node, self.away.tag())
    }

    /// The key of its record.
    pub(crate) fn key(&self) -> Vec<u8> {
        [AWAY, &self.node.get().to_be_bytes(), &[self.away.tag()]].concat()
    }

    /// The value of its record: the peer, and of a silence its beginning,
    /// `u64` milliseconds.
    pub(crate) fn value(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.peer.encode(&mut out);
        if let Away::Silent(since) = self.away {
            out.extend_from_slice(&since.millis().to_le_bytes());
        }
        out
    }

    /// Reads the value of the record that `node` and `tag` tell off the
    /// front of `reader`.
    fn read(node: NodeId, tag: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let peer = Peer::decode(reader)?;
        let away = match tag {
            SILENT => Away::Silent(Deadline::from_millis(reader.read()?)),
            DRAINING => Away::Draining,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(node, peer, away))
    }

    /// The absence the record `key`, `value` holds.
    fn from_record(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let id = key.strip_prefix(AWAY).ok_or(DecodeError::Invalid)?;
        let (node, tag) = id.split_first_chunk().ok_or(DecodeError::Invalid)?;
        let &[tag] = tag else {
            return Err(DecodeError::Invalid);
        };
        let mut reader = Reader::new(value);
        let absence = Self::read(NodeId::new(u64::from_be_bytes(*node)), tag, &mut reader)?;
        reader.finish()?;
        Ok(absence)
    }

    /// Writes it as `node u64 | why u8 | value`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        out.push(self.away.tag());
        out.append(&mut self.value());
    }

    /// Reads what [`Absence::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        let tag = reader.read()?;
        Self::read(node, tag, reader)
    }
}

/// The nodes that are to hold no replicas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Absences(BTreeMap<(NodeId, u8), Absence>);

impl Absences {
    /// Each, by its node.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Absence> {
        self.0.values()
    }

    /// The nodes their operator drains.
    pub(crate) fn draining(&self) -> BTreeSet<NodeId> {
        let drained = self.iter().filter(|absence| absence.away == Away::Draining);
        drained.map(Absence::node).collect()
    }

    /// Every one the meta shard's state `kv` holds.
    pub(crate) fn from_kv<M: Medium>(kv: &KvStateOn<M>) -> Result<Self, Unread<M::Error>> {
        let mut absences = BTreeMap::new();
        for entry in kv.range(Bound::Included(AWAY), Bound::Excluded(AWAY_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let absence = Absence::from_record(&key, &value)?;
            drop(absences.insert(absence.id(), absence));
        }
        Ok(Self(absences))
    }

    /// Writes them as `count u32 | absence*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for absence in self.iter() {
            absence.encode(out);
        }
        Ok(())
    }

    /// Reads what [`Absences::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut absences = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let absence = Absence::decode(reader)?;
            // Above the last, so in order and once.
            if absences
                .last_key_value()
                .is_some_and(|(last, _)| *last >= absence.id())
            {
                return Err(DecodeError::Invalid);
            }
            drop(absences.insert(absence.id(), absence));
        }
        Ok(Self(absences))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_storage::Deadline;
    use proptest::prelude::*;

    use super::{Absence, Absences, Away};

    pub(crate) fn absences() -> impl Strategy<Value = Absence> {
        (
            any::<u64>(),
            any::<u8>(),
            proptest::option::of(any::<u32>()),
        )
            .prop_map(|(node, seed, since)| {
                let away = since.map_or(Away::Draining, |since| {
                    Away::Silent(Deadline::from_millis(since.into()))
                });
                Absence::new(NodeId::new(node), peer(seed), away)
            })
    }

    fn peer(seed: u8) -> Peer {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [seed; 32]).verifying_key();
        Peer::new(([10, 0, 0, seed], 7000).into(), key)
    }

    fn listed(absences: &[Absence]) -> Absences {
        Absences(
            absences
                .iter()
                .map(|absence| (absence.id(), absence.clone()))
                .collect(),
        )
    }

    #[test]
    fn a_node_may_be_silent_and_drained_at_once() {
        let since = Deadline::from_millis(5);
        let (one, two) = (NodeId::new(1), NodeId::new(2));
        let absences = listed(&[
            Absence::new(one, peer(1), Away::Draining),
            Absence::new(one, peer(1), Away::Silent(since)),
            Absence::new(two, peer(2), Away::Silent(since)),
        ]);
        assert_eq!(absences.iter().count(), 3);
        assert_eq!(absences.draining(), BTreeSet::from([one]));
    }

    #[test]
    fn records_that_are_none_are_refused() {
        let absence = Absence::new(NodeId::new(3), peer(1), Away::Draining);
        let (key, value) = (absence.key(), absence.value());
        assert_eq!(Absence::from_record(&key, &value), Ok(absence.clone()));
        assert_eq!(
            Absence::from_record(b"node/12345678", &value),
            Err(DecodeError::Invalid),
            "another prefix"
        );
        let mut long = key.clone();
        long.push(0);
        assert_eq!(
            Absence::from_record(&long, &value),
            Err(DecodeError::Invalid),
            "a longer key"
        );
        let mut other = key.clone();
        *other.last_mut().unwrap() = 2;
        assert_eq!(
            Absence::from_record(&other, &value),
            Err(DecodeError::Tag(2)),
            "another reason"
        );
        let mut trailing = value;
        trailing.push(0);
        assert!(Absence::from_record(&key, &trailing).is_err());
        let mut twice = 2_u32.to_le_bytes().to_vec();
        absence.encode(&mut twice);
        absence.encode(&mut twice);
        assert_eq!(
            Absences::decode(&mut Reader::new(&twice)),
            Err(DecodeError::Invalid),
            "a node twice"
        );
    }

    proptest! {
        #[test]
        fn absences_roundtrip(absences in proptest::collection::vec(absences(), 0..5)) {
            for absence in &absences {
                let read = Absence::from_record(&absence.key(), &absence.value());
                prop_assert_eq!(read, Ok(absence.clone()));
            }
            let absences = listed(&absences);
            let mut out = Vec::new();
            absences.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Absences::decode(&mut reader), Ok(absences));
            prop_assert_eq!(reader.finish(), Ok(()));
        }
    }
}
