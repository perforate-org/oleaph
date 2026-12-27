//! Reads of a key at versions before its newest, at the ledger's height and
//! at the ones before.

use std::collections::BTreeSet;
use std::num::NonZeroU64;

use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardState;
use oleaph_storage::{KvState, Past, Retention, Version, WriteBatch};

use super::{block, command, every, one, only, shard, vouchers};
use crate::replica::Ledger;
use crate::replica::certified::{Claim, Keys, Unproved};
use crate::view::Height;

/// A ledger that keeps the last `kept` versions, after `heights` heights
/// that each did what `write` says of them, with the height, the attested
/// root and the version after each.
fn written(
    kept: u64,
    heights: u8,
    write: impl Fn(u8) -> WriteBatch,
) -> (Ledger, Vec<(Height, Digest, Version)>) {
    let kept = Retention::new(NonZeroU64::new(kept).unwrap());
    let mut ledger = Ledger::new(ShardState::new(shard(), KvState::new(kept)));
    let mut stood = Vec::new();
    for height in 1..=heights {
        let next = block(u64::from(height), vec![command(write(height), height)]);
        let _applied = ledger.apply(&next, &vouchers());
        assert_eq!(ledger.afresh(), ledger.attested(), "height {height}");
        let version = ledger.state().kv().version();
        stood.push((ledger.height(), ledger.attested(), version));
    }
    (ledger, stood)
}

#[test]
fn a_key_written_at_every_height_is_proved_at_the_ones_before() {
    for heights in 2..=30 {
        let (ledger, stood) = written(12, heights, |at| WriteBatch::new().put("a", [at]));
        for (written, (then, root, version)) in (1..).zip(&stood) {
            let claim = Claim::Keys(only(b"a"));
            let proof = ledger.prove_back(*then, &claim).unwrap();
            let is_held = written + 12 >= heights;
            assert!(proof.is_some() || !is_held, "{written} at {heights}");
            let read = proof.map(|proof| proof.keys(*root, *version, &only(b"a")));
            let held = Keys::Read(vec![(b"a".to_vec(), vec![written])]);
            assert!(read.is_none_or(|read| read.as_ref() == Ok(&held)));
            // The same as one of several keys, each on its own.
            let wanted = BTreeSet::from([b"a".to_vec(), b"b".to_vec()]);
            let several = Claim::Newest(wanted.clone());
            let newest = ledger.prove_back(*then, &several).unwrap();
            assert!(newest.is_some() || !is_held, "{written} at {heights}");
            let found = newest.map(|shown| shown.newest(*root, &wanted));
            assert!(found.is_none_or(|found| found == Ok(held)));
        }
    }
}

#[test]
fn a_read_of_one_key_among_others_that_go_is_proved_at_the_height_before() {
    // Each height writes a key and removes the one before it, which is
    // gone for good a few versions later.
    let step = |at: u8| WriteBatch::new().put([at], [at]).delete([at - 1]);
    let mut proved = 0;
    for heights in 2..=30 {
        let (ledger, stood) = written(3, heights, step);
        let (then, root, version) = stood[usize::from(heights) - 2];
        let proof = ledger.prove_back(then, &Claim::Keys(every())).unwrap();
        let proof = proof.unwrap_or_else(|| panic!("at {heights}"));
        let held = Keys::Read(vec![(vec![heights - 1], vec![heights - 1])]);
        assert_eq!(proof.keys(root, version, &every()), Ok(held));
        proved += 1;
    }
    assert_eq!(proved, 29);
}

#[test]
fn a_proof_of_a_key_is_no_longer_for_its_older_versions() {
    let size = |heights: u8| {
        let (ledger, _) = written(200, heights, |at| WriteBatch::new().put("a", [at; 100]));
        let now = ledger.prove_keys(&one(b"a")).unwrap();
        let before = Version::new(u64::from(heights >> 1));
        let past = ledger.prove_keys_at(&only(b"a"), before).unwrap();
        [now, past].map(|proof| {
            let mut out = Vec::new();
            proof.encode(&mut out).unwrap();
            out.len()
        })
    };
    let ([one_newest, _], [newest, older]) = (size(2), size(200));
    assert!(newest <= one_newest + 400, "{one_newest} to {newest}");
    assert!(older < newest + 1_000, "{newest} to {older}");
}

/// Whether `forge` of the proof of what `a`, written at versions 1 to 9
/// beside `b`, held at version 5 still proves something.
fn proves(forge: impl Fn(&Ledger, &mut Vec<Past>)) -> bool {
    let both = |at: u8| WriteBatch::new().put("a", [at]).put("b", [at | 0x80]);
    let (ledger, _) = written(100, 9, both);
    let at = Version::new(5);
    let mut proof = ledger.prove_keys_at(&only(b"a"), at).unwrap();
    forge(&ledger, &mut proof.leaves_mut().1.as_mut().unwrap().pasts);
    let read = proof.keys(ledger.attested(), at, &only(b"a"));
    assert!(!matches!(&read, Ok(held) if *held != Keys::Read(vec![(b"a".to_vec(), vec![5])])));
    read.is_ok()
}

/// What the proof of `key` at `at` shows of its older versions.
fn pasts(ledger: &Ledger, key: &[u8], at: u64) -> Vec<Past> {
    let mut proof = ledger.prove_keys_at(&only(key), Version::new(at)).unwrap();
    proof.leaves_mut().1.take().unwrap().pasts
}

#[test]
fn an_older_version_is_proved_by_itself_alone() {
    assert!(proves(|_, _| {}), "as it was made");
    assert!(!proves(|_, shown| shown.clear()), "without the version");
    assert!(
        !proves(|ledger, shown| *shown = pasts(ledger, b"a", 4)),
        "with the one before, which hides one between"
    );
    assert!(
        !proves(|ledger, shown| *shown = pasts(ledger, b"b", 5)),
        "with that of another key"
    );
    assert!(
        !proves(|ledger, shown| *shown = pasts(ledger, b"a", 0)),
        "with none, up to an earlier version"
    );
    assert!(
        !proves(|ledger, shown| shown.extend(pasts(ledger, b"a", 5))),
        "with one more"
    );
}

#[test]
fn a_state_holds_no_version_after_its_newest() {
    let (ledger, _) = written(100, 5, |at| WriteBatch::new().put("a", [at]));
    let proof = ledger.prove_keys(&one(b"a")).unwrap();
    let newest = Version::new(5);
    let held = Keys::Read(vec![(b"a".to_vec(), vec![5])]);
    assert_eq!(proof.keys(ledger.attested(), newest, &only(b"a")), Ok(held));
    // The same tree, of a state that says it is a version behind it.
    let mut behind = proof;
    behind.summary.version = Version::new(4);
    let root = behind.summary.attested(behind.roots);
    assert_eq!(
        behind.keys(root, Version::new(4), &only(b"a")),
        Err(Unproved::Content)
    );
}
