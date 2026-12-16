//! What the decided blocks of an epoch record beyond the shard's state:
//! whose turns to lead they show kept and missed ([`Schedule`]), and the
//! members' endorsements of a committee change, and of a split of the
//! shard's span, they hold.
//!
//! A member endorses a change through the blocks themselves, with an
//! [`Order::Endorse`], so that no one has to carry the signatures from
//! member to member: the core keeps each member's latest endorsement, and
//! once a quorum endorse one change, offers the change with their
//! signatures as an [`Order::Change`], which ends the epoch as any other
//! does. Every replica that decided the same blocks, or took the same
//! checkpoint, gathered the same endorsements, so each offers the same
//! bytes.
//!
//! The decided blocks also introduce the members' LMS keys
//! ([`Order::Introduce`]), which the annals keep, so that a checkpoint
//! carries them.
//!
//! A split, an [`Order::Divide`], the committee does not make itself: the
//! registry does, once a member registers the split with the signatures
//! of a quorum, which the annals gather as they gather a change's.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::lms;

use super::schedule::{Schedule, Track};
use crate::chain::block::{Block, Order};
use crate::chain::vote::Introductions;
use crate::committee::{
    Change, ChangeCertificate, Committee, Division, Domain, Endorsement, Ranking, Signatures,
};
use crate::view::{Epoch, View};
use crate::wire::{put_count, read_count};

/// What the decided blocks of an epoch record: the turns on record, and
/// each member's latest endorsement of a change to the committee, and of
/// a split of the shard's span.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Annals {
    schedule: Schedule,
    /// Each member's latest endorsement, of the change it endorses.
    endorsed: Latest<Change>,
    /// Each member's latest endorsement, of the split it endorses.
    divided: Latest<Division>,
    /// The LMS keys the decided blocks introduce.
    introduced: Introductions,
}

/// Each member's latest endorsement, of what it endorses.
type Latest<T> = BTreeMap<NodeId, (T, Endorsement)>;

impl Annals {
    /// The proposers of `view` in `committee` by rank, as
    /// [`Schedule::ranking`] draws them.
    #[must_use]
    pub fn ranking(&self, committee: &Committee, view: View) -> Ranking {
        self.schedule.ranking(committee, view)
    }

