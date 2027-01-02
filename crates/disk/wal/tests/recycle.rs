//! Spare segments: kept when purged, written over by new segments, and
//! read back past what they held before.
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
    At as _, Error, Integrity, Lsn, Options, Protection, RecoveryReport, Start, Tidy, Wal,
};
use proptest as _;

type Records = Vec<(u64, Vec<u8>)>;

/// Segments that fill with a record or two, and one spare.
fn options() -> Options {
    let mut options = Options::default();
    options.segment_size = 64;
    options.spares = 1;
    options
}

fn open(dir: &Path, options: Options, after: u64) -> Result<(Wal, Records, RecoveryReport), Error> {
    let mut records = Vec::new();
    let (wal, report) = Wal::open(
        dir,
        options,
        Start::After(Lsn::new(after)),
        |lsn, payload| {
            records.push((lsn.get(), payload.to_vec()));
            Ok::<(), Infallible>(())
        },
    )?;
    Ok((wal, records, report))
}

/// The files in `dir` that end in `.<extension>`, sorted.
fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .collect();
    paths.sort();
    paths
}

fn append(wal: &mut Wal, records: &mut Records, payloads: &[&[u8]]) {
    let range = wal.append_batch(payloads).unwrap().unwrap();
    for (lsn, payload) in (range.first().get()..).zip(payloads) {
        records.push((lsn, payload.to_vec()));
    }
}

/// A log whose first segment, two records of 100 bytes, was purged and
/// kept as a spare, with the records after it.
fn spared(dir: &Path, options: Options) -> (Wal, Records) {
    let (mut wal, _, _) = open(dir, options, 0).unwrap();
    let mut written = Records::new();
    append(&mut wal, &mut written, &[&[1; 100], &[2; 100]]);
    append(&mut wal, &mut written, &[&[3; 100]]);
    assert_eq!(wal.purge_through(Lsn::new(2)).unwrap(), 1, "the first");
    assert_eq!(files(dir, "spare").len(), 1, "kept");
    assert_eq!(wal.tidiness(), Tidy::Clean, "nothing to remove");
    let kept = written.split_off(2);
    (wal, kept)
}

#[test]
fn a_new_segment_is_written_over_a_spare_and_read_back_up_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wal, mut written) = spared(dir.path(), options());
    let spare = fs::metadata(&files(dir.path(), "spare")[0]).unwrap().len();
    append(&mut wal, &mut written, &[b"small"]);
    assert!(files(dir.path(), "spare").is_empty(), "taken");
    let recycled = files(dir.path(), "wal").pop().unwrap();
    assert_eq!(
        fs::metadata(&recycled).unwrap().len(),
        spare,
        "written over"
    );
    append(&mut wal, &mut written, &[b"in the same segment"]);
    // The next roll leaves the segment written over behind, older.
    append(&mut wal, &mut written, &[&[4; 100]]);
    assert_eq!(files(dir.path(), "wal").len(), 3, "a segment made anew");
    drop(wal);

    let (mut wal, records, report) = open(dir.path(), options(), 2).unwrap();
    assert_eq!(records, written, "every record, and only those");
    assert_eq!(report.truncated_tail, None, "nothing damaged");
    append(&mut wal, &mut written, &[b"after"]);
    drop(wal);
    let (_, records, _) = open(dir.path(), options(), 2).unwrap();
    assert_eq!(records, written, "and on");
}

#[test]
fn a_frame_left_from_before_past_a_lost_end_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wal, mut written) = spared(dir.path(), options());
    let spare = files(dir.path(), "spare").pop().unwrap();
    let before = fs::read(&spare).unwrap();
    // A record as long as each of the spare's, so that the new frame ends
    // where the spare's second one starts.
    append(&mut wal, &mut written, &[&[5; 100]]);
    drop(wal);
    let recycled = files(dir.path(), "wal").pop().unwrap();
    let end = 28 + 116;
    let file = fs::OpenOptions::new().write(true).open(&recycled).unwrap();
    // The crash lost the end mark: the spare's second frame shows.
    file.write_all_at(&before[end..end + 16], u64::try_from(end).unwrap())
        .unwrap();

    let (_, records, report) = open(dir.path(), options(), 2).unwrap();
    assert_eq!(records, written, "the old frame is not a record");
    assert_eq!(report.truncated_tail, None, "nor damage");
}

#[test]
fn segments_purged_past_the_most_kept_go() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wal, _) = spared(dir.path(), options());
    let mut written = Records::new();
    append(&mut wal, &mut written, &[&[4; 100]]);
    append(&mut wal, &mut written, &[&[5; 100]]);
    assert_eq!(wal.purge_through(Lsn::new(4)).unwrap(), 2, "two more");
    assert_eq!(files(dir.path(), "spare").len(), 1, "one kept");
    assert_eq!(files(dir.path(), "purged").len(), 1, "one to go");
}

#[test]
fn spares_past_the_most_kept_are_purged_on_opening() {
    let dir = tempfile::tempdir().unwrap();
    let (wal, written) = spared(dir.path(), options());
    drop(wal);
    let mut none = options();
    none.spares = 0;
    let (mut wal, records, _) = open(dir.path(), none, 2).unwrap();
    assert_eq!(records, written, "the log is as it was");
    assert!(files(dir.path(), "spare").is_empty(), "no spare");
    assert_eq!(files(dir.path(), "purged").len(), 1, "purged");
    while wal.tidy().unwrap() == Tidy::Untidy {}
    assert!(files(dir.path(), "purged").is_empty(), "removed");
}

