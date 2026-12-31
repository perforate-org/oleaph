//! Opens a journal whose disk lost records it had synced.

use std::io;
use std::path::{Path, PathBuf};

use oleaph_wal::{Error, OnDamage, Options, disk};

use super::{Journal, JournalError, Record, Recovered};
use crate::core::{Hard, Recall};
use crate::position::Incarnation;

/// Beside the segments while the journal does not say yet that it lost
/// records.
const LOST: &str = "lost";

/// Opens the journal in `dir` as [`Journal::open`] does, and as well when
/// its disk lost records it had synced.
///
/// The replica then has what is left, and goes on in `incarnation`, one it
/// was never in, with [`Recall::Lost`](crate::Recall::Lost). One whose
/// journal held nothing goes on in `incarnation` too, as
/// [`Recall::Empty`](crate::Recall::Empty). The journal holds as much,
/// synced, when this returns. The damaged files stay beside it, named
/// `.damaged`, for whoever looks into it.
///
/// # Errors
///
/// As [`Journal::open`], but for damage to records that no key or setting
/// explains.
pub fn recover_journal(
    dir: impl Into<PathBuf>,
    options: Options,
    incarnation: Incarnation,
) -> Result<(Journal, Recovered), JournalError> {
    let dir = dir.into();
    let mark = dir.join(LOST);
    if !mark.exists() {
        match Journal::open(&dir, options.clone()) {
            Ok(opened) => return born(opened, incarnation),
            Err(error) if is_lost(&error) => {
                disk::replace(&dir, &mark, LOST, |_file| Ok(()))?;
            }
            Err(error) => return Err(error),
        }
    }
    salvage(&dir, &mark, options, incarnation)
}

/// The journal `opened`, its replica in `incarnation` if it held nothing.
fn born(
    (mut journal, mut recovered): (Journal, Recovered),
    incarnation: Incarnation,
) -> Result<(Journal, Recovered), JournalError> {
    if recovered == Recovered::default() {
        recovered.hard = Hard::default().incarnated(incarnation);
        journal.write([Record::Hard(recovered.hard)])?;
        journal.sync()?;
    }
    Ok((journal, recovered))
}

/// Opens the journal in `dir` as far as it reads, and says in it that it
/// lost the rest.
fn salvage(
    dir: &Path,
    mark: &Path,
    mut options: Options,
    incarnation: Incarnation,
) -> Result<(Journal, Recovered), JournalError> {
    options.on_damage = OnDamage::SetAside;
    let (mut journal, replay, report) = Journal::replay(dir.to_path_buf(), options)?;
    let mut recovered = match replay.finish() {
        // What is left begins after a restart that is gone: it tells nothing.
        Err(JournalError::Headless { .. }) => Recovered::default(),
        finished => finished?,
    };
    let hard = recovered.hard;
    recovered.hard = hard
        .kept(hard.keeping(), Recall::Lost)
        .incarnated(incarnation.max(hard.incarnation().unnamed()));
    journal.rewrite(&recovered)?;
    recovered.damage = report.damage;
    disk::remove_file(mark)?;
    disk::sync_dir(dir)?;
    Ok((journal, recovered))
}

/// Whether `error` says that the disk lost records.
const fn is_lost(error: &JournalError) -> bool {
    match error {
        JournalError::Headless { .. } => true,
        JournalError::Wal(Error::Corrupt { reason, .. }) => reason.is_loss(),
        JournalError::Wal(_) | JournalError::Record { .. } | JournalError::Gap { .. } => false,
    }
}

