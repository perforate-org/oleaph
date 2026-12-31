//! Damage to records the disk held, told from the torn end of a log, and
//! a log opened up to it.
#![expect(
    clippy::unwrap_used,
    clippy::shadow_unrelated,
    reason = "test code: a failure should panic with context"
)]

use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};

use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_wal::{
    Corruption, Error, Integrity, Lsn, OnDamage, Options, RecoveryReport, Start, TailDamage, Wal,
};
use proptest::prelude::*;

type Records = Vec<(u64, Vec<u8>)>;

/// Segments of `size` bytes, and what to do about damage.
fn options(size: u64, on_damage: OnDamage) -> Options {
    let mut options = Options::default();
    options.segment_size = size;
    options.on_damage = on_damage;
    options
}

const LARGE: u64 = 1 << 20;

fn open(dir: &Path, options: Options) -> Result<(Wal, Records, RecoveryReport), Error> {
    let mut records = Vec::new();
    let (wal, report) = Wal::open(dir, options, Start::Oldest, |lsn, payload| {
        records.push((lsn.get(), payload.to_vec()));
        Ok::<(), Infallible>(())
    })?;
    Ok((wal, records, report))
}

fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .collect();
    paths.sort();
    paths
}

/// Flips a bit of the first `what` in the file at `path`.
fn flip(path: &Path, what: &[u8]) {
    let mut bytes = fs::read(path).unwrap();
    let at = bytes.windows(what.len()).position(|part| part == what);
    if let Some(byte) = bytes.get_mut(at.unwrap()) {
        *byte ^= 1;
    }
    fs::write(path, bytes).unwrap();
}

/// A log in `dir` of the records `one` to `five`, each synced before the
/// next is written.
fn five(dir: &Path, options: Options) -> Wal {
    let (mut wal, _, _) = open(dir, options).unwrap();
    for payload in ["one", "two", "three", "four", "five"] {
        let _range = wal.append_batch([payload]).unwrap();
    }
    wal
}

const fn lost(error: &Error) -> Option<u64> {
    if let Error::Corrupt {
        reason: Corruption::Lost { lsn },
        ..
    } = error
    {
        Some(lsn.get())
    } else {
        None
    }
}

#[test]
fn a_synced_record_damaged_before_others_is_no_torn_end() {
    let signed = SigningKey::from_seed(Algorithm::Ed25519, [7; 32]);
    for integrity in [Integrity::Checksum, Integrity::Signed(signed)] {
        let dir = tempfile::tempdir().unwrap();
        let mut refuse = options(LARGE, OnDamage::Refuse);
        refuse.integrity = integrity;
        drop(five(dir.path(), refuse.clone()));
        let segment = files(dir.path(), "wal").remove(0);
        flip(&segment, b"three");
        let damaged = fs::read(&segment).unwrap();
        let error = open(dir.path(), refuse).unwrap_err();
        assert_eq!(lost(&error), Some(3), "{error}");
        assert_eq!(fs::read(&segment).unwrap(), damaged, "left as it was");
    }
}

#[test]
fn a_part_of_a_synced_log_blanked_or_cut_out_is_damage() {
    // As a write the disk lost would leave it, and one that went astray.
    let end = *b"OLWL end mark\0\0\0";
    for with in [[0; 16], end] {
        let dir = tempfile::tempdir().unwrap();
        drop(five(dir.path(), options(LARGE, OnDamage::Refuse)));
        let segment = files(dir.path(), "wal").remove(0);
        let mut bytes = fs::read(&segment).unwrap();
        let at = bytes.windows(3).position(|part| part == b"two").unwrap();
        bytes[at - 16..at].copy_from_slice(&with);
        fs::write(&segment, bytes).unwrap();
        let error = open(dir.path(), options(LARGE, OnDamage::Refuse)).unwrap_err();
        assert_eq!(lost(&error), Some(2), "{error}");
    }
}