    /// The proposers of `view` in `committee` by rank, once
    /// `undecided`, the blocks after the decided ones in order, are on
    /// record too, as blocks of `epoch` that `committee` decides in
    /// `domain`.
    #[must_use]
    pub fn ranking_after<'a>(
        &self,
        (committee, domain, epoch): (&Committee, Domain, Epoch),
        view: View,
        undecided: impl IntoIterator<Item = &'a Block>,
    ) -> Ranking {
        let mut annals = self.clone();
        for block in undecided {
            annals.record(committee, domain, epoch, block);
        }
        annals.ranking(committee, view)
    }

    /// Each member's own last turns on record, by member.
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<NodeId, Track> {
        self.schedule.tracks()
    }

    /// Records `block`, the next decided block of the epoch `epoch`, whose
    /// `committee` decides in `domain`: the turns it shows, and the
    /// endorsements it holds of a change that starts the epoch after, and
    /// of a split, each by a member, in place of the member's last of its
    /// kind, and the proofs it holds that members equivocated. It takes no
    /// other: one that does not verify, a faulty leader
    /// proposed.
    pub fn record(&mut self, committee: &Committee, domain: Domain, epoch: Epoch, block: &Block) {
        self.schedule.record(committee, block);
        for command in block.commands() {
            self.consent(committee, domain, epoch, command);
            match Order::decode(command) {
                Ok(Order::Introduce(introduction))
                    if introduction.verify(committee, domain).is_ok() =>
                {
                    self.introduced.decide(&introduction);
                }
                Ok(Order::Equivocate(equivocation))
                    if equivocation
                        .verify(committee, &self.introduced, domain)
                        .is_ok() =>
                {
                    let exposed = (equivocation.view(), equivocation.proposer());
                    self.schedule.expose(committee, block.view(), exposed);
                }
                Ok(_) | Err(_) => {}
            }
        }
    }

    /// Records the endorsement `command` holds, if it is one a member
    /// of `committee` signed in `domain`, of a change that starts the
    /// epoch after `epoch` or of a split, in place of the member's last
    /// of its kind.
    pub(crate) fn consent(
        &mut self,
        committee: &Committee,
        domain: Domain,
        epoch: Epoch,
        command: &[u8],
    ) {
        match Order::decode(command) {
            Ok(Order::Endorse(change, endorsement))
                if epoch.next() == Some(change.epoch())
                    && endorsement.verify(committee, domain, &change).is_ok() =>
            {
                let _last = self
                    .endorsed
                    .insert(endorsement.signer(), (change, endorsement));
            }
            Ok(Order::Divide(division, endorsement))
                if division.endorsed(&endorsement, committee, domain).is_ok() =>
            {
                let _last = self
                    .divided
                    .insert(endorsement.signer(), (division, endorsement));
            }
            Ok(_) | Err(_) => {}
        }
    }

    /// The change a quorum of `committee` endorses, with their
    /// signatures, if one does: of the changes endorsed, the one whose
    /// first endorser has the least id.
    #[must_use]
    pub fn endorsed(&self, committee: &Committee) -> Option<ChangeCertificate> {
        quorum(&self.endorsed, committee, |_| true)
            .map(|(change, endorsements)| ChangeCertificate::new(change, endorsements))
    }

    /// The split of `shard`, as it is, that a quorum of `committee`
    /// endorses, with their signatures, if one does, chosen as
    /// [`Annals::endorsed`] chooses. One of the span before the shard last
    /// split is no longer one.
    #[must_use]
    pub fn divided(
        &self,
        committee: &Committee,
        shard: &oleaph_shard::Shard,
    ) -> Option<(Division, Signatures)> {
        let current = |division: &Division| division.splits(shard);
        quorum(&self.divided, committee, current).map(|(division, endorsements)| {
            let signatures = endorsements
                .into_iter()
                .map(|endorsement| (endorsement.signer(), endorsement.signature().clone()));
            (division, Signatures::new(signatures))
        })
    }

    /// The split of `shard`, as it is, that the most members endorse,
    /// and of those the one at the least key, if any member endorses one:
    /// what a member that finds the shard too large endorses too, so that
    /// the members' endorsements gather into one.
    #[must_use]
    pub fn division(&self, shard: &oleaph_shard::Shard) -> Option<Division> {
        let mut counted: Vec<(&Division, usize)> = Vec::new();
        for (division, _) in self.divided.values() {
            if !division.splits(shard) {
                continue;
            }
            match counted.iter_mut().find(|(other, _)| *other == division) {
                Some((_, count)) => *count = count.saturating_add(1),
                None => counted.push((division, 1)),
            }
        }
        counted
            .into_iter()
            .max_by(|(one, ones), (other, others)| {
                ones.cmp(others).then_with(|| other.at().cmp(one.at()))
            })
            .map(|(division, _)| division.clone())
    }

    /// Whether `member`'s latest endorsement of a split on record is of
    /// `division`.
    #[must_use]
    pub fn divides(&self, member: NodeId, division: &Division) -> bool {
        self.divided
            .get(&member)
            .is_some_and(|(divided, _)| divided == division)
    }

    /// The LMS keys the decided blocks introduce.
    #[must_use]
    pub const fn introduced(&self) -> &Introductions {
        &self.introduced
    }

    /// Whether a decided block introduces `node`'s key of `root` from
    /// `since`.
    #[must_use]
    pub fn introduces(&self, node: NodeId, since: View, root: &lms::Public) -> bool {
        self.introduced.introduces(node, since, root)
    }

    /// Whether `member`'s latest endorsement on record is of `change`.
    #[must_use]
    pub fn endorses(&self, member: NodeId, change: &Change) -> bool {
        self.endorsed
            .get(&member)
            .is_some_and(|(endorsed, _)| endorsed == change)
    }

    /// Writes the turns on record, then the count of endorsements of a
    /// change, `u32`, and each change and its endorsement, in signer
    /// order; then the splits' likewise; then the keys introduced.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.schedule.encode(out)?;
        put_latest(out, &self.endorsed, Change::encode)?;
        put_latest(out, &self.divided, Division::encode)?;
        self.introduced.encode(out)
    }

    /// Reads what [`Annals::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a part does not parse, or the signers
    /// are out of order or repeat.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            schedule: Schedule::decode(reader)?,
            endorsed: read_latest(reader, Change::decode)?,
            divided: read_latest(reader, Division::decode)?,
            introduced: Introductions::decode(reader)?,
        })
    }
}

