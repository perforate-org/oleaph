//! What the decided blocks of an epoch record beyond the shard's state:
//! whose turns to lead they show kept and missed ([`Schedule`]), and the
//! members' endorsements of a committee change they hold.
//!
//! A member endorses a change through the blocks themselves, with an
//! [`Order::Endorse`], so that no one has to carry the signatures from
//! member to member: the core keeps each member's latest endorsement, and
//! once a quorum endorse one change, offers the change with their
//! signatures as an [`Order::Change`], which ends the epoch as any other
//! does. Every replica that decided the same blocks, or took the same
//! checkpoint, gathered the same endorsements, so each offers the same
//! bytes.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use super::schedule::{Schedule, Track};
use crate::block::{Block, Order};
use crate::committee::{Change, ChangeCertificate, Committee, Domain, Endorsement};
use crate::view::{Epoch, View};
use crate::wire::{put_count, read_count};

/// What the decided blocks of an epoch record: the turns on record, and
/// each member's latest endorsement of a change to the committee.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Annals {
    schedule: Schedule,
    /// Each member's latest endorsement, of the change it endorses.
    endorsed: BTreeMap<NodeId, (Change, Endorsement)>,
}

impl Annals {
    /// The leader of `view` in `committee`, as [`Schedule::leader`] draws
    /// it.
    #[must_use]
    pub fn leader(&self, committee: &Committee, view: View) -> Option<NodeId> {
        self.schedule.leader(committee, view)
    }

    /// Each member's own last turns on record, by member.
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<NodeId, Track> {
        self.schedule.tracks()
    }

    /// Records `block`, the next decided block of the epoch `epoch`, whose
    /// `committee` decides in `domain`: the turns it shows, and the
    /// endorsements it holds of a change that starts the epoch after, each
    /// by a member, in place of the member's last. It takes no other: one
    /// that does not verify, a faulty leader proposed.
    pub fn record(&mut self, committee: &Committee, domain: Domain, epoch: Epoch, block: &Block) {
        self.schedule.record(committee, block);
        for command in block.commands() {
            let Ok(Order::Endorse(change, endorsement)) = Order::decode(command) else {
                continue;
            };
            if epoch.next() == Some(change.epoch())
                && endorsement.verify(committee, domain, &change).is_ok()
            {
                let _last = self
                    .endorsed
                    .insert(endorsement.signer(), (change, endorsement));
            }
        }
    }

    /// The change a quorum of `committee` endorses, with their
    /// signatures, if one does: of the changes endorsed, the one whose
    /// first endorser has the least id.
    #[must_use]
    pub fn endorsed(&self, committee: &Committee) -> Option<ChangeCertificate> {
        self.endorsed.values().find_map(|(change, _)| {
            let endorsements: Vec<Endorsement> = self
                .endorsed
                .values()
                .filter(|(other, _)| other == change)
                .map(|(_, endorsement)| endorsement.clone())
                .collect();
            (endorsements.len() >= committee.quorum())
                .then(|| ChangeCertificate::new(change.clone(), endorsements))
        })
    }

    /// Whether `member`'s latest endorsement on record is of `change`.
    #[must_use]
    pub fn endorses(&self, member: NodeId, change: &Change) -> bool {
        self.endorsed
            .get(&member)
            .is_some_and(|(endorsed, _)| endorsed == change)
    }

