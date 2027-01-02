use oleaph_consensus::NodeId;
use oleaph_wal::{Lsn, Options, Start, Tidy, Wal};

use std::collections::BTreeSet;

use super::{Journal, JournalError, Left, Record, Recovered, Stretches};
use crate::core::{Ballot, Hard, Keeping, Recall, Write, WriteId};
use crate::log::{Base, Entry, Fast, FastId, Payload, Testimony};
use crate::members::Members;
use crate::position::{Incarnation, Index, Position, Term};

fn command(term: u64, byte: u8) -> Entry {
    Entry::new(Term::new(term), Payload::Command(vec![byte; 3].into()))
}

fn write(keep: u64, entries: Vec<Entry>) -> Write {
    Write::new(WriteId::first(), Index::new(keep), entries)
}

fn reopen(dir: &std::path::Path) -> Recovered {
    Journal::open(dir, Options::default()).unwrap().1
}

#[test]
fn a_journal_gives_back_the_last_hard_state_and_the_log_with_its_cuts() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, empty) = Journal::open(dir.path(), Options::default()).unwrap();
    assert_eq!(empty, Recovered::default(), "a new journal holds nothing");
    let blank = Entry::new(Term::new(1), Payload::Blank);
    let first = write(0, vec![blank.clone(), command(1, 1), command(1, 2)]);
    journal
        .write([
            Record::Hard(Hard::new(
                Term::new(1),
                Some(Ballot::new(NodeId::new(2), Incarnation::new(0))),
            )),
            Record::Write(&first),
        ])
        .unwrap();
    // A later leader cuts the last two and appends its own, after the
    // replica loosened, crashed and forgot.
    let loose = Hard::new(Term::new(2), None)
        .kept(Keeping::Loose, Recall::Forgetful)
        .incarnated(Incarnation::new(3));
    let (cut, more) = (write(1, vec![command(2, 3)]), write(2, vec![command(2, 4)]));
    journal
        .write([
            Record::Hard(loose),
            Record::Write(&cut),
            Record::Write(&more),
        ])
        .unwrap();
    journal.sync().unwrap();
    drop(journal);
    let recovered = reopen(dir.path());
    assert_eq!(
        recovered.hard, loose,
        "the last term, with no vote, loose, forgetful, in its incarnation"
    );
    assert_eq!(
        recovered.entries,
        vec![blank, command(2, 3), command(2, 4)],
        "the entries after the cut"
    );
}

#[test]
fn a_record_that_keeps_more_than_the_log_held_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let beyond = write(3, vec![command(1, 1)]);
    journal.write([Record::Write(&beyond)]).unwrap();
    journal.sync().unwrap();
    drop(journal);
    let refused = Journal::open(dir.path(), Options::default()).unwrap_err();
    assert!(
        matches!(refused, JournalError::Gap { keep, held, .. } if keep == Index::new(3) && held == Index::ZERO),
        "{refused}"
    );
}

#[test]
fn records_no_journal_writes_are_refused() {
    for (record, tag) in [(vec![8_u8], 8_u8), (vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 9], 9)] {
        let dir = tempfile::tempdir().unwrap();
        let (mut wal, _) = Wal::open(dir.path(), Options::default(), Start::Oldest, |_, _| {
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        let _range = wal.append_batch([record]).unwrap();
        drop(wal);
        let refused = Journal::open(dir.path(), Options::default()).unwrap_err();
        assert!(
            matches!(refused, JournalError::Record { reason: oleaph_codec::DecodeError::Tag(t), .. } if t == tag),
            "{refused}"
        );
    }
}

/// A command of `len` bytes, all alike.
fn long(len: usize) -> Entry {
    Entry::new(Term::new(1), Payload::Command(vec![7; len].into()))
}

#[test]
fn a_long_record_takes_less_than_it_holds_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let whole = write(0, vec![long(20_000), long(30_000)]);
    let restart = Record::Restart {
        hard: Hard::default(),
        base: &Base::default(),
        entries: whole.entries(),
        testimony: &[],
    };
    let more = write(2, vec![long(9_000)]);
    journal
        .write([Record::Write(&whole), restart, Record::Write(&more)])
        .unwrap();
    journal.sync().unwrap();
    for record in [Record::Write(&whole), restart] {
        let mut put = Vec::new();
        oleaph_wal::Payload::put(&record, &mut put).unwrap();
        assert!(put.len() < 500, "{} bytes", put.len());
    }
    drop(journal);
    assert_eq!(
        reopen(dir.path()).entries,
        [long(20_000), long(30_000), long(9_000)]
    );
}

