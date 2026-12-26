//! What of an archive to keep for years: the files that give back its last
//! moment, and are an archive too.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_raft::{Archive, Audit, Deadline, Held};
use oleaph_vault::Excerpt;

use crate::args::moment::Moment;
use crate::charter::chronicle::{Chronicle, Joined};
use crate::restore::{Unrestored, unsound};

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
        let checks = checks.iter().filter(|check| check.to >= last.from);
        doubts.extend(checks.filter_map(unsound));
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
        if last.joined == Joined::Broken {
            let shard = chronicle.shard();
            let until = Moment::before(last.until);
            doubts.push(format!(
                "{shard} (bft) may not restore at {until}: heights before it are missing"
            ));
        }
    }
    let Some(at) = at.or(shown) else {
        return Ok(None);
    };
    let since = since.into_iter().min().flatten().map(marked);
    Held::of(archive.clone()).named(since, &mut files)?;
    Ok(Some(Last {
        at: Moment::at(at),
        files,
        doubts,
    }))
}
