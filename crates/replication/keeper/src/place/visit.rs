//! Putting files at a place that others may remove files from: no lock keeps
//! the two apart, but time does (`specs/keeping`).

use std::io;
use std::time::{Duration, Instant, SystemTime};

use crate::name::{Kind, hex};
use crate::place::Files;
use crate::trouble::Trouble;

/// How long after it looked at a place a keeper puts files there: whoever
/// removes files waits longer after it marked the place, and sees them.
const ROUND: Duration = Duration::from_secs(7_200);

/// How long after it looked it looks again before it puts more, to leave time
/// for the longest file to arrive.
const FRESH: Duration = Duration::from_secs(3_600);

/// How long a mark holds off those who put files: whoever put it stops
/// removing before.
const LIMIT: Duration = Duration::from_secs(86_400);

/// How long whoever marked a place waits before it removes files there: those
/// who looked before are done by then, the last of their files arrived.
pub(crate) const SETTLED: Duration = Duration::from_secs(14_400);

/// How long after it marked a place it stops removing: before others hold the
/// mark for one left behind, by whichever clock.
const STOPPED: Duration = Duration::from_secs(72_000);

/// Whether what a keeper saw at a place still holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// It does.
    Holds,
    /// It does if no one marked the place since.
    Asks,
    /// It may not.
    Over,
}

impl Standing {
    /// That of what was seen `age` ago.
    fn after(age: Duration) -> Self {
        if age < FRESH {
            Self::Holds
        } else if age < ROUND {
            Self::Asks
        } else {
            Self::Over
        }
    }
}

/// The time in which whoever looked at the copy of a bucket at a place may
/// count on what they saw, and put files there.
#[derive(Debug)]
pub(crate) struct Visit {
    folder: String,
    /// When it was looked at last.
    looked: Instant,
}

impl Visit {
    /// Begins one of the copy in `folder` of `files`, before what is there is
    /// looked at: what is gone by then is not seen.
    pub(crate) fn begin(files: &Files, folder: String) -> Result<Self, Trouble> {
        let looked = Instant::now();
        unmarked(files, &folder)?;
        Ok(Self { folder, looked })
    }

    /// Looks whether files may still be put `now`, at `files`, which it is
    /// of.
    pub(crate) fn stand(&mut self, files: &Files, now: Instant) -> Result<(), Trouble> {
        match Standing::after(now.saturating_duration_since(self.looked)) {
            Standing::Holds => Ok(()),
            Standing::Asks => {
                unmarked(files, &self.folder)?;
                self.looked = now;
                Ok(())
            }
            Standing::Over => Err(Trouble::Slow),
        }
    }
}

/// A mark on the copy of a bucket at a place, which holds off those who put
/// files there while files are removed.
#[derive(Debug)]
pub(crate) struct Mark {
    folder: String,
    name: String,
    put: tokio::time::Instant,
}

impl Mark {
    /// Marks the copy in `folder` of `files`.
    pub(crate) fn put(files: &Files, folder: &str) -> io::Result<Self> {
        let mut any = [0; 16];
        getrandom::fill(&mut any).map_err(io::Error::other)?;
        let (folder, name) = (Kind::Mark.within(folder), hex(&any));
        files.vault().put(&folder, &name, &[])?;
        files.settle()?;
        let put = tokio::time::Instant::now();
        Ok(Self { folder, name, put })
    }

    /// Fails unless files may be removed now.
    pub(crate) fn stand(&self) -> Result<(), Trouble> {
        if (SETTLED..STOPPED).contains(&self.put.elapsed()) {
            Ok(())
        } else {
            Err(Trouble::Slow)
        }
    }

    /// Takes it off `files`, where it was put.
    pub(crate) fn leave(self, files: &Files) -> io::Result<()> {
        files.vault().remove(&self.folder, &self.name)?;
        files.settle()
    }
}