/// `len` bytes that do not get shorter.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 1_u32;
    let noise = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    });
    noise.take(len).collect()
}

#[test]
fn a_record_is_packed_only_if_that_makes_it_shorter() {
    let put = |bytes: Vec<u8>| {
        let entry = Entry::new(Term::new(1), Payload::Command(bytes.into()));
        let mut put = b"before".to_vec();
        oleaph_wal::Payload::put(&Record::Write(&write(0, vec![entry])), &mut put).unwrap();
        put.split_off(6)
    };
    assert_eq!(put(vec![7; 3]).first(), Some(&super::WRITES), "short");
    assert_eq!(put(vec![7; 300]).first(), Some(&super::PACKED));
    let noise = noise(300);
    let kept = put(noise.clone());
    assert_eq!(kept.first(), Some(&super::WRITES));
    assert!(kept.ends_with(&noise), "nothing is lost");
}

#[test]
fn a_stretch_is_packed_as_soon_as_it_is_whole() {
    let mut out = vec![7; super::STRETCH];
    Stretches::from(0).passed(&mut out).unwrap();
    assert!(out.len() < super::STRETCH);
}

#[test]
fn the_end_of_a_record_is_packed_if_that_saves_more_than_its_length_takes() {
    let end = |mut out: Vec<u8>| {
        let plain = out.len();
        Stretches::from(0).end(&mut out).unwrap();
        out.len() < plain
    };
    assert!(!end(vec![7; super::LEAST_PACKED - 1]));
    assert!(end(vec![7; super::LEAST_PACKED]));
    // Noise, then as many bytes alike as make up for how the rest grew.
    let saves = |alike: usize| {
        let mut out = noise(super::LEAST_PACKED);
        out.resize(super::LEAST_PACKED + alike, 7);
        let saved = out.len().checked_sub(oleaph_packed::pack(&out).len());
        (saved, out)
    };
    let (_, even) = (0..100)
        .map(saves)
        .find(|(saved, _)| *saved == Some(size_of::<u32>()))
        .unwrap();
    assert!(!end(even));
}

#[test]
fn a_long_restart_is_packed_a_stretch_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, mut recovered) = Journal::open(dir.path(), Options::default()).unwrap();
    let entry = |byte| {
        let command = vec![byte; super::STRETCH.div_ceil(3)];
        Entry::new(Term::new(1), Payload::Command(command.into()))
    };
    recovered.entries = (0..10).map(entry).collect();
    let restart = Record::Restart {
        hard: recovered.hard,
        base: &recovered.base,
        entries: &recovered.entries,
        testimony: &[],
    };
    let mut put = Vec::new();
    oleaph_wal::Payload::put(&restart, &mut put).unwrap();
    assert!(put.capacity() < 3 * super::STRETCH, "{}", put.capacity());
    let mut reader = oleaph_codec::Reader::new(&put[1..]);
    let stretches = std::iter::from_fn(|| reader.bytes().ok()).count();
    assert_eq!(stretches, 4, "three entries each, and the last");
    journal.rewrite(&recovered).unwrap();
    drop(journal);
    let (_, again) = Journal::open(dir.path(), Options::default()).unwrap();
    assert_eq!(again.entries, recovered.entries);
}