/// A key of Ed25519, so the frames below have the sizes they count on.
fn key() -> SigningKey {
    SigningKey::from_seed(Algorithm::Ed25519, [7; 32])
}

#[test]
fn a_signed_segment_is_written_over_a_checksummed_spare() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = options();
    options.integrity = Integrity::Keyed(key());
    let (mut wal, mut written) = spared(dir.path(), options.clone());
    wal.protect(Protection::Signature).unwrap();
    append(&mut wal, &mut written, &[b"signed"]);
    append(&mut wal, &mut written, &[b"and on"]);
    assert!(files(dir.path(), "spare").is_empty(), "taken");
    drop(wal);
    let (_, records, report) = open(dir.path(), options, 2).unwrap();
    assert_eq!(records, written, "every record");
    assert_eq!(report.truncated_tail, None, "nothing damaged");
}

#[test]
fn a_frame_left_from_before_inside_a_batch_cuts_the_batch_off() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = options();
    options.integrity = Integrity::Keyed(key());
    let (mut wal, written) = spared(dir.path(), options.clone());
    let before = fs::read(files(dir.path(), "spare").pop().unwrap()).unwrap();
    wal.protect(Protection::Signature).unwrap();
    let _: Option<_> = wal.append_batch([&[6; 100][..], b"signs it"]).unwrap();
    drop(wal);
    let recycled = files(dir.path(), "wal").pop().unwrap();
    // The crash lost all of the batch after its first, linked, record (a
    // signed header, then a frame of 100 bytes and a 33-byte link), and
    // the spare's first frame shows there.
    let file = fs::OpenOptions::new().write(true).open(&recycled).unwrap();
    file.write_all_at(&before[28..144], 60 + 16 + 100 + 33)
        .unwrap();

    let (_, records, report) = open(dir.path(), options, 2).unwrap();
    assert_eq!(records, written, "the batch is not read");
    assert_eq!(
        report.truncated_tail.map(|tail| tail.damage),
        Some(oleaph_wal::TailDamage::Unsigned),
        "its signature is lost"
    );
}

//= docs/cluster.md#disk
//# A shard that nobody writes to gives back what its log does not need
#[test]
fn a_log_at_rest_holds_no_more_than_its_records() {
    let dir = tempfile::tempdir().unwrap();
    let mut large = options();
    large.segment_size = 4 << 20;
    let (mut wal, _, _) = open(dir.path(), large.clone(), 0).unwrap();
    let mut written = Records::new();
    append(&mut wal, &mut written, &[&vec![1; 4 << 20]]);
    append(&mut wal, &mut written, &[b"over the first"]);
    assert_eq!(wal.room(), Tidy::Clean, "zeros ahead of a write are few");
    assert_eq!(wal.purge_through(Lsn::new(1)).unwrap(), 1);
    assert_eq!(wal.room(), Tidy::Untidy, "a spare");
    append(&mut wal, &mut written, &[&vec![2; 4 << 20]]);
    append(&mut wal, &mut written, &[b"over the spare"]);
    assert_eq!(wal.purge_through(Lsn::new(3)).unwrap(), 1);

    wal.rest().unwrap();
    assert_eq!(wal.room(), Tidy::Clean);
    while wal.tidy().unwrap() == Tidy::Untidy {}
    let held = fs::read_dir(dir.path()).unwrap();
    let held: u64 = held
        .map(|file| file.unwrap().metadata().unwrap().len())
        .sum();
    assert!(held < 100, "{held} bytes");
    written.drain(..3).for_each(drop);
    append(&mut wal, &mut written, &[b"and on"]);
    drop(wal);
    let (_, records, report) = open(dir.path(), large, 3).unwrap();
    assert_eq!(records, written);
    assert_eq!(report.truncated_tail, None);
}

#[test]
fn a_record_that_stands_for_those_before_it_parts_from_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut long = options();
    long.segment_size = 800;
    let (mut wal, _, _) = open(dir.path(), long, 0).unwrap();
    let mut written = Records::new();
    wal.part().unwrap();
    append(&mut wal, &mut written, &[b"a few"]);
    wal.part().unwrap();
    assert_eq!(files(dir.path(), "wal").len(), 1, "it is short");
    append(&mut wal, &mut written, &[&[1; 100]]);
    wal.part().unwrap();
    append(&mut wal, &mut written, &[b"stands for them"]);
    assert_eq!(files(dir.path(), "wal").len(), 2);
    assert_eq!(wal.purge_through(Lsn::new(2)).unwrap(), 1, "all before it");
}

#[test]
fn a_segment_an_eighth_full_is_parted_from() {
    // Where the first record of the log ends, and how many segments it and
    // the next lie in, if they part, where a segment takes `size` bytes.
    let parted = |size| {
        let dir = tempfile::tempdir().unwrap();
        let mut long = options();
        long.segment_size = size;
        let (mut wal, _, _) = open(dir.path(), long, 0).unwrap();
        let mut written = Records::new();
        append(&mut wal, &mut written, &[&[1; 100]]);
        let bytes = fs::read(&files(dir.path(), "wal")[0]).unwrap();
        let payload = bytes.windows(100).position(|held| held == [1; 100]);
        wal.part().unwrap();
        append(&mut wal, &mut written, &[b"next"]);
        let end = u64::try_from(payload.unwrap() + 100).unwrap();
        (end, files(dir.path(), "wal").len())
    };
    let (taken, _) = parted(400);
    assert_eq!(parted(8 * taken).1, 2, "{taken} bytes");
    assert_eq!(parted(8 * taken + 1).1, 1);
}
