//! The records of witnesses and what a new leader takes back.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use super::{Fast, FastId, Gathered, Pool, Testimony, Witnesses};
use crate::members::Members;
use crate::message::Disk;
use crate::position::{Incarnation, Term, Time};

fn write(seq: u64, keys: &[&[u8]]) -> Fast {
    Fast::new(
        FastId::new(7, seq),
        keys.iter().map(|key| key.to_vec()),
        vec![u8::try_from(seq).unwrap_or(0)],
    )
}

fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
    ids.iter().copied().map(NodeId::new).collect()
}

#[test]
fn a_witness_turns_down_a_write_of_a_key_it_holds_another_of() {
    let mut pool = Pool::default();
    let term = Term::new(3);
    assert_eq!(
        pool.witness(write(1, &[b"a", b"b"]), term, Time::default()),
        Ok(term)
    );
    assert_eq!(
        pool.witness(write(2, &[b"b"]), Term::new(4), Time::default()),
        Err(FastId::new(7, 1))
    );
    assert_eq!(
        pool.witness(write(3, &[b"c"]), term, Time::default()),
        Ok(term)
    );
    // Sent again, a write keeps the term it was recorded in.
    assert_eq!(
        pool.witness(write(1, &[b"a", b"b"]), Term::new(5), Time::default()),
        Ok(term)
    );
    pool.forget(FastId::new(7, 1));
    assert!(!pool.holds(FastId::new(7, 1)));
    assert_eq!(
        pool.witness(write(2, &[b"b"]), Term::new(4), Time::default()),
        Ok(Term::new(4))
    );
}

#[test]
fn forgetting_one_write_keeps_the_keys_of_another() {
    let mut pool = Pool::default();
    pool.accept(write(1, &[b"a"]), Term::new(1), Time::default());
    pool.accept(write(2, &[b"a"]), Term::new(1), Time::default());
    pool.forget(FastId::new(7, 1));
    assert_eq!(
        pool.witness(write(3, &[b"a"]), Term::new(1), Time::default()),
        Err(FastId::new(7, 2))
    );
    pool.forget(FastId::new(7, 2));
    assert_eq!(
        pool.witness(write(3, &[b"a"]), Term::new(1), Time::default()),
        Ok(Term::new(1))
    );
}

#[test]
fn the_leader_records_anew_in_its_term() {
    let mut pool = Pool::default();
    let _witnessed = pool.witness(write(1, &[b"a"]), Term::new(1), Time::default());
    pool.accept(write(1, &[b"a"]), Term::new(2), Time::default());
    assert_eq!(
        pool.testimony(),
        [Testimony::new(write(1, &[b"a"]), Term::new(2))]
    );
}

#[test]
fn a_leader_takes_back_what_enough_of_its_voters_hold() {
    let voters = Members::new(nodes(&[1, 2, 3, 4, 5]), BTreeSet::new());
    let mut gathered = Gathered::default();
    let held = |seqs: &[u64]| -> Vec<Testimony> {
        seqs.iter()
            .map(|seq| Testimony::new(write(*seq, &[b"k"]), Term::new(1)))
            .collect()
    };
    gathered.take((NodeId::new(1), Disk::Kept), held(&[1, 2]));
    gathered.take((NodeId::new(2), Disk::Kept), held(&[1]));
    gathered.take((NodeId::new(3), Disk::Kept), held(&[3]));
    // Write 1 is held by two of the three, which is ⌈f/2⌉ + 1 for f = 2;
    // writes 2 and 3 by one each.
    let back: Vec<FastId> = gathered.recovered(&voters).iter().map(Fast::id).collect();
    assert_eq!(back, [FastId::new(7, 1)]);
}

#[test]
fn what_a_voter_noted_that_lost_something_counts_for_nothing() {
    let voters = Members::new(nodes(&[1, 2, 3]), BTreeSet::new());
    let once = || vec![Testimony::new(write(1, &[b"k"]), Term::new(1))];
    for (disk, back) in [(Disk::Lost, 0), (Disk::Kept, 1)] {
        let mut gathered = Gathered::default();
        gathered.take((NodeId::new(1), Disk::Kept), once());
        gathered.take((NodeId::new(2), disk), once());
        assert_eq!(gathered.recovered(&voters).len(), back, "{disk:?}");
    }
}

#[test]
fn under_a_joint_change_either_group_gives_a_write_back() {
    let old = Members::new(nodes(&[1, 2, 3]), BTreeSet::new());
    let joint = old.towards(nodes(&[3, 4, 5]), BTreeSet::new());
    let mut gathered = Gathered::default();
    let once = |seq| vec![Testimony::new(write(seq, &[b"k"]), Term::new(1))];
    gathered.take((NodeId::new(4), Disk::Kept), once(1));
    gathered.take((NodeId::new(5), Disk::Kept), once(1));
    gathered.take((NodeId::new(1), Disk::Kept), once(2));
    let back: Vec<FastId> = gathered
        .clone()
        .recovered(&joint)
        .iter()
        .map(Fast::id)
        .collect();
    assert_eq!(back, [FastId::new(7, 1)]);
    assert!(gathered.recovered(&old).is_empty());
}

#[test]
fn a_witness_tells_of_a_record_it_held_for_long_once_a_while() {
    let mut pool = Pool::default();
    let term = Term::new(2);
    let at = |millis| Time::from_millis(millis);
    let _first = pool.witness(write(1, &[b"a"]), term, at(10));
    let _second = pool.witness(write(2, &[b"b"]), term, at(20));
    assert!(pool.unheard(at(9), at(30)).is_empty(), "none that old");
    assert_eq!(
        pool.unheard(at(10), at(30)),
        [FastId::new(7, 1)],
        "the first"
    );
    assert_eq!(
        pool.unheard(at(20), at(40)),
        [FastId::new(7, 2)],
        "told of the first since"
    );
    assert_eq!(
        pool.unheard(at(30), at(50)),
        [FastId::new(7, 1)],
        "the first again, a while after"
    );
    for seq in 3..=70 {
        let _held = pool.witness(write(seq, &[&seq.to_le_bytes()]), term, at(60));
    }
    assert_eq!(
        pool.unheard(at(60), at(70)).len(),
        crate::message::MOST_UNHEARD,
        "so many at once"
    );
}

#[test]
fn a_leader_names_no_witnesses_when_it_needs_more_than_it_heard_from() {
    let heard = |ids: &[u64]| {
        ids.iter()
            .map(|id| (NodeId::new(*id), Incarnation::new(7)))
            .collect()
    };
    let named = Witnesses::of(heard(&[2, 3]), 2).expect("both are enough");
    assert_eq!((named.voters(), named.needed()), (&heard(&[2, 3]), 2));
    assert_eq!(Witnesses::of(heard(&[2]), 2), None);
    assert!(Witnesses::of(heard(&[]), 0).is_some(), "it votes alone");
}