#[test]
fn a_vote_survives_without_a_log() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let hard = Hard::new(
        Term::new(5),
        Some(Ballot::new(NodeId::new(3), Incarnation::new(0))),
    );
    journal.write([Record::Hard(hard)]).unwrap();
    journal.sync().unwrap();
    drop(journal);
    let recovered = reopen(dir.path());
    assert_eq!(recovered.hard, hard, "term and vote");
    assert!(recovered.entries.is_empty(), "and no entries");
}

/// What a replica the members left out keeps, and what its journal tells
/// of it before, then and once it holds a log again.
#[test]
fn a_replica_left_out_keeps_where_its_log_ended() {
    let dir = tempfile::tempdir().unwrap();
    let write_one = |record: Record<'_>| {
        let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
        journal.write([record]).unwrap();
        journal.sync().unwrap();
        drop(journal);
        reopen(dir.path())
    };
    let first = write(0, vec![command(1, 1), command(1, 2)]);
    let before = write_one(Record::Write(&first));
    assert_eq!(before.left(), Left::Never);
    let hard = Hard::new(
        Term::new(3),
        Some(Ballot::new(NodeId::new(2), Incarnation::new(0))),
    )
    .incarnated(Incarnation::new(4))
    .dropped(Position::new(Index::new(2), Term::new(1)), Index::new(7));
    let dropped = write_one(Record::Restart {
        hard,
        base: &Base::default(),
        entries: &[],
        testimony: &[],
    });
    assert_eq!(dropped.hard, hard, "all it must not forget");
    assert!(dropped.entries.is_empty(), "and no entries");
    assert_eq!(dropped.left(), Left::Now);
    let mut again = write_one(Record::Write(&first));
    assert_eq!(again.left(), Left::Before, "with entries");
    again.entries.clear();
    again.base = base(2);
    assert_eq!(again.left(), Left::Before, "or with a snapshot");
}

#[test]
fn a_power_loss_keeps_what_was_synced_and_nothing_after() {
    let dir = tempfile::tempdir().unwrap();
    oleaph_wal::disk::power_loss::watch(dir.path()).unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let synced = write(0, vec![command(1, 1)]);
    journal.write([Record::Write(&synced)]).unwrap();
    journal.sync().unwrap();
    let unsynced = write(1, vec![command(1, 2)]);
    journal.write([Record::Write(&unsynced)]).unwrap();
    drop(journal);
    oleaph_wal::disk::power_loss::lose(dir.path()).unwrap();
    assert_eq!(
        reopen(dir.path()).entries,
        vec![command(1, 1)],
        "the synced entry, not the one after it"
    );
}

/// The base of a snapshot of the first `upto` entries, of term 1, whose
/// last change named the voters 1 and 2 at index 1.
fn base(upto: u64) -> Base {
    let members = Members::new(
        BTreeSet::from([NodeId::new(1), NodeId::new(2)]),
        BTreeSet::new(),
    );
    Base::new(
        Position::new(Index::new(upto), Term::new(1)),
        Some((Index::new(1), members)),
    )
}

#[test]
fn a_restart_record_is_all_that_counts_with_the_writes_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let first = write(0, vec![command(1, 1), command(1, 2), command(1, 3)]);
    journal
        .write([
            Record::Hard(Hard::new(Term::new(1), None)),
            Record::Write(&first),
        ])
        .unwrap();
    let hard = Hard::new(
        Term::new(2),
        Some(Ballot::new(NodeId::new(1), Incarnation::new(0))),
    );
    let snapshot = base(2);
    let after = write(3, vec![command(2, 4)]);
    journal
        .write([
            Record::Restart {
                hard,
                base: &snapshot,
                entries: &[command(1, 3)],
                testimony: &[witnessed(2)],
            },
            Record::Write(&after),
            Record::Witness(&witnessed(3)),
        ])
        .unwrap();
    journal.sync().unwrap();
    drop(journal);
    let recovered = reopen(dir.path());
    assert_eq!(recovered.hard, hard, "the restart's term and vote");
    assert_eq!(recovered.base, snapshot, "its snapshot's base");
    assert_eq!(
        recovered.entries,
        vec![command(1, 3), command(2, 4)],
        "the entries after the snapshot, and the write after the restart"
    );
    assert_eq!(
        recovered.testimony,
        vec![witnessed(2), witnessed(3)],
        "the records the restart held, and the one after it"
    );
}