/// Fails when someone marked the copy in `folder` of `files`, to remove files
/// there.
fn unmarked(files: &Files, folder: &str) -> Result<(), Trouble> {
    let now = SystemTime::now();
    let marks = files.vault().dated(&Kind::Mark.within(folder))?;
    if marks.into_iter().any(|(_, put)| holds_off(put, now)) {
        return Err(Trouble::Marked);
    }
    Ok(())
}

/// Whether a mark `put` then holds off those who put files `now`.
fn holds_off(put: SystemTime, now: SystemTime) -> bool {
    // One of a clock that runs ahead was put a moment ago.
    now.duration_since(put).map_or(true, |age| age < LIMIT)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_vault::{Directory, Vault as _};

    use super::{FRESH, LIMIT, Mark, ROUND, SETTLED, STOPPED, Standing, Visit, holds_off};
    use crate::place::Files;
    use crate::trouble::Trouble;

    fn before(age: Duration) -> Duration {
        age.saturating_sub(Duration::from_nanos(1))
    }

    #[test]
    fn what_was_seen_holds_for_a_while() {
        for (age, standing) in [
            (Duration::ZERO, Standing::Holds),
            (before(FRESH), Standing::Holds),
            (FRESH, Standing::Asks),
            (before(ROUND), Standing::Asks),
            (ROUND, Standing::Over),
        ] {
            assert_eq!(Standing::after(age), standing, "{age:?}");
        }
    }

    #[test]
    fn a_mark_holds_off_for_a_day() {
        let put = SystemTime::UNIX_EPOCH + LIMIT;
        for (now, holds) in [
            (SystemTime::UNIX_EPOCH, true),
            (put, true),
            (put + before(LIMIT), true),
            (put + LIMIT, false),
        ] {
            assert_eq!(holds_off(put, now), holds, "{now:?}");
        }
    }

    #[test]
    fn who_took_long_looks_again() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Directory::new(dir.path().to_owned());
        let files = Files::new("here".parse().unwrap(), Arc::new(vault.clone()));
        let mut visit = Visit::begin(&files, "copy/one".to_owned()).unwrap();
        let opened = visit.looked;
        visit.stand(&files, opened + before(FRESH)).unwrap();
        assert_eq!(visit.looked, opened, "there was no need");
        visit.stand(&files, opened + FRESH).unwrap();
        assert_eq!(visit.looked, opened + FRESH);
        let marked = opened + (FRESH + FRESH);
        vault.put("copy/one/mark", "00", &[]).unwrap();
        let refused = visit.stand(&files, marked);
        assert!(matches!(refused, Err(Trouble::Marked)), "{refused:?}");
        let late = visit.stand(&files, opened + (FRESH + ROUND));
        assert!(matches!(late, Err(Trouble::Slow)), "{late:?}");
    }

    //= docs/copies.md#remove-old-copies
    //# it first waits four hours for copies in progress to end
    #[tokio::test(start_paused = true)]
    async fn files_are_removed_only_while_a_mark_keeps_others_off() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Directory::new(dir.path().to_owned());
        let files = Files::new("here".parse().unwrap(), Arc::new(vault));
        let folder = "copy/one";
        let mark = Mark::put(&files, folder).unwrap();
        let refused = Visit::begin(&files, folder.to_owned());
        assert!(matches!(refused, Err(Trouble::Marked)), "{refused:?}");
        let four_hours = Duration::from_secs(4 * 60 * 60);
        let mut waited = Duration::ZERO;
        for (until, may) in [
            (FRESH, false),
            (four_hours.saturating_sub(Duration::from_nanos(1)), false),
            (four_hours, true),
            (SETTLED.saturating_mul(4), true),
            (STOPPED, false),
        ] {
            tokio::time::advance(until.saturating_sub(waited)).await;
            waited = until;
            assert_eq!(mark.stand().is_ok(), may, "{until:?}");
        }
        mark.leave(&files).unwrap();
        let _visit = Visit::begin(&files, folder.to_owned()).unwrap();
    }
}
