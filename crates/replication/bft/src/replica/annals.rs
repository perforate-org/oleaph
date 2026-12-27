//! The members' endorsements that the commands of an epoch hold: of a
//! committee change, of a split of the shard's span, of a handover of its
//! keys, and of a shard to found beside it.
//!
//! A member endorses a change through the commands themselves, with an
//! [`Order::Endorse`], so that no one has to carry the signatures from
//! member to member: every member keeps each member's latest endorsement,
//! and once a quorum endorse one change, offers the change with their
//! signatures as an [`Order::Change`], which ends the epoch. Every replica
//! that ran the same commands, or took the same checkpoint, gathered the
//! same endorsements, so each offers the same bytes.
//!
//! A split or a handover, an [`Order::Reshape`], the committee does not
//! make itself: the registry does, once a member registers it with the
//! signatures of a quorum, which the annals gather as they gather a
//! change's. So does the directory of shards that many namespaces share with
//! a founding. A member's endorsements of each kind stand apart, so that one
//! of a split does not take back one of a handover.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::VerifyingKey;

use crate::committee::{
    Change, ChangeCertificate, Committee, Domain, Endorsement, NextKey, Signatures, Tenure,
};
use crate::order::Order;
use crate::order::{Consented, Conveyance, Division, Founding, Reshaping};
use crate::view::Epoch;
use crate::wire::{put_count, read_count};

/// What the commands of an epoch record beyond the shard's state: each
/// member's latest endorsement of a change to the committee, of a split of
/// the shard's span, and of a handover of its keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Annals {
    /// Each member's latest endorsement, of the change it endorses.
    endorsed: Latest<Change>,
    /// Each member's latest endorsement, of the split it endorses.
    divided: Latest<Division>,
    /// Each member's latest endorsement, of the handover it endorses.
    conveyed: Latest<Conveyance>,
    /// Each member's latest endorsement, of the founding it endorses.
    founded: Latest<Founding>,
    /// Each member's first key for the epoch after, for the shard a split
    /// makes, of the last epoch of the span it posted one for, and for a
    /// shard to found, of the last round it posted one for.
    next: BTreeMap<(NodeId, Posted), NextKey>,
}

/// Each member's latest endorsement, of what it endorses.
type Latest<T> = BTreeMap<NodeId, (T, Endorsement)>;

/// Which of a member's keys for another tenure one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Posted {
    Next,
    Heir,
    Founder,
}

/// Whose key `next` is, and which.
const fn place(next: &NextKey) -> (NodeId, Posted) {
    let posted = match next.tenure() {
        Tenure::Next => Posted::Next,
        Tenure::Heir(_) => Posted::Heir,
        Tenure::Founder(_) => Posted::Founder,
    };
    (next.member(), posted)
}

