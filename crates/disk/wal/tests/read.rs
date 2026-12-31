//! Reading one record of an open log, against real files.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::convert::Infallible;
use std::fs;
use std::path::Path;

use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_wal::{Corruption, Error, Integrity, InvalidFrame, Lsn, Options, Start, Wal};
use proptest::prelude::*;

/// How large the segments are: the marks in one are 256 KiB apart, so
/// each holds a few.
const SEGMENT: u64 = 1 << 20;

fn options(integrity: Integrity) -> Options {
    let mut options = Options::default();
    options.segment_size = SEGMENT;
    options.integrity = integrity;
    options
}

fn signed() -> Integrity {
    Integrity::Signed(SigningKey::from_seed(Algorithm::Ed25519, [1; 32]))
}

fn open(dir: &Path, integrity: Integrity) -> Wal {
    let start = Start::Oldest;
    let (wal, _) = Wal::open(dir, options(integrity), start, |_, _| {
        Ok::<(), Infallible>(())
    })
    .unwrap();
    wal
}

/// Record `lsn` of the tests: of no two the same, and of many lengths.
fn payload(lsn: u64) -> Vec<u8> {
    let len = usize::try_from(lsn.wrapping_mul(7919) % 40_000).unwrap();
    let mut payload = lsn.to_le_bytes().to_vec();
    payload.resize(len.max(8), lsn.to_le_bytes()[0]);
    payload
}

fn held(wal: &Wal, lsns: impl IntoIterator<Item = u64>) -> Vec<Option<Vec<u8>>> {
    let read = |lsn| wal.read(Lsn::new(lsn)).unwrap();
    lsns.into_iter().map(read).collect()
}

/// The records of `wal` from `lsn` on, read in a row.
fn from(wal: &Wal, first: u64) -> Vec<(u64, Vec<u8>)> {
    let records = wal.view().records(Lsn::new(first));
    let records = records.map(Result::unwrap);
    records.map(|(lsn, payload)| (lsn.get(), payload)).collect()
}

/// Writes records 1 to 200, five a batch, and checks that each reads
/// back, from the log that wrote them and from one opened after.
fn each_reads_back(integrity: &Integrity) {
    let dir = tempfile::tempdir().unwrap();
    let mut wal = open(dir.path(), integrity.clone());
    let lsns: Vec<u64> = (1..=200).collect();
    for batch in lsns.chunks(5) {
        let batch = batch.iter().map(|lsn| payload(*lsn));
        let _written = wal.write_batch(batch).unwrap();
    }
    let all: Vec<_> = (1..=200).map(|lsn| Some(payload(lsn))).collect();
    assert_eq!(held(&wal, 1..=200), all, "before they are synced");
    assert_eq!(held(&wal, [0, 201]), [None, None], "none such");
    let after = |first| -> Vec<_> { (first..=200).map(|lsn| (lsn, payload(lsn))).collect() };
    for first in [0, 1, 2, 77, 120, 200, 201] {
        assert_eq!(from(&wal, first), after(first.max(1)), "in a row");
    }
    let view = wal.view();
    wal.sync().unwrap();
    drop(wal);

    let mut again = open(dir.path(), integrity.clone());
    assert_eq!(held(&again, 1..=200), all, "opened again");
    let _written = again.append_batch([payload(201)]).unwrap();
    assert_eq!(held(&again, [201]), [Some(payload(201))], "written since");
    assert_eq!(view.clone().records(Lsn::new(199)).count(), 2, "not there");
    assert!(again.purge_through(Lsn::new(100)).unwrap() > 0, "purges");
    let first = (1..=201).find(|lsn| again.read(Lsn::new(*lsn)).unwrap().is_some());
    let first = first.unwrap();
    assert!(first > 1 && first <= 101, "keeps what it was told to");
    let gone = view.records(Lsn::ZERO).next();
    assert!(
        matches!(gone, Some(Err(Error::Io(_)))),
        "gone with the log's"
    );
    assert_eq!(from(&again, 0).len(), (first..=201).count(), "all it keeps");
    assert_eq!(
        held(&again, [first, 150]),
        [first, 150].map(|lsn| Some(payload(lsn))),
        "those kept"
    );
}

#[test]
fn a_record_reads_back() {
    each_reads_back(&Integrity::Checksum);
}

#[test]
fn a_record_of_a_signed_log_reads_back_without_its_seal() {
    each_reads_back(&signed());
}

