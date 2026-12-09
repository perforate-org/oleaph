use oleaph_consensus::NodeId;
use oleaph_wal::{Options, Start, Wal};

use super::{Journal, JournalError, Record, Recovered};
use crate::core::{Hard, Write, WriteId};
use crate::log::{Entry, Payload};
use crate::position::{Index, Term};

fn command(term: u64, byte: u8) -> Entry {
    Entry::new(Term::new(term), Payload::Command(vec![byte; 3]))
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
            Record::Hard(Hard::new(Term::new(1), Some(NodeId::new(2)))),
            Record::Write(&first),
        ])
        .unwrap();
    // A later leader cuts the last two and appends its own.
    let (cut, more) = (write(1, vec![command(2, 3)]), write(2, vec![command(2, 4)]));
    journal
        .write([
            Record::Hard(Hard::new(Term::new(2), None)),
            Record::Write(&cut),
            Record::Write(&more),
        ])
        .unwrap();
    journal.sync().unwrap();
    drop(journal);
    let recovered = reopen(dir.path());
    assert_eq!(
        recovered.hard,
        Hard::new(Term::new(2), None),
        "the last term, with no vote"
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
    for (record, tag) in [(vec![7_u8], 7_u8), (vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 9], 9)] {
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

#[test]
fn a_vote_survives_without_a_log() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let hard = Hard::new(Term::new(5), Some(NodeId::new(3)));
    journal.write([Record::Hard(hard)]).unwrap();
    journal.sync().unwrap();
    drop(journal);
    let recovered = reopen(dir.path());
    assert_eq!(recovered.hard, hard, "term and vote");
    assert!(recovered.entries.is_empty(), "and no entries");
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