impl Annals {
    /// Records the endorsement `command` holds, if it is one a member
    /// of `committee` signed in `domain`, of a change that starts the
    /// epoch after `epoch`, of a split, or of a handover, in place of the member's last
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
            Ok(Order::Reshape(reshaping, endorsement))
                if reshaping.endorsed(&endorsement, committee, domain).is_ok() =>
            {
                let signer = endorsement.signer();
                match reshaping {
                    Reshaping::Split(division) => {
                        let _last = self.divided.insert(signer, (division, endorsement));
                    }
                    Reshaping::Convey(conveyance) => {
                        let _last = self.conveyed.insert(signer, (conveyance, endorsement));
                    }
                    Reshaping::Found(founding) => {
                        let _last = self.founded.insert(signer, (founding, endorsement));
                    }
                }
            }
            Ok(Order::Next(next)) if next.verify(committee, domain).is_ok() => {
                // The first counts: whoever steals the key a member votes
                // with now cannot put another in its next one's place.
                let place = place(&next);
                let later = |held: &NextKey| next.tenure() > held.tenure();
                if self.next.get(&place).is_none_or(later) {
                    let _last = self.next.insert(place, next);
                }
            }
            Ok(_) | Err(_) => {}
        }
    }

    /// The key `member` posted for `tenure`, if it did.
    #[must_use]
    pub fn next(&self, member: NodeId, tenure: Tenure) -> Option<&VerifyingKey> {
        let theirs = |next: &&NextKey| next.member() == member && next.tenure() == tenure;
        self.next.values().find(theirs).map(NextKey::key)
    }

    /// Whether any member posted its key for `tenure`.
    #[must_use]
    pub fn renews(&self, tenure: Tenure) -> bool {
        self.next.values().any(|next| next.tenure() == tenure)
    }

    /// The change a quorum of `committee` endorses, with their
    /// signatures, if one does: of the changes endorsed, the one whose
    /// first endorser has the least id.
    #[must_use]
    pub fn endorsed(&self, committee: &Committee) -> Option<ChangeCertificate> {
        quorum(&self.endorsed, committee, |_| true)
            .map(|(change, endorsements)| ChangeCertificate::new(change, endorsements))
    }

    /// The split of `shard`, as it is, the handover of its keys and the
    /// shard to found beside it that a quorum of `committee` endorses, if
    /// one does, each with their
    /// signatures, and chosen as [`Annals::endorsed`] chooses. One of the
    /// span before it last changed is no longer one.
    #[must_use]
    pub fn reshaped(&self, committee: &Committee, shard: &oleaph_shard::Shard) -> Vec<Consented> {
        let split = gathered(&self.divided, committee, shard, Reshaping::Split);
        let convey = gathered(&self.conveyed, committee, shard, Reshaping::Convey);
        let found = gathered(&self.founded, committee, shard, Reshaping::Found);
        split.into_iter().chain(convey).chain(found).collect()
    }

    /// The split of `shard`, as it is, that the most members endorse,
    /// and of those the one at the least key, if any member endorses one:
    /// what a member that finds the shard too large endorses too, so that
    /// the members' endorsements gather into one. Those that are not
    /// `sound` count for nothing: a faulty member's.
    #[must_use]
    pub fn division(
        &self,
        shard: &oleaph_shard::Shard,
        sound: impl Fn(&Division) -> bool,
    ) -> Option<Division> {
        let counts = |division: &Division| division.splits(shard) && sound(division);
        favoured(&self.divided, counts, |one, other| other.at().cmp(one.at())).cloned()
    }

    /// The founding that the most members endorse, of those that are
    /// `sound`, if any does: as [`Annals::division`] tells of a split.
    pub(crate) fn founding(&self, sound: impl Fn(&Founding) -> bool) -> Option<Founding> {
        favoured(&self.founded, sound, |_, _| Ordering::Equal).cloned()
    }

    /// Whether `member`'s latest endorsement on record of a split, of a
    /// handover, or of a founding, whichever `reshaping` is, is of it.
    #[must_use]
    pub fn reshapes(&self, member: NodeId, reshaping: &Reshaping) -> bool {
        match reshaping {
            Reshaping::Split(division) => endorses(&self.divided, member, division),
            Reshaping::Convey(conveyance) => endorses(&self.conveyed, member, conveyance),
            Reshaping::Found(founding) => endorses(&self.founded, member, founding),
        }
    }

    /// Whether `member`'s latest endorsement on record is of `change`.
    #[must_use]
    pub fn endorses(&self, member: NodeId, change: &Change) -> bool {
        endorses(&self.endorsed, member, change)
    }

    /// Writes the count of endorsements of a change, `u32`, and each
    /// change and its endorsement, in signer order; then the splits', the
    /// handovers' and the foundings' likewise; then the count of keys for other tenures,
    /// `u32`, and each, in their members' order.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_latest(out, &self.endorsed, Change::encode)?;
        put_latest(out, &self.divided, Division::encode)?;
        put_latest(out, &self.conveyed, Conveyance::encode)?;
        put_latest(out, &self.founded, Founding::encode)?;
        put_count(out, self.next.len())?;
        self.next.values().try_for_each(|next| next.encode(out))
    }

    /// Reads what [`Annals::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a part does not parse, or the signers
    /// are out of order or repeat.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            endorsed: read_latest(reader, Change::decode)?,
            divided: read_latest(reader, Division::decode)?,
            conveyed: read_latest(reader, Conveyance::decode)?,
            founded: read_latest(reader, Founding::decode)?,
            next: read_next(reader)?,
        })
    }
}

/// Whether `member`'s endorsement in `latest` is of `thing`.
fn endorses<T: PartialEq>(latest: &Latest<T>, member: NodeId, thing: &T) -> bool {
    latest
        .get(&member)
        .is_some_and(|(endorsed, _)| endorsed == thing)
}