/// A record of the write `seq` on the fast path, in term 1.
fn witnessed(seq: u64) -> Testimony {
    Testimony::new(
        Fast::new(FastId::new(1, seq), [vec![1]], vec![2]),
        Term::new(1),
    )
}

#[test]
fn a_write_that_keeps_less_than_the_snapshot_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let snapshot = base(2);
    let inside = write(1, vec![command(1, 9)]);
    journal
        .write([
            Record::Restart {
                hard: Hard::default(),
                base: &snapshot,
                entries: &[],
                testimony: &[],
            },
            Record::Write(&inside),
        ])
        .unwrap();
    journal.sync().unwrap();
    drop(journal);
    let refused = Journal::open(dir.path(), Options::default()).unwrap_err();
    assert!(
        matches!(refused, JournalError::Gap { keep, held, .. } if keep == Index::new(1) && held == Index::new(2)),
        "{refused}"
    );
}

#[test]
fn a_synced_restart_lets_the_records_before_it_go() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = Options::default();
    options.segment_size = 64;
    let (mut journal, _) = Journal::open(dir.path(), options.clone()).unwrap();
    for byte in 0..8 {
        let more = write(u64::from(byte), vec![command(1, byte)]);
        journal.write([Record::Write(&more)]).unwrap();
        journal.sync().unwrap();
    }
    let files = || std::fs::read_dir(dir.path()).unwrap().count();
    let before = files();
    let snapshot = base(8);
    journal
        .write([Record::Restart {
            hard: Hard::default(),
            base: &snapshot,
            entries: &[],
            testimony: &[],
        }])
        .unwrap();
    assert!(files() >= before, "nothing goes before the sync");
    let segments = || {
        std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "wal")
            })
            .count()
    };
    let logged = segments();
    journal.sync().unwrap();
    assert!(
        segments() < logged,
        "the segments before the restart left the log"
    );
    while journal.tidy().unwrap() == Tidy::Untidy {}
    assert_eq!(journal.tidiness(), Tidy::Clean, "and went");
    assert!(files() < before, "the segments before the restart went");
    assert_eq!(journal.room(), Tidy::Untidy, "one is kept to write over");
    let kept = files();
    journal.rest().unwrap();
    assert_eq!(journal.room(), Tidy::Clean);
    while journal.tidy().unwrap() == Tidy::Untidy {}
    assert!(files() < kept, "until the journal rests");
    drop(journal);
    let recovered = Journal::open(dir.path(), options).unwrap().1;
    assert_eq!(recovered.base, snapshot, "the restart");
    assert!(recovered.entries.is_empty(), "and nothing after it");
}

#[test]
fn a_journal_is_read_from_its_restart_when_the_records_before_it_are_cut_anywhere() {
    let snapshot = base(18);
    let mut options = Options::default();
    options.segment_size = 200;
    // Each length of the records before ends elsewhere in a segment.
    for written in 1..=18 {
        let dir = tempfile::tempdir().unwrap();
        let (mut journal, _) = Journal::open(dir.path(), options.clone()).unwrap();
        for byte in 0..written {
            let more = write(u64::from(byte), vec![command(1, byte)]);
            let voted = Hard::new(
                Term::new(1),
                Some(Ballot::new(NodeId::new(9), Incarnation::new(0))),
            );
            journal
                .write([Record::Hard(voted), Record::Write(&more)])
                .unwrap();
        }
        let restart = Record::Restart {
            hard: Hard::default(),
            base: &snapshot,
            entries: &[],
            testimony: &[],
        };
        let after = write(18, vec![command(2, 1)]);
        journal.write([restart, Record::Write(&after)]).unwrap();
        journal.sync().unwrap();
        drop(journal);
        let recovered = Journal::open(dir.path(), options.clone()).unwrap().1;
        assert_eq!(recovered.hard, Hard::default(), "{written}: its vote");
        assert_eq!(recovered.base, snapshot, "{written}: its snapshot");
        assert_eq!(recovered.entries, [command(2, 1)], "{written}: the write");
    }
}