#[test]
fn the_last_record_counts_as_synced_once_the_log_settled() {
    for settled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut wal = five(dir.path(), options(LARGE, OnDamage::Refuse));
        if settled {
            wal.settle().unwrap();
            let once = fs::read(&files(dir.path(), "wal")[0]).unwrap();
            wal.settle().unwrap();
            let twice = fs::read(&files(dir.path(), "wal")[0]).unwrap();
            assert_eq!(once, twice, "said once");
        }
        drop(wal);
        flip(&files(dir.path(), "wal")[0], b"five");
        match open(dir.path(), options(LARGE, OnDamage::Refuse)) {
            Err(error) => assert_eq!((lost(&error), settled), (Some(5), true), "{error}"),
            Ok((_, records, report)) => {
                assert!(!settled, "only a guess before");
                assert_eq!(records.len(), 4);
                assert!(matches!(
                    report.truncated_tail.unwrap().damage,
                    TailDamage::Frame(_)
                ));
            }
        }
    }
}

#[test]
fn a_record_never_synced_may_tear_before_others() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wal, _, _) = open(dir.path(), options(LARGE, OnDamage::Refuse)).unwrap();
    let _range = wal.append_batch(["one"]).unwrap();
    for payload in ["two", "three"] {
        let _range = wal.write_batch([payload]).unwrap();
    }
    wal.settle().unwrap();
    drop(wal);
    flip(&files(dir.path(), "wal")[0], b"two");
    let (_, records, report) = open(dir.path(), options(LARGE, OnDamage::Refuse)).unwrap();
    assert_eq!(records, [(1, b"one".to_vec())], "up to the tear");
    assert!(report.truncated_tail.is_some(), "torn");
    assert_eq!(report.damage, None, "not damaged");
}

#[test]
fn a_record_that_holds_what_reads_as_a_mark_vouches_for_nothing() {
    let elsewhere = tempfile::tempdir().unwrap();
    let mut wal = five(elsewhere.path(), options(LARGE, OnDamage::Refuse));
    wal.settle().unwrap();
    drop(wal);
    let marks = fs::read(&files(elsewhere.path(), "wal")[0]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (mut wal, _, _) = open(dir.path(), options(LARGE, OnDamage::Refuse)).unwrap();
    let _range = wal.write_batch([b"torn".as_slice(), &marks]).unwrap();
    drop(wal);
    flip(&files(dir.path(), "wal")[0], b"torn");
    let (_, records, report) = open(dir.path(), options(LARGE, OnDamage::Refuse)).unwrap();
    assert!(records.is_empty(), "nothing before the tear");
    assert!(report.truncated_tail.is_some(), "torn");
}

#[test]
fn a_log_opened_up_to_its_damage_goes_on_there() {
    // In the newest segment, and with a segment for each record.
    for (size, kept, aside) in [(LARGE, 1, 1), (1, 3, 3)] {
        let dir = tempfile::tempdir().unwrap();
        drop(five(dir.path(), options(size, OnDamage::Refuse)));
        let damaged = files(dir.path(), "wal");
        let holds = |path: &&PathBuf| {
            let bytes = fs::read(path).unwrap();
            bytes.windows(5).any(|part| part == b"three")
        };
        let third = damaged.iter().find(holds).unwrap().clone();
        flip(&third, b"three");
        let (mut wal, records, report) =
            open(dir.path(), options(size, OnDamage::SetAside)).unwrap();
        assert_eq!(records, [(1, b"one".to_vec()), (2, b"two".to_vec())]);
        let damage = report.damage.unwrap();
        assert_eq!(damage.segment, third, "where");
        assert_eq!(report.truncated_tail, None, "not torn");
        assert_eq!(wal.next_lsn(), Lsn::new(3), "goes on there");
        assert_eq!(files(dir.path(), "wal").len(), kept, "in the log");
        assert_eq!(files(dir.path(), "damaged").len(), aside, "to look into");

        let _range = wal.append_batch(["again"]).unwrap();
        drop(wal);
        let (_, records, report) = open(dir.path(), options(size, OnDamage::Refuse)).unwrap();
        assert_eq!(records.last(), Some(&(3, b"again".to_vec())), "written");
        assert_eq!((report.damage, report.truncated_tail), (None, None));
    }
}

#[test]
fn a_segment_with_a_damaged_header_or_gone_is_left_out() {
    for gone in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        drop(five(dir.path(), options(1, OnDamage::Refuse)));
        let third = files(dir.path(), "wal").remove(2);
        if gone {
            fs::remove_file(&third).unwrap();
        } else {
            flip(&third, b"OLWL");
        }
        let (mut wal, records, report) = open(dir.path(), options(1, OnDamage::SetAside)).unwrap();
        assert_eq!(records.len(), 2, "those before it");
        assert_eq!(report.damage.unwrap().offset, 0, "all of it");
        let _range = wal.append_batch(["again"]).unwrap();
        drop(wal);
        let (_, records, _) = open(dir.path(), options(1, OnDamage::Refuse)).unwrap();
        assert_eq!(records.last(), Some(&(3, b"again".to_vec())), "goes on");
    }
}