impl From<io::Error> for JournalError {
    fn from(error: io::Error) -> Self {
        Self::Wal(error.into())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use oleaph_consensus::NodeId;
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_wal::{Integrity, Options};

    use super::{LOST, recover_journal};
    use crate::core::{Ballot, Hard, Recall, Write, WriteId};
    use crate::journal::{Journal, JournalError, Record, Recovered};
    use crate::log::{Entry, Payload};
    use crate::position::{Incarnation, Index, Term};

    const NEW: Incarnation = Incarnation::new(1_000);

    fn entry(byte: u8) -> Entry {
        Entry::new(Term::new(3), Payload::Command(vec![byte; 32].into()))
    }

    /// A replica's term and vote.
    fn hard() -> Hard {
        Hard::new(
            Term::new(3),
            Some(Ballot::new(NodeId::new(2), Incarnation::new(0))),
        )
    }

    /// A journal with a term and three entries, each synced.
    fn written(dir: &Path) {
        let (mut journal, _) = Journal::open(dir, Options::default()).unwrap();
        journal.write([Record::Hard(hard())]).unwrap();
        for byte in 1..=3 {
            let keep = Index::new(u64::from(byte).saturating_sub(1));
            let write = Write::new(WriteId::first(), keep, vec![entry(byte)]);
            journal.write([Record::Write(&write)]).unwrap();
            journal.sync().unwrap();
        }
    }

    fn segments(dir: &Path) -> Vec<PathBuf> {
        let files = fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
        files
            .filter(|path| path.extension().is_some_and(|kind| kind == "wal"))
            .collect()
    }

    /// Changes a bit of the entry of `byte` on the disk.
    fn flip(dir: &Path, byte: u8) {
        for path in segments(dir) {
            let mut held = fs::read(&path).unwrap();
            if let Some(at) = held.windows(32).position(|part| part == [byte; 32]) {
                held[at] ^= 1;
                fs::write(&path, held).unwrap();
                return;
            }
        }
        panic!("no segment holds the entry");
    }

    fn mended(dir: &Path) -> Recovered {
        recover_journal(dir.to_path_buf(), Options::default(), NEW)
            .unwrap()
            .1
    }

    #[test]
    fn a_new_journal_starts_in_the_incarnation_it_is_given_and_stays_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let born = mended(dir.path());
        assert_eq!(born.hard, Hard::default().incarnated(NEW));
        assert_eq!(born.hard.recall(), Recall::Empty);
        let later = recover_journal(dir.path().to_path_buf(), Options::default(), NEW.next());
        assert_eq!(later.unwrap().1, born, "it is new once");
    }

    #[test]
    fn a_journal_that_lost_synced_records_keeps_those_before_and_recalls_nothing() {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path());
        flip(dir.path(), 2);
        let refused = Journal::open(dir.path(), Options::default());
        assert!(refused.is_err(), "it is no torn end");
        let left = mended(dir.path());
        assert!(left.damage.is_some());
        assert_eq!(left.entries, vec![entry(1)]);
        assert_eq!(
            left.hard,
            hard().kept(hard().keeping(), Recall::Lost).incarnated(NEW)
        );
        // From then on it is a journal like any other.
        let (_, again) = Journal::open(dir.path(), Options::default()).unwrap();
        assert_eq!(
            again,
            Recovered {
                damage: None,
                ..left
            }
        );
        assert!(!dir.path().join(LOST).exists());
    }

    #[test]
    fn a_replica_damaged_twice_is_in_a_new_incarnation_though_its_clock_went_back() {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path());
        flip(dir.path(), 2);
        let (mut journal, first) =
            recover_journal(dir.path().to_path_buf(), Options::default(), NEW).unwrap();
        assert_eq!(first.entries, vec![entry(1)]);
        for byte in 4..=5 {
            let write = Write::new(WriteId::first(), Index::new(1), vec![entry(byte)]);
            journal.write([Record::Write(&write)]).unwrap();
            journal.sync().unwrap();
        }
        drop(journal);
        flip(dir.path(), 4);
        let early = recover_journal(
            dir.path().to_path_buf(),
            Options::default(),
            Incarnation::new(1),
        );
        assert_eq!(early.unwrap().1.hard.incarnation(), NEW.unnamed());
    }

    #[test]
    fn a_crash_while_it_opens_up_to_the_damage_hides_none_of_it() {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path());
        flip(dir.path(), 2);
        // The damaged records are set aside, and nothing says so but the
        // mark.
        let mut options = Options::default();
        options.on_damage = oleaph_wal::OnDamage::SetAside;
        fs::write(dir.path().join(LOST), "").unwrap();
        drop(Journal::open(dir.path(), options).unwrap());
        let left = mended(dir.path());
        assert_eq!(left.hard.recall(), Recall::Lost);
        assert_eq!(left.entries, vec![entry(1)]);
    }

    #[test]
    fn a_journal_all_of_whose_records_are_gone_recalls_nothing() {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path());
        for path in segments(dir.path()) {
            let mut held = fs::read(&path).unwrap();
            held[0] ^= 1;
            fs::write(&path, held).unwrap();
        }
        let left = mended(dir.path());
        assert_eq!(left.entries, vec![]);
        assert_eq!(
            left.hard,
            Hard::default()
                .kept(Hard::default().keeping(), Recall::Lost)
                .incarnated(NEW)
        );
    }

    #[test]
    fn a_journal_opened_otherwise_than_it_was_written_is_refused_untouched() {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path());
        let mut options = Options::default();
        options.integrity = Integrity::Signed(SigningKey::from_seed(Algorithm::Ed25519, [1; 32]));
        let refused = recover_journal(dir.path().to_path_buf(), options, NEW);
        assert!(matches!(refused, Err(JournalError::Wal(_))));
        assert!(!dir.path().join(LOST).exists());
        assert_eq!(mended(dir.path()).entries.len(), 3);
    }
}