#[test]
fn records_synced_one_by_one_read_in_a_row() {
    let dir = tempfile::tempdir().unwrap();
    let mut wal = open(dir.path(), Integrity::Checksum);
    // The log marks each sync in front of what comes after it.
    for lsn in 1..=9 {
        let _written = wal.append_batch([payload(lsn)]).unwrap();
    }
    for first in [1, 2, 9] {
        let after: Vec<_> = (first..=9).map(|lsn| (lsn, payload(lsn))).collect();
        assert_eq!(from(&wal, first), after, "from {first}");
    }
    let all: Vec<_> = (1..=9).map(|lsn| Some(payload(lsn))).collect();
    assert_eq!(held(&wal, 1..=9), all, "one by one");
}

#[test]
fn a_record_damaged_since_is_no_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut wal = open(dir.path(), Integrity::Checksum);
    let _written = wal.append_batch([b"one", b"two"]).unwrap();
    let path = dir.path().join("00000000000000000001.wal");
    let whole = fs::read(&path).unwrap();
    let damaged = |at: usize| {
        let mut bytes = whole.clone();
        bytes[at] ^= 1;
        fs::write(&path, bytes).unwrap();
        wal.read(Lsn::new(2))
    };
    // A header of 28 bytes, then frames of a header of 16 and 3 bytes.
    let (second, lsn, payload) = (47, 47 + 8, 47 + 16);
    assert!(
        matches!(
            damaged(payload),
            Err(Error::Corrupt {
                offset: 47,
                reason: Corruption::Frame(InvalidFrame::ChecksumMismatch),
                ..
            })
        ),
        "its bytes"
    );
    let found = Lsn::new(3);
    assert!(
        matches!(
            damaged(lsn),
            Err(Error::Corrupt { offset: 47, reason: Corruption::LsnMismatch { expected, found: other }, .. })
                if expected == Lsn::new(2) && other == found
        ),
        "its position"
    );
    assert!(
        matches!(
            damaged(0),
            Err(Error::Corrupt {
                offset: 0,
                reason: Corruption::BadHeader,
                ..
            })
        ),
        "the segment's header"
    );
    assert!(damaged(second + 3).is_err(), "its length");
    fs::write(&path, &whole).unwrap();
    assert_eq!(
        held(&wal, [1, 2]),
        [Some(b"one".to_vec()), Some(b"two".to_vec())]
    );
}

#[test]
fn a_record_far_into_a_segment_is_found_without_those_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut wal = open(dir.path(), Integrity::Checksum);
    for lsn in 1..=9 {
        let _written = wal.append_batch([vec![lsn; 100_000]]).unwrap();
    }
    let path = dir.path().join("00000000000000000001.wal");
    let whole = fs::read(&path).unwrap();
    // The length of the first record, right after the segment's header
    // of 28 bytes.
    let mut damaged = whole.clone();
    if let Some(length) = damaged.get_mut(29) {
        *length ^= 1;
    }
    let last = Lsn::new(9);
    let found = Some(vec![9; 100_000]);
    fs::write(&path, &damaged).unwrap();
    assert!(wal.read(Lsn::new(2)).is_err(), "found after the first");
    assert_eq!(wal.read(last).unwrap(), found, "by the log that wrote it");
    fs::write(&path, &whole).unwrap();
    drop(wal);
    let again = open(dir.path(), Integrity::Checksum);
    fs::write(&path, &damaged).unwrap();
    assert_eq!(again.read(last).unwrap(), found, "by one opened after");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Whatever the batches, a record reads back as it was written.
    #[test]
    fn records_of_any_batches_read_back(
        batches in proptest::collection::vec(
            proptest::collection::vec(0_usize..200_000, 1..5),
            1..20,
        ),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut wal = open(dir.path(), Integrity::Checksum);
        let mut written = Vec::new();
        for lens in batches {
            let batch: Vec<Vec<u8>> = lens.iter().map(|len| vec![7; *len]).collect();
            let _written = wal.write_batch(&batch).unwrap();
            written.extend(batch.into_iter().map(Some));
        }
        let lsns = || 1..=u64::try_from(written.len()).unwrap();
        prop_assert!(held(&wal, lsns()) == written, "as written");
        wal.sync().unwrap();
        drop(wal);
        prop_assert!(held(&open(dir.path(), Integrity::Checksum), lsns()) == written, "opened again");
    }
}