#[test]
fn a_log_damaged_at_its_start_opens_empty_where_it_began() {
    let dir = tempfile::tempdir().unwrap();
    drop(five(dir.path(), options(LARGE, OnDamage::Refuse)));
    flip(&files(dir.path(), "wal")[0], b"OLWL");
    let (wal, records, report) = open(dir.path(), options(LARGE, OnDamage::SetAside)).unwrap();
    assert!(records.is_empty(), "nothing before it");
    assert_eq!(wal.next_lsn(), Lsn::new(1), "from its first record on");
    assert_eq!(report.damage.unwrap().reason, Corruption::BadHeader);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever byte of a log whose every record was synced changes, it
    /// never opens without one of its records, but for the last batch
    /// before it settled.
    #[test]
    fn no_synced_record_goes_unnoticed(
        batches in proptest::collection::vec(1_usize..4, 1..6),
        size in prop_oneof![Just(LARGE), Just(1_u64)],
        byte in any::<proptest::sample::Index>(),
        file in any::<proptest::sample::Index>(),
        bit in 0_u8..8,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (mut wal, _, _) = open(dir.path(), options(size, OnDamage::Refuse)).unwrap();
        for batch in &batches {
            let payloads = vec![b"payload"; *batch];
            let _range = wal.append_batch(payloads).unwrap();
        }
        wal.settle().unwrap();
        drop(wal);
        let path = file.get(&files(dir.path(), "wal")).clone();
        let mut bytes = fs::read(&path).unwrap();
        let at = byte.index(bytes.len());
        bytes[at] ^= 1_u8 << bit;
        fs::write(&path, bytes).unwrap();
        let count: usize = batches.iter().sum();
        match open(dir.path(), options(size, OnDamage::Refuse)) {
            // The byte was of the end mark, of a sync mark that says no
            // more than a later one, or of zeros written ahead.
            Ok((_, records, _)) => prop_assert_eq!(records.len(), count, "byte {}", at),
            Err(Error::Corrupt { .. }) => {
                let (_, records, report) =
                    open(dir.path(), options(size, OnDamage::SetAside)).unwrap();
                prop_assert!(report.damage.is_some());
                prop_assert!(records.len() <= count);
            }
            Err(error) => prop_assert!(false, "{}", error),
        }
    }
}

#[test]
fn a_log_opened_otherwise_than_it_was_written_is_never_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    drop(five(dir.path(), options(1 << 20, OnDamage::Refuse)));
    let segment = files(dir.path(), "wal").remove(0);
    let held = fs::read(&segment).unwrap();
    let mut signed = options(1 << 20, OnDamage::SetAside);
    signed.integrity = Integrity::Signed(SigningKey::from_seed(Algorithm::Ed25519, [1; 32]));
    let refused = open(dir.path(), signed).unwrap_err();
    assert!(matches!(refused, Error::Corrupt { .. }), "{refused}");
    assert_eq!(fs::read(&segment).unwrap(), held);
}