#[test]
fn a_journal_cut_with_no_restart_after_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = Options::default();
    options.segment_size = 64;
    let (mut journal, _) = Journal::open(dir.path(), options.clone()).unwrap();
    for byte in 0..4 {
        let more = write(u64::from(byte), vec![command(1, byte)]);
        journal.write([Record::Write(&more)]).unwrap();
        journal.sync().unwrap();
    }
    drop(journal);
    let mut segments: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "wal"))
        .collect();
    segments.sort();
    std::fs::remove_file(&segments[0]).unwrap();
    let refused = Journal::open(dir.path(), options).unwrap_err();
    assert!(
        matches!(refused, JournalError::Headless { first } if first > Lsn::new(1)),
        "{refused}"
    );
}

#[test]
fn entries_longer_together_than_a_record_of_the_log_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let long = |byte: u8| Entry::new(Term::new(1), Payload::Command(vec![byte; 40 << 20].into()));
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let first = write(0, vec![command(1, 1)]);
    let both = write(1, vec![long(1), long(2)]);
    journal
        .write([Record::Write(&first), Record::Write(&both)])
        .unwrap();
    journal.sync().unwrap();
    drop(journal);
    let kept = reopen(dir.path()).entries;
    assert!(
        kept == [command(1, 1), long(1), long(2)],
        "{} entries",
        kept.len()
    );
}

#[test]
fn a_long_restart_lets_the_records_before_its_first_piece_go_and_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = Options::default();
    options.segment_size = 64;
    let long = Entry::new(Term::new(1), Payload::Command(vec![7; 65 << 20].into()));
    let (mut journal, _) = Journal::open(dir.path(), options.clone()).unwrap();
    let first = write(0, vec![command(1, 1), command(1, 2)]);
    journal.write([Record::Write(&first)]).unwrap();
    let snapshot = base(2);
    journal
        .write([Record::Restart {
            hard: Hard::default(),
            base: &snapshot,
            entries: std::slice::from_ref(&long),
            testimony: &[],
        }])
        .unwrap();
    journal.sync().unwrap();
    drop(journal);
    let recovered = Journal::open(dir.path(), options).unwrap().1;
    assert_eq!(recovered.base, snapshot, "the restart");
    assert!(recovered.entries == [long], "and the entry after it");
}

#[test]
fn a_piece_of_a_record_that_never_began_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wal, _) = Wal::open(dir.path(), Options::default(), Start::Oldest, |_, _| {
        Ok::<(), std::io::Error>(())
    })
    .unwrap();
    let _range = wal.append_batch([[6_u8, 1]]).unwrap();
    drop(wal);
    let refused = Journal::open(dir.path(), Options::default()).unwrap_err();
    assert!(
        matches!(
            refused,
            JournalError::Record {
                reason: oleaph_codec::DecodeError::Invalid,
                ..
            }
        ),
        "{refused}"
    );
}

#[test]
fn a_recovered_log_tells_where_it_ends_and_what_it_holds() {
    let at = |index, term| Position::new(Index::new(index), Term::new(term));
    let mut recovered = Recovered {
        base: base(2),
        ..Recovered::default()
    };
    assert_eq!(recovered.ending(), at(2, 1), "with its snapshot");
    recovered.entries = vec![command(1, 1), command(2, 2)];
    assert_eq!(recovered.ending(), at(4, 2));
    for held in [at(1, 1), at(2, 1), at(3, 1), at(4, 2)] {
        assert!(recovered.holds(held), "{held:?}");
    }
    for other in [at(3, 2), at(4, 1), at(5, 2)] {
        assert!(!recovered.holds(other), "{other:?}");
    }
}