    /// Writes the turns on record, then the count of endorsements, `u32`,
    /// and each change and its endorsement, in signer order.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.schedule.encode(out)?;
        put_count(out, self.endorsed.len())?;
        self.endorsed
            .values()
            .try_for_each(|(change, endorsement)| {
                change.encode(out)?;
                endorsement.encode(out)
            })
    }

    /// Reads what [`Annals::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a part does not parse, or the signers
    /// are out of order or repeat.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let schedule = Schedule::decode(reader)?;
        let count = read_count(reader)?;
        let mut endorsed = BTreeMap::new();
        for _ in 0..count {
            let change = Change::decode(reader)?;
            let endorsement = Endorsement::decode(reader)?;
            let signer = endorsement.signer();
            if endorsed
                .last_key_value()
                .is_some_and(|(last, _): (&NodeId, _)| *last >= signer)
            {
                return Err(DecodeError::Invalid);
            }
            let _first = endorsed.insert(signer, (change, endorsement));
        }
        Ok(Self { schedule, endorsed })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;

    use super::Annals;
    use crate::block::{Block, Order};
    use crate::committee::{Change, Domain, Endorsement};
    use crate::fixture::{DOMAIN, change_to, committee, key};
    use crate::view::{Epoch, View};
    use crate::vote::Justify;

    /// The change to a committee of `members` in `epoch`.
    fn change(epoch: u64, members: &[u64]) -> Change {
        change_to(epoch, members).change().clone()
    }

    /// Node `node`'s endorsement of `change`, signed with node `signer`'s
    /// key in `domain`, as a block orders it.
    fn endorse(node: u64, signer: u64, domain: Domain, change: &Change) -> Vec<u8> {
        let endorsement = Endorsement::sign(&key(signer), domain, NodeId::new(node), change);
        Order::Endorse(change.clone(), endorsement).encode()
    }

    /// `annals` after a decided block in `view` that holds `commands`.
    fn recorded(annals: &mut Annals, view: u64, commands: Vec<Vec<u8>>) {
        let block = Block::untimed(View::new(view), Justify::Genesis, commands);
        annals.record(&committee(), DOMAIN, Epoch::FIRST, &block);
    }

    #[test]
    fn a_quorum_s_latest_endorsements_of_one_change_make_it() {
        let (ends, other) = (change(1, &[1, 2, 3]), change(1, &[1, 2, 4]));
        let mut annals = Annals::default();
        recorded(
            &mut annals,
            1,
            vec![
                endorse(1, 1, DOMAIN, &ends),
                endorse(2, 2, DOMAIN, &ends),
                endorse(3, 3, DOMAIN, &other),
            ],
        );
        assert_eq!(annals.endorsed(&committee()), None, "two of each");
        recorded(
            &mut annals,
            2,
            vec![
                // Not the next epoch, not its signer's, not a member's, or
                // not in the epoch's domain: none counts.
                endorse(4, 4, DOMAIN, &change(2, &[1, 2, 3])),
                endorse(4, 1, DOMAIN, &ends),
                endorse(5, 5, DOMAIN, &ends),
                endorse(4, 4, Domain::new([2; 32]), &ends),
                b"a command".to_vec(),
            ],
        );
        assert_eq!(annals.endorsed(&committee()), None, "still two");
        recorded(&mut annals, 3, vec![endorse(3, 3, DOMAIN, &ends)]);
        assert_eq!(
            annals.endorsed(&committee()),
            Some(change_to(1, &[1, 2, 3])),
            "node 3's latest makes three"
        );
        recorded(&mut annals, 4, vec![endorse(1, 1, DOMAIN, &other)]);
        assert_eq!(
            annals.endorsed(&committee()),
            None,
            "node 1 changed its mind"
        );
        assert!(annals.endorses(NodeId::new(1), &other), "its latest");
        assert!(!annals.endorses(NodeId::new(1), &ends), "not its first");
        assert!(!annals.endorses(NodeId::new(4), &ends), "none of its own");
    }

    #[test]
    fn annals_round_trip() {
        let mut annals = Annals::default();
        let ends = change(1, &[1, 2, 3]);
        recorded(
            &mut annals,
            1,
            vec![endorse(2, 2, DOMAIN, &ends), endorse(1, 1, DOMAIN, &ends)],
        );
        let mut bytes = Vec::new();
        annals.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Annals::decode(&mut reader), Ok(annals.clone()));
        assert_eq!(reader.finish(), Ok(()), "all of it");

        // Node 2's endorsement written before node 1's.
        let mut swapped = Vec::new();
        let mut schedule = Vec::new();
        annals.schedule.encode(&mut schedule).unwrap();
        swapped.extend_from_slice(&schedule);
        swapped.extend_from_slice(&2_u32.to_le_bytes());
        for (change, endorsement) in annals.endorsed.values().rev() {
            change.encode(&mut swapped).unwrap();
            endorsement.encode(&mut swapped).unwrap();
        }
        assert_eq!(
            Annals::decode(&mut Reader::new(&swapped)),
            Err(DecodeError::Invalid),
            "out of order"
        );
        assert!(
            Annals::decode(&mut Reader::new(&bytes[..bytes.len() - 1])).is_err(),
            "cut short"
        );
    }
}