/// What the most members endorse in `latest`, of what `counts`, and of
/// those the last by `order`, if any member endorses one.
fn favoured<T: PartialEq>(
    latest: &Latest<T>,
    counts: impl Fn(&T) -> bool,
    order: impl Fn(&T, &T) -> Ordering,
) -> Option<&T> {
    let mut counted: Vec<(&T, usize)> = Vec::new();
    for (thing, _) in latest.values().filter(|(thing, _)| counts(thing)) {
        match counted.iter_mut().find(|(other, _)| *other == thing) {
            Some((_, count)) => *count = count.saturating_add(1),
            None => counted.push((thing, 1)),
        }
    }
    let most = counted
        .into_iter()
        .max_by(|(one, ones), (other, others)| ones.cmp(others).then_with(|| order(one, other)));
    most.map(|(thing, _)| thing)
}

/// What a quorum of `committee` endorses in `latest` that, as `reshaping`
/// makes of it, changes `shard` as it is, with their signatures.
fn gathered<T: PartialEq + Clone>(
    latest: &Latest<T>,
    committee: &Committee,
    shard: &oleaph_shard::Shard,
    reshaping: impl Fn(T) -> Reshaping,
) -> Option<Consented> {
    let current = |thing: &T| reshaping(thing.clone()).reshapes(shard);
    let (thing, endorsements) = quorum(latest, committee, current)?;
    let signatures = endorsements
        .into_iter()
        .map(|endorsement| (endorsement.signer(), endorsement.signature().clone()));
    Some(Consented::new(
        reshaping(thing),
        Signatures::new(signatures),
    ))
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

/// Reads the keys for other tenures that [`Annals::encode`] wrote.
///
/// # Errors
///
/// When the bytes end early, a part does not parse, or the members are
/// out of order or repeat.
fn read_next(reader: &mut Reader<'_>) -> Result<BTreeMap<(NodeId, Posted), NextKey>, DecodeError> {
    let mut next = BTreeMap::new();
    for _ in 0..read_count(reader)? {
        let one = NextKey::decode(reader)?;
        let place = place(&one);
        if next
            .last_key_value()
            .is_some_and(|(last, _): (&(NodeId, Posted), _)| *last >= place)
        {
            return Err(DecodeError::Invalid);
        }
        let _first = next.insert(place, one);
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::SigningKey;
    use oleaph_shard::{Shard, ShardId};
    use oleaph_storage::{Deadline, End, NamespaceId, Span};

    use super::Annals;
    use crate::committee::{Change, Domain, Endorsement, NextKey, Signatures, Tenure};
    use crate::fixture::{DOMAIN, change_to, committee, heirs, key, key_in, vouchers};
    use crate::order::Order;
    use crate::order::{Consented, Conveyance, Division, Founding, Reshaping};
    use crate::view::Epoch;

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
        Order::Reshape(Reshaping::Split(division.clone()), endorsement).encode()
    }

    /// Shard 7, whole, in its first span.
    fn seven() -> Shard {
        Shard::whole(NamespaceId::DEFAULT, ShardId::new(7))
    }

    /// Shard 7, in its first span, split at `at`.
    fn division(at: &str) -> Division {
        Division::new(ShardId::new(7), oleaph_shard::Epoch::ZERO, at, heirs())
    }

    /// `annals` after `commands` ran in the first epoch.
    fn recorded(annals: &mut Annals, commands: &[Vec<u8>]) {
        for command in commands {
            annals.consent(&committee(), DOMAIN, Epoch::FIRST, command);
        }
    }

    #[test]
    fn a_quorum_s_latest_endorsements_of_one_change_make_it() {
        let (ends, other) = (change(1, &[1, 2, 3]), change(1, &[1, 2, 4]));
        let mut annals = Annals::default();
        recorded(
            &mut annals,
            &[
                endorse(1, 1, DOMAIN, &ends),
                endorse(2, 2, DOMAIN, &ends),
                endorse(3, 3, DOMAIN, &other),
            ],
        );
        assert_eq!(annals.endorsed(&committee()), None, "two of each");
        recorded(
            &mut annals,
            &[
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
        recorded(&mut annals, &[endorse(3, 3, DOMAIN, &ends)]);
        assert_eq!(
            annals.endorsed(&committee()),
            Some(change_to(1, &[1, 2, 3])),
            "node 3's latest makes three"
        );
        recorded(&mut annals, &[endorse(1, 1, DOMAIN, &other)]);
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
            &[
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
        assert_eq!(annals.reshaped(&committee(), &seven), [], "two and one");
        assert_eq!(annals.endorsed(&committee()), None, "no change");
        assert_eq!(
            annals.division(&seven, |_| true),
            Some(at_m.clone()),
            "the most"
        );
        let elsewhere = |division: &Division| *division != at_m;
        let sound = annals.division(&seven, elsewhere);
        assert_eq!(sound, Some(at_n.clone()), "the most of the sound");
        recorded(&mut annals, &[divide(2, 2, DOMAIN, &at_n)]);
        assert_eq!(
            annals.division(&seven, |_| true),
            Some(at_n.clone()),
            "the most again"
        );
        recorded(&mut annals, &[divide(3, 3, DOMAIN, &division("o"))]);
        assert_eq!(
            annals.division(&seven, |_| true),
            Some(at_m.clone()),
            "the least key"
        );
        recorded(
            &mut annals,
            &[divide(1, 1, DOMAIN, &at_m), divide(2, 2, DOMAIN, &at_m)],
        );
        recorded(&mut annals, &[divide(3, 3, DOMAIN, &at_m)]);
        let signatures = [1, 2, 3].map(|node| {
            let statement = at_m.statement(DOMAIN);
            (NodeId::new(node), key(node).sign(&statement))
        });
        assert_eq!(
            annals.reshaped(&committee(), &seven),
            [Consented::new(
                Reshaping::Split(at_m.clone()),
                Signatures::new(signatures)
            )],
            "node 3's latest makes three"
        );
        // Once the shard split, its span is in a later epoch, and no
        // endorsement of the split before splits it.
        let split = seven
            .split(&at_m.split(ShardId::new(8)))
            .expect("splits")
            .left()
            .clone();
        assert_eq!(annals.reshaped(&committee(), &split), [], "made");
        assert_eq!(annals.division(&split, |_| true), None, "none to join");
        let other = Shard::whole(NamespaceId::DEFAULT, ShardId::new(9));
        assert_eq!(annals.division(&other, |_| true), None, "another shard's");
        let narrow = Shard::new(
            NamespaceId::DEFAULT,
            ShardId::new(7),
            Span::new(b"a".to_vec(), End::Before(b"m".to_vec())).expect("a span"),
            oleaph_shard::Epoch::ZERO,
        );
        assert_eq!(annals.division(&narrow, |_| true), None, "outside its span");
        assert!(
            annals.reshapes(NodeId::new(3), &Reshaping::Split(at_m.clone())),
            "its latest"
        );
        assert!(
            !annals.reshapes(NodeId::new(3), &Reshaping::Split(at_n)),
            "not its first"
        );
        assert!(
            !annals.reshapes(NodeId::new(4), &Reshaping::Split(at_m)),
            "none of its own"
        );
    }

    /// Shard 7 split at `m` in two, and the keys from `a` to `c` to hand
    /// over to its other half until `until`.
    fn conveyance(until: u64) -> (Shard, Conveyance) {
        let halves = seven()
            .split(&division("m").split(ShardId::new(8)))
            .unwrap();
        let span = Span::new("a", End::Before(b"c".to_vec())).unwrap();
        let (giver, taker) = (halves.left(), halves.right());
        let conveyance = Conveyance::new(span, giver, taker, Deadline::from_millis(until)).unwrap();
        (giver.clone(), conveyance)
    }

    /// Node `node`'s endorsement of `conveyance`, as a block orders it.
    fn convey(node: u64, conveyance: &Conveyance) -> Vec<u8> {
        let signature = key(node).sign(&conveyance.statement(DOMAIN));
        let endorsement = Endorsement::new(NodeId::new(node), signature);
        Order::Reshape(Reshaping::Convey(conveyance.clone()), endorsement).encode()
    }

    #[test]
    fn endorsements_of_a_handover_gather_apart_from_those_of_a_split() {
        let (giver, first) = conveyance(9);
        let (_, later) = conveyance(10);
        let split = Division::new(giver.id(), giver.epoch(), "f", heirs());
        let mut annals = Annals::default();
        for node in [1, 2, 3] {
            let commands = [convey(node, &first), divide(node, node, DOMAIN, &split)];
            recorded(&mut annals, &commands);
        }
        let reshaped = |held: &Annals, shard: &Shard| {
            let consented = held.reshaped(&committee(), shard).into_iter();
            let opened = consented.map(|each| each.open(shard.id(), &vouchers()).unwrap().0);
            opened.collect::<Vec<_>>()
        };
        let both = [Reshaping::Split(split), Reshaping::Convey(first)];
        assert_eq!(reshaped(&annals, &giver), both);
        assert_eq!(reshaped(&annals, &seven()), [], "before it split");
        let [splitting, conveying] = both;
        let one = NodeId::new(1);
        assert!(annals.reshapes(one, &splitting) && annals.reshapes(one, &conveying));
        recorded(&mut annals, &[convey(1, &later)]);
        assert!(!annals.reshapes(one, &conveying), "it wants a later one");
        assert!(annals.reshapes(one, &Reshaping::Convey(later)));
        assert_eq!(reshaped(&annals, &giver), [splitting], "two and one");
    }

    #[test]
    fn what_is_consented_to_opens_as_its_shard_s_for_a_quorum() {
        let (giver, conveyance) = conveyance(9);
        let reshaping = Reshaping::Convey(conveyance);
        let by = |nodes: &[u64]| {
            let signed = nodes.iter().map(|node| {
                let statement = reshaping.statement(DOMAIN);
                (NodeId::new(*node), key(*node).sign(&statement))
            });
            Consented::new(reshaping.clone(), Signatures::new(signed))
        };
        let whole = by(&[1, 2, 3]);
        for shard in [giver.id(), ShardId::new(8)] {
            let opened = whole.clone().open(shard, &vouchers());
            assert_eq!(opened.map(|(what, _)| what), Some(reshaping.clone()));
        }
        assert_eq!(whole.clone().open(ShardId::new(9), &vouchers()), None);
        assert_eq!(by(&[1, 2]).open(giver.id(), &vouchers()), None, "too few");
        let mut bytes = Vec::new();
        whole.encode(&mut bytes).unwrap();
        assert_eq!(Consented::decode(&mut Reader::new(&bytes)), Ok(whole));
        bytes[0] = 3;
        let unknown = Consented::decode(&mut Reader::new(&bytes));
        assert_eq!(unknown, Err(DecodeError::Tag(3)));
    }

    /// Shard 9, to be founded beside shard 7 as asked in `round`.
    fn founding(round: u64) -> Founding {
        Founding::new((ShardId::new(9), ShardId::new(7)), round, heirs())
    }

    /// Node `node`'s endorsement of `founding`, as a block orders it.
    fn found(node: u64, founding: &Founding) -> Vec<u8> {
        let signature = key(node).sign(&Reshaping::Found(founding.clone()).statement(DOMAIN));
        let endorsement = Endorsement::new(NodeId::new(node), signature);
        Order::Reshape(Reshaping::Found(founding.clone()), endorsement).encode()
    }

    #[test]
    fn a_quorum_s_latest_endorsements_of_one_founding_make_it() {
        let (first, second) = (founding(1), founding(2));
        let mut annals = Annals::default();
        assert_eq!(annals.founding(|_| true), None, "none to join");
        let commands = [found(1, &first), found(2, &first), found(3, &second)];
        recorded(&mut annals, &commands);
        assert_eq!(annals.founding(|_| true), Some(first.clone()), "the most");
        let later = annals.founding(|founding| founding.round() == 2);
        assert_eq!(later, Some(second), "the most of the sound");
        assert_eq!(annals.reshaped(&committee(), &seven()), [], "two and one");
        assert_eq!(annals.division(&seven(), |_| true), None, "no split");
        recorded(&mut annals, &[found(3, &first)]);
        let made = annals.reshaped(&committee(), &seven());
        let made = made
            .into_iter()
            .map(|each| each.open(ShardId::new(7), &vouchers()));
        let made: Vec<_> = made.map(|opened| opened.unwrap().0).collect();
        let wanted = Reshaping::Found(first);
        assert_eq!(
            made.as_slice(),
            std::slice::from_ref(&wanted),
            "node 3's latest makes three"
        );
        assert!(annals.reshapes(NodeId::new(3), &wanted));
        assert!(!annals.reshapes(NodeId::new(4), &wanted), "none of its own");
        let nine = Shard::whole(NamespaceId::DEFAULT, ShardId::new(9));
        assert_eq!(annals.reshaped(&committee(), &nine), [], "another shard's");
    }

    /// How long `next` is as it encodes.
    fn length(next: &NextKey) -> usize {
        let mut bytes = Vec::new();
        next.encode(&mut bytes).unwrap();
        bytes.len()
    }

    /// Node `node`'s key for `tenure`, `next`, signed with node `signer`'s,
    /// as a block orders it.
    fn post(node: u64, signer: u64, tenure: Tenure, next: &SigningKey) -> Vec<u8> {
        let next = NextKey::sign(&key(signer), DOMAIN, NodeId::new(node), (tenure, next));
        Order::Next(next).encode()
    }

    #[test]
    fn a_member_s_first_key_for_a_tenure_counts() {
        let span = |epoch| Tenure::Heir(oleaph_shard::Epoch::new(epoch));
        let mut annals = Annals::default();
        let (first, second) = (key_in(1, 1), key_in(2, 1));
        let refused = [
            // Not its signer's, not a member's, or one a member votes with.
            post(1, 2, Tenure::Next, &second),
            post(5, 5, Tenure::Next, &second),
            post(1, 1, Tenure::Next, &key(3)),
        ];
        recorded(&mut annals, &refused);
        assert!(!annals.renews(Tenure::Next), "none counts");
        let one = NodeId::new(1);
        recorded(&mut annals, &[post(1, 1, Tenure::Next, &first)]);
        recorded(&mut annals, &[post(1, 1, Tenure::Next, &second)]);
        let public = |key: &SigningKey| Some(key.verifying_key());
        assert_eq!(annals.next(one, Tenure::Next).cloned(), public(&first));
        assert!(annals.renews(Tenure::Next) && !annals.renews(span(1)));
        assert_eq!(annals.next(NodeId::new(2), Tenure::Next), None);
        // The one for the shard a split makes goes with the span: a later
        // takes its place, an earlier or another of the same does not.
        recorded(&mut annals, &[post(1, 1, span(1), &first)]);
        recorded(&mut annals, &[post(1, 1, span(1), &second)]);
        assert_eq!(annals.next(one, span(1)).cloned(), public(&first));
        recorded(&mut annals, &[post(1, 1, span(2), &second)]);
        recorded(&mut annals, &[post(1, 1, span(1), &first)]);
        assert_eq!(annals.next(one, span(1)), None, "the span is another");
        assert_eq!(annals.next(one, span(2)).cloned(), public(&second));
        assert_eq!(annals.next(one, Tenure::Next).cloned(), public(&first));
        // So does the one for a shard to found with the round it is asked in.
        for (round, key) in [(1, &first), (1, &second)] {
            recorded(&mut annals, &[post(1, 1, Tenure::Founder(round), key)]);
        }
        let founder = |held: &Annals, round| held.next(one, Tenure::Founder(round)).cloned();
        assert_eq!(founder(&annals, 1), public(&first));
        recorded(&mut annals, &[post(1, 1, Tenure::Founder(2), &second)]);
        assert_eq!(founder(&annals, 1), None);
        assert_eq!(founder(&annals, 2), public(&second));
        assert_eq!(annals.next(one, span(2)).cloned(), public(&second), "apart");
    }

    #[test]
    fn annals_round_trip() {
        let mut annals = Annals::default();
        let ends = change(1, &[1, 2, 3]);
        recorded(
            &mut annals,
            &[
                endorse(2, 2, DOMAIN, &ends),
                endorse(1, 1, DOMAIN, &ends),
                divide(3, 3, DOMAIN, &division("m")),
                convey(2, &conveyance(9).1),
                found(4, &founding(1)),
                post(1, 1, Tenure::Founder(5), &key_in(3, 1)),
                post(2, 2, Tenure::Next, &key_in(1, 2)),
                post(1, 1, Tenure::Heir(oleaph_shard::Epoch::ZERO), &key_in(2, 1)),
                post(1, 1, Tenure::Next, &key_in(1, 1)),
            ],
        );
        let mut bytes = Vec::new();
        annals.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Annals::decode(&mut reader), Ok(annals.clone()));
        assert_eq!(reader.finish(), Ok(()), "all of it");

        // One key written twice.
        let mut twice = Vec::new();
        let keys = Annals {
            next: annals.next.clone(),
            ..Annals::default()
        };
        keys.encode(&mut twice).unwrap();
        let count = twice.len() - keys.next.values().map(length).sum::<usize>() - 4;
        let (head, one) = (&twice[..count], keys.next.values().next().unwrap());
        let mut doubled = [head, 2_u32.to_le_bytes().as_slice()].concat();
        one.encode(&mut doubled).unwrap();
        one.encode(&mut doubled).unwrap();
        let read = Annals::decode(&mut Reader::new(&doubled));
        assert_eq!(read, Err(DecodeError::Invalid), "out of order");

        // Node 2's endorsement written before node 1's.
        let mut swapped = Vec::new();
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
