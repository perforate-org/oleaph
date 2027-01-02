use std::collections::BTreeSet;

use oleaph_codec::Reader;
use oleaph_consensus::Tolerance;
use proptest::prelude::*;

use super::{Opened, Value, open};
use crate::field::times;
use crate::fixture::drawn;
use crate::hand::{Deal, Hand, Place, SHARE, Seat, Share};
use crate::tree::Root;

fn four() -> Tolerance {
    Tolerance::of(4).unwrap()
}

fn seat(at: usize) -> Seat {
    Seat::new(at).unwrap()
}

fn shown(hands: &[Hand], seats: &[usize], place: Place) -> Vec<Share> {
    let each = seats
        .iter()
        .map(|&at| hands[at].show(seat(at), place).unwrap());
    each.collect()
}

/// Each `count` of the first `members` seats.
fn sets(members: usize, count: u32) -> impl Iterator<Item = Vec<usize>> {
    let all = 0..1_u32 << members;
    all.filter(move |set| set.count_ones() == count)
        .map(move |set| (0..members).filter(|at| set >> at & 1 == 1).collect())
}

/// What each `f + 1` members open at `place`.
fn found(deal: Deal, members: usize, place: Place) -> Vec<Opened> {
    let tolerance = Tolerance::of(members).unwrap();
    let (root, hands) = (deal.root(), deal.into_hands());
    let enough = u32::try_from(tolerance.faults().saturating_add(1)).unwrap();
    let each = sets(members, enough)
        .map(|set| open(root, (place, tolerance), &shown(&hands, &set, place)).unwrap());
    let mut each: Vec<Opened> = each.collect();
    each.dedup();
    each
}

#[test]
fn whoever_opens_a_secret_finds_the_same() {
    for members in [1, 4, 7] {
        for place in [0, 7, Place::COUNT - 1] {
            let opened = found(drawn(3, members), members, Place::new(place).unwrap());
            assert!(
                matches!(opened[..], [Opened::Secret(_)]),
                "{members}: {opened:?}"
            );
        }
    }
}

/// The shares of the secret at 1 do not fit one, and all the others do.
#[test]
fn whoever_opens_a_liars_secret_finds_nothing() {
    let members = 4;
    let tolerance = four();
    let honest = drawn(3, members).into_hands();
    let secrets = (0..Place::COUNT).map(|at| {
        let place = Place::new(at).unwrap();
        let shares = shown(&honest, &[0, 1, 2, 3], place);
        let mut shares: Vec<[u8; SHARE]> = shares.iter().map(|share| *share.bytes()).collect();
        if at == 1 {
            shares[3][5] ^= 1;
        }
        shares
    });
    let secrets: Vec<_> = secrets.collect();
    let seats = Seat::all(tolerance).unwrap();
    let lied = |place| {
        let place = Place::new(place).unwrap();
        found(Deal::commit(&seats, &secrets), members, place)
    };
    assert_eq!(lied(1), [Opened::Nothing]);
    assert!(matches!(lied(2)[..], [Opened::Secret(_)]));
}

#[test]
fn too_few_shares_or_forged_ones_open_nothing() {
    let deal = drawn(5, 4);
    let (root, hands) = (deal.root(), deal.into_hands());
    let place = Place::new(9).unwrap();
    let at = (place, four());
    let [one, two] = &shown(&hands, &[0, 1], place)[..] else {
        panic!("two");
    };
    assert!(open(root, at, &[one.clone(), two.clone()]).is_some());
    assert_eq!(
        open(root, at, &[one.clone(), one.clone()]),
        None,
        "of one member"
    );
    let next = Place::new(10).unwrap();
    let elsewhere = hands[1].show(seat(1), next).unwrap();
    assert_eq!(
        open(root, at, &[one.clone(), elsewhere]),
        None,
        "of another"
    );
    let another = hands[1].show(seat(2), place).unwrap();
    assert_eq!(open(root, at, &[one.clone(), another]), None, "not its own");
    let other = drawn(6, 4).root();
    assert_eq!(open(other, at, &[one.clone(), two.clone()]), None);
}

