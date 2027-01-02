//! What of an archive to keep for years: the files that give back its last
//! moment, and are an archive too.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_program::Programs;
use oleaph_raft::{Archive, Audit, Check, Deadline, Held};
use oleaph_shard::ShardId;
use oleaph_vault::Excerpt;

use crate::args::archival::moment::Moment;
use crate::charter::past::chronicle::{Chronicle, Joined, Lasting};
use crate::charter::past::restore::{Unrestored, unsound};

/// The files of an archive that give back its last moment.
#[derive(Debug, Clone)]
pub(super) struct Last {
    /// The moment: of the CFT shards, if the archive has any, which come back
    /// together, or else the last of any BFT shard, each of which comes back by
    /// itself.
    pub at: Moment,
    /// The files.
    pub files: Excerpt,
    /// What the archive lost of the moments near it, in words.
    pub doubts: Vec<String>,
}

/// How far the clock that dates an archive's files may be ahead of a shard's.
const APART: Duration = Duration::from_secs(10 * 60);

/// When a file was put at the latest that says of a chunk that no shard named
/// it when the clock of one was at `clock`.
fn marked(clock: Deadline) -> SystemTime {
    let since = Duration::from_nanos(clock.ago(APART).nanos());
    UNIX_EPOCH.checked_add(since).unwrap_or(UNIX_EPOCH)
}

/// What those of `checks` found that are of moments since `from`, in words.
fn near(checks: &[Check], from: Deadline) -> impl Iterator<Item = String> {
    let near = checks.iter().filter(move |check| check.to >= from);
    near.filter_map(unsound)
}

/// What the record of the BFT shard `shard` lost before `last`, in words.
fn gap(shard: ShardId, last: Lasting) -> Option<String> {
    let until = Moment::before(last.until);
    match last.joined {
        Joined::Whole => None,
        Joined::Broken => Some(format!(
            "{shard} (bft) may not restore at {until}: heights before it are missing"
        )),
    }
}

/// The files of `archive` that give back its last moment: `None` when it has
/// none yet, or none right now, but in a few rounds.
///
/// # Errors
///
/// When it cannot be read, or a file that says which others are needed is
/// damaged.
pub(super) fn last(archive: &Archive) -> Result<Option<Last>, Unrestored> {
    let (mut files, mut at, mut doubts) = (Excerpt::default(), None, Vec::new());
    // Since when what the shards name is needed: `None` is ever since.
    let mut since = Vec::new();
    if !archive.is_empty()? {
        let Some(last) = archive.last()? else {
            return Ok(None);
        };
        let checks = Audit::of(archive.clone()).unsound()?;
        doubts.extend(near(&checks, last.from));
        since.push(Some(last.from));
        (files, at) = (last.files, Some(last.at));
    }
    let mut shown: Option<Deadline> = None;
    for chronicle in Chronicle::all(archive)? {
        let Some(last) = chronicle.last(&mut files)? else {
            continue;
        };
        since.push(last.since.map(|began| Moment::from(began).deadline()));
        shown = shown.max(Some(Moment::before(last.until).deadline()));
        doubts.extend(gap(chronicle.shard(), last));
    }
    let Some(at) = at.or(shown) else {
        return Ok(None);
    };
    let since = since.into_iter().min().flatten().map(marked);
    Held::of(archive.clone()).named(since, &mut files)?;
    oleaph_release::add(archive.vault(), &mut files)?;
    Programs::of(archive.vault()).add(&mut files)?;
    Ok(Some(Last {
        at: Moment::at(at),
        files,
        doubts,
    }))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_bft::Time;
    use oleaph_raft::{Archive, Check, Deadline, Verdict};
    use oleaph_shard::ShardId;

    use super::{gap, last, marked, near};
    use crate::charter::past::chronicle::{Joined, Lasting};

    #[test]
    fn what_was_marked_shortly_before_counts() {
        let clock = Deadline::from_millis(3_600_000);
        let before = UNIX_EPOCH + Duration::from_secs(3_600 - 600);
        assert_eq!(marked(clock), before);
        assert_eq!(marked(Deadline::from_millis(1)), UNIX_EPOCH);
    }

    #[test]
    fn a_check_of_moments_long_gone_raises_no_doubt() {
        let at = Deadline::from_millis;
        let check = |to| {
            let lost = Verdict::Unsound(format!("lost by {to}"));
            Check::new(ShardId::FIRST, at(1), at(to), lost)
        };
        let doubts: Vec<_> = near(&[check(9), check(10), check(11)], at(10)).collect();
        assert_eq!(doubts.len(), 2, "{doubts:?}");
        assert!(doubts[0].ends_with("lost by 10"), "{doubts:?}");
        assert!(doubts[1].ends_with("lost by 11"), "{doubts:?}");
    }

    #[test]
    fn heights_that_are_missing_raise_a_doubt() {
        let lasting = |joined| Lasting {
            since: None,
            until: Time::new(1_000_000_000),
            joined,
        };
        assert_eq!(gap(ShardId::FIRST, lasting(Joined::Whole)), None);
        let doubt = gap(ShardId::FIRST, lasting(Joined::Broken)).unwrap();
        assert!(
            doubt.ends_with(": heights before it are missing"),
            "{doubt}"
        );
    }

    #[test]
    fn an_empty_archive_has_no_last_moment() {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().to_owned());
        assert!(last(&archive).unwrap().is_none());
    }
}