/// What a quorum of `committee` endorses in `latest`, with their
/// endorsements, if they endorse one thing that is `current`: of those
/// endorsed, the one whose first endorser has the least id.
fn quorum<T: PartialEq + Clone>(
    latest: &Latest<T>,
    committee: &Committee,
    current: impl Fn(&T) -> bool,
) -> Option<(T, Vec<Endorsement>)> {
    latest.values().find_map(|(endorsed, _)| {
        if !current(endorsed) {
            return None;
        }
        let endorsements: Vec<Endorsement> = latest
            .values()
            .filter(|(other, _)| other == endorsed)
            .map(|(_, endorsement)| endorsement.clone())
            .collect();
        (endorsements.len() >= committee.quorum()).then(|| (endorsed.clone(), endorsements))
    })
}

/// Writes the count of `latest`, `u32`, then each endorsed thing, by
/// `encode`, and its endorsement, in signer order.
fn put_latest<T>(
    out: &mut dyn Write,
    latest: &Latest<T>,
    encode: impl Fn(&T, &mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    put_count(out, latest.len())?;
    latest.values().try_for_each(|(endorsed, endorsement)| {
        encode(endorsed, out)?;
        endorsement.encode(out)
    })
}

/// Reads what [`put_latest`] wrote, each endorsed thing by `decode`.
///
/// # Errors
///
/// When the bytes end early, a part does not parse, or the signers are
/// out of order or repeat.
fn read_latest<T>(
    reader: &mut Reader<'_>,
    decode: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Latest<T>, DecodeError> {
    let count = read_count(reader)?;
    let mut latest = BTreeMap::new();
    for _ in 0..count {
        let endorsed = decode(reader)?;
        let endorsement = Endorsement::decode(reader)?;
        let signer = endorsement.signer();
        if latest
            .last_key_value()
            .is_some_and(|(last, _): (&NodeId, _)| *last >= signer)
        {
            return Err(DecodeError::Invalid);
        }
        let _first = latest.insert(signer, (endorsed, endorsement));
    }
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;

    use super::Annals;
    use crate::chain::block::{Block, Order};
    use oleaph_shard::{Shard, ShardId};
    use oleaph_storage::{End, NamespaceId, Span};

    use crate::chain::evidence::Equivocation;
    use crate::chain::vote::{BlockId, Introduction, Justify, Seal};
    use crate::committee::{Change, Division, Domain, Endorsement, Signatures};
    use crate::core::schedule::LAG;
    use crate::fixture::{DOMAIN, change_to, committee, key, mint};
    use crate::view::{Epoch, View};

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

    /// Node `node`'s endorsement of `division`, signed with node
    /// `signer`'s key in `domain`, as a block orders it.
    fn divide(node: u64, signer: u64, domain: Domain, division: &Division) -> Vec<u8> {
        let signature = key(signer).sign(&division.statement(domain));
        let endorsement = Endorsement::new(NodeId::new(node), signature);
        Order::Divide(division.clone(), endorsement).encode()
    }

    /// Shard 7, whole, in its first span.
    fn seven() -> Shard {
        Shard::whole(NamespaceId::DEFAULT, ShardId::new(7))
    }

    /// Shard 7, in its first span, split at `at`.
    fn division(at: &str) -> Division {
        Division::new(ShardId::new(7), oleaph_shard::Epoch::ZERO, at)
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
    fn a_quorum_s_latest_endorsements_of_one_split_make_it() {
        let (at_m, at_n) = (division("m"), division("n"));
        let mut annals = Annals::default();
        recorded(
            &mut annals,
            1,
            vec![
                divide(1, 1, DOMAIN, &at_m),
                divide(2, 2, DOMAIN, &at_m),
                divide(3, 3, DOMAIN, &at_n),
                // Not its signer's, not a member's, or not in the
                // epoch's domain: none counts.
                divide(4, 1, DOMAIN, &at_m),
                divide(5, 5, DOMAIN, &at_m),
                divide(4, 4, Domain::new([2; 32]), &at_m),
            ],
        );
        let seven = seven();
        assert_eq!(annals.divided(&committee(), &seven), None, "two and one");
        assert_eq!(annals.endorsed(&committee()), None, "no change");
        assert_eq!(annals.division(&seven), Some(at_m.clone()), "the most");
        recorded(&mut annals, 2, vec![divide(2, 2, DOMAIN, &at_n)]);
        assert_eq!(
            annals.division(&seven),
            Some(at_n.clone()),
            "the most again"
        );
        recorded(&mut annals, 3, vec![divide(3, 3, DOMAIN, &division("o"))]);
        assert_eq!(annals.division(&seven), Some(at_m.clone()), "the least key");
        recorded(
            &mut annals,
            4,
            vec![divide(1, 1, DOMAIN, &at_m), divide(2, 2, DOMAIN, &at_m)],
        );
        recorded(&mut annals, 5, vec![divide(3, 3, DOMAIN, &at_m)]);
        let signatures = [1, 2, 3].map(|node| {
            let statement = at_m.statement(DOMAIN);
            (NodeId::new(node), key(node).sign(&statement))
        });
        assert_eq!(
            annals.divided(&committee(), &seven),
            Some((at_m.clone(), Signatures::new(signatures))),
            "node 3's latest makes three"
        );
        // Once the shard split, its span is in a later epoch, and no
        // endorsement of the split before splits it.
        let split = seven
            .split(&at_m.split(ShardId::new(8)))
            .expect("splits")
            .left()
            .clone();
        assert_eq!(annals.divided(&committee(), &split), None, "made");
        assert_eq!(annals.division(&split), None, "none to join");
        let other = Shard::whole(NamespaceId::DEFAULT, ShardId::new(9));
        assert_eq!(annals.division(&other), None, "another shard's");
        let narrow = Shard::new(
            NamespaceId::DEFAULT,
            ShardId::new(7),
            Span::new(b"a".to_vec(), End::Before(b"m".to_vec())).expect("a span"),
            oleaph_shard::Epoch::ZERO,
        );
        assert_eq!(annals.division(&narrow), None, "outside its span");
        assert!(annals.divides(NodeId::new(3), &at_m), "its latest");
        assert!(!annals.divides(NodeId::new(3), &at_n), "not its first");
        assert!(!annals.divides(NodeId::new(4), &at_m), "none of its own");
    }

    #[test]
    fn a_decided_introduction_is_kept_only_if_its_member_signed_it() {
        let root = mint(2)
            .secret(&[1; 16], oleaph_crypto::lms::Height::H5)
            .public();
        let introduce = |signer: u64, domain: Domain| {
            let introduction = Introduction::sign(
                &key(signer),
                domain,
                NodeId::new(2),
                View::new(4),
                root.clone(),
            );
            Order::Introduce(introduction).encode()
        };
        let mut annals = Annals::default();
        let other = Domain::new([9; 32]);
        recorded(
            &mut annals,
            1,
            vec![introduce(3, DOMAIN), introduce(2, other)],
        );
        assert!(
            !annals.introduces(NodeId::new(2), View::new(4), &root),
            "signed by another, or in another domain"
        );
        recorded(&mut annals, 2, vec![introduce(2, DOMAIN)]);
        assert!(
            annals.introduces(NodeId::new(2), View::new(4), &root),
            "its own"
        );
    }

    #[test]
    fn a_decided_proof_of_equivocation_counts_only_if_it_verifies() {
        let proof = |signer: u64, domain: Domain| {
            let sealed = |id: u8| {
                let block = BlockId::new([id; 32]);
                let seal = Seal::sign(&key(signer), domain, NodeId::new(2), (View::new(1), block));
                (block, seal)
            };
            let proof = Equivocation::new(View::new(1), sealed(1), sealed(2)).unwrap();
            Order::Equivocate(proof).encode()
        };
        let misses = |annals: &Annals| {
            annals
                .tracks()
                .get(&NodeId::new(2))
                .map_or(0, |track| track.missed())
        };
        let mut annals = Annals::default();
        recorded(&mut annals, 2, vec![]);
        let before = misses(&annals);
        let other = Domain::new([9; 32]);
        recorded(&mut annals, 3, vec![proof(3, DOMAIN), proof(2, other)]);
        assert_eq!(misses(&annals), before, "signed by another, or elsewhere");
        let undecided = Block::untimed(View::new(4), Justify::Genesis, vec![proof(2, DOMAIN)]);
        let later = View::new(4 + LAG + 1);
        let ranked =
            annals.ranking_after((&committee(), DOMAIN, Epoch::FIRST), later, [&undecided]);
        assert_eq!(
            ranked.of(NodeId::new(2)),
            None,
            "an undecided block counts too"
        );
        assert!(
            annals
                .ranking(&committee(), later)
                .of(NodeId::new(2))
                .is_some()
        );
        annals.record(&committee(), DOMAIN, Epoch::FIRST, &undecided);
        assert_eq!(misses(&annals), before + 1, "its own");
        assert_eq!(
            annals.ranking(&committee(), later),
            ranked,
            "alike once decided"
        );
    }

    #[test]
    fn annals_round_trip() {
        let mut annals = Annals::default();
        let ends = change(1, &[1, 2, 3]);
        recorded(
            &mut annals,
            1,
            vec![
                endorse(2, 2, DOMAIN, &ends),
                endorse(1, 1, DOMAIN, &ends),
                divide(3, 3, DOMAIN, &division("m")),
            ],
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