#[test]
fn a_member_knows_its_hand_by_the_root() {
    let deal = drawn(5, 4);
    let (root, hands) = (deal.root(), deal.into_hands());
    for (at, hand) in hands.iter().enumerate() {
        assert!(hand.is_dealt(root, (seat(at), four())));
        assert!(!hand.is_dealt(root, (seat((at + 1) % 4), four())));
        assert!(!hand.is_dealt(drawn(6, 4).root(), (seat(at), four())));
    }
    let mut bytes = Vec::new();
    hands[2].encode(&mut bytes);
    assert_eq!(bytes.len(), 1 + 1024 * (32 + 96 + 2 * 32));
    let mut reader = Reader::new(&bytes);
    assert_eq!(Hand::decode(&mut reader).unwrap(), hands[2]);
    // One share changed anywhere shows.
    let last = bytes.len() - 65;
    bytes[last] ^= 1;
    let bent = Hand::decode(&mut Reader::new(&bytes)).unwrap();
    assert!(!bent.is_dealt(root, (seat(2), four())));
}

#[test]
fn deals_and_places_draw_apart() {
    let place = |at| Place::new(at).unwrap();
    let mut all = BTreeSet::new();
    for at in 0..20 {
        let opened = found(drawn(at.into(), 4), 4, place(at));
        let [Opened::Secret(secret)] = opened[..] else {
            panic!("{opened:?}");
        };
        assert!(all.insert(secret));
    }
    assert_eq!(Place::new(Place::COUNT), None);
    assert_eq!((Seat::new(254).is_some(), Seat::new(255)), (true, None));
}

#[test]
fn a_value_is_of_every_part() {
    let place = Place::new(1).unwrap();
    let roots: Vec<Root> = (1..=2).map(|seed| drawn(seed, 1).root()).collect();
    let parts = [
        (roots[0], Opened::Secret([1; 32])),
        (roots[1], Opened::Nothing),
    ];
    let value = Value::of(place, &parts);
    assert_eq!(value, Value::of(place, &parts));
    assert_ne!(value, Value::of(Place::new(2).unwrap(), &parts));
    assert_ne!(value, Value::of(place, &parts[..1]));
    let other = [parts[0], (roots[1], Opened::Secret([0; 32]))];
    assert_ne!(value, Value::of(place, &other));
    assert_ne!(value.as_bytes(), Value::of(place, &other).as_bytes());
}

/// Whatever the byte of a secret is, a member's share of it is each byte as
/// often: once, over all that is drawn beside the secret.
#[test]
fn one_share_of_two_says_nothing_of_the_secret() {
    for (point, secret) in (1..=4_u8).flat_map(|point| (0..=u8::MAX).map(move |s| (point, s))) {
        let shares = (0..=u8::MAX).map(|slope| secret ^ times(slope, point));
        assert_eq!(shares.collect::<BTreeSet<u8>>().len(), 256);
    }
}

proptest! {
    #[test]
    fn a_share_reads_back(at in 0..4_usize, place in 0..Place::COUNT) {
        let hands = drawn(1, 4).into_hands();
        let share = hands[at].show(seat(at), Place::new(place).unwrap()).unwrap();
        let mut bytes = Vec::new();
        share.encode(&mut bytes);
        prop_assert_eq!(Share::decode(&mut Reader::new(&bytes)).unwrap(), share);
        for end in 0..bytes.len() {
            prop_assert!(Share::decode(&mut Reader::new(&bytes[..end])).is_err());
        }
    }
}

#[test]
fn neither_a_hand_nor_a_value_tells_what_it_holds() {
    let hand = drawn(1, 4).into_hands().remove(0);
    assert_eq!(format!("{hand:?}"), "Hand { .. }");
    let value = Value::of(Place::new(0).unwrap(), &[]);
    assert_eq!(format!("{value:?}"), "Value { .. }");
}
