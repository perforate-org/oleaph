//! Checking an archive while its cluster runs: whether each base of a shard
//! is what the one before it and the entries between them give.

use std::sync::Arc;

use oleaph_cft::Index;
use oleaph_codec::Reader;
use oleaph_release::Release;
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::backup::archive::format::{Manifest, Section, sections};
use crate::backup::archive::library::Find;
use crate::backup::archive::{Archive, Broken, Early, LOG, Result, bases, moment, named, number};
use crate::backup::rewind::{Played, Replay, Unplayable};
use crate::replica::cft::machine::Held;
use crate::snapshot::codec::Meta as _;

pub use crate::backup::archive::format::Verdict;

/// The folder of the checks of every shard.
const CHECKS: &str = "check";

/// How many chunks the state of a shard that is checked takes at most,
/// about a mebibyte each: it is made again in memory.
const LARGEST: usize = 1 << 10;

/// What a look for something to check found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Checkup {
    /// Every base of the shard is checked, or it has only one.
    Clear,
    /// The entries before the next base to check are still to be sent.
    Pending,
    /// This was checked now.
    Checked(Check),
}

/// A check of what an archive holds of a shard between two of its bases.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Check {
    /// The shard.
    pub shard: ShardId,
    /// Its clock at the earlier base.
    pub from: Deadline,
    /// Its clock at the later one.
    pub to: Deadline,
    /// What it found.
    pub verdict: Verdict,
}

impl Check {
    /// That of `shard` between bases of `from` and `to`, which found
    /// `verdict`.
    #[must_use]
    pub const fn new(shard: ShardId, from: Deadline, to: Deadline, verdict: Verdict) -> Self {
        Self {
            shard,
            from,
            to,
            verdict,
        }
    }
}

/// The checks of an archive.
#[derive(Debug, Clone)]
pub struct Audit(Archive);

impl Audit {
    /// Those of `archive`.
    #[must_use]
    pub const fn of(archive: Archive) -> Self {
        Self(archive)
    }

    /// Checks the first base of `shard` that was not checked against the
    /// one before it, and notes the verdict in the archive.
    ///
    /// The bodies of the apps it called are those that `find` finds in the
    /// meta shard. The shard's state is made again in memory: run one check at a time.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or written. A file that is damaged
    /// or missing is a verdict.
    pub fn check(&self, shard: ShardId, find: Find) -> Result<Checkup> {
        let folder = bases(shard);
        let checks = checks(shard);
        let names = self.0.vault.names(&folder)?;
        let done = self.0.vault.names(&checks)?;
        let next = names
            .iter()
            .zip(names.iter().skip(1))
            .find(|(_, name)| !done.contains(name));
        let Some((before, name)) = next else {
            return Ok(Checkup::Clear);
        };
        let (Some((from, _)), Some((to, last))) = (parts(before), parts(name)) else {
            return Ok(Checkup::Clear);
        };
        let held = self.0.marks()?.of(shard).last();
        if held < last {
            return Ok(Checkup::Pending);
        }
        let verdict = match self.gives(shard, (before, from), (name, last), find) {
            Ok(verdict) => verdict,
            Err(Broken::Io(error)) => return Err(error.into()),
            // Trimmed meanwhile, with what it needs.
            Err(Broken::Missing(_)) if !self.0.vault.holds(&folder, before)? => {
                return Ok(Checkup::Clear);
            }
            Err(error) => Verdict::Unsound(error.to_string()),
        };
        self.0.vault.put(&checks, name, &verdict.encode(from)?)?;
        Ok(Checkup::Checked(Check::new(shard, from, to, verdict)))
    }

    /// The checks that found the archive unsound, by shard and moment.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn unsound(&self) -> Result<Vec<Check>> {
        let mut unsound = Vec::new();
        for shard in self.0.vault.names(CHECKS)? {
            let Some(shard) = number(&shard).map(ShardId::new) else {
                continue;
            };
            for name in self.0.vault.names(&checks(shard))? {
                let check = self.checked(shard, &name)?;
                unsound.extend(check.filter(|check| matches!(check.verdict, Verdict::Unsound(_))));
            }
        }
        Ok(unsound)
    }

    /// The check of the base `name` of `shard`.
    fn checked(&self, shard: ShardId, name: &str) -> Result<Option<Check>> {
        let (from, verdict) = self.0.read(&checks(shard), name, Verdict::decode)?;
        Ok(moment(name).map(|to| Check::new(shard, from, to, verdict)))
    }

    /// Whether the base `before` of `shard`, whose clock was at `from`, and
    /// the entries after it give the base `name`, of the entry `last`.
    fn gives(
        &self,
        shard: ShardId,
        (before, from): (&str, Deadline),
        (name, last): (&str, Index),
        find: Find,
    ) -> Result<Verdict> {
        let folder = bases(shard);
        let wanted = self.0.read(&folder, name, Manifest::decode)?;
        if is_large(&wanted) {
            return Ok(Verdict::Large);
        }
        let to = moment(name).unwrap_or(Deadline::MAX);
        let library = Arc::new(self.0.library(to, find));
        let mut replay = Replay::of(&self.0.image(&folder, before)?, last, library)?;
        let mut early = Early::default();
        for page in self.0.pages(from)? {
            if replay.is_there() {
                break;
            }
            let mut sections = self.0.read(LOG, &page, sections)?;
            sections.retain(|section| section.shard() == shard);
            early.extend(sections);
            early.play(|section| play(&mut replay, section))?;
        }
        if !replay.is_there() {
            early.missing(|section| play(&mut replay, section))?;
            let (_, state) = replay.at();
            let clock = state.kv().now();
            return Err(Unplayable::Short { shard, clock }.into());
        }
        Ok(if gave(&replay, &wanted)? {
            Verdict::Sound
        } else {
            let reason = "the entries give another state than the replica had";
            Verdict::Unsound(reason.to_owned())
        })
    }
}

/// Whether the state `base` is of is too large to make again.
fn is_large(base: &Manifest) -> bool {
    base.chunks().len() > LARGEST
}

/// Plays `section`: what became of its last entry.
fn play(replay: &mut Replay, section: &Section) -> Result<Played, Unplayable> {
    section
        .entries()
        .try_fold(Played::Known, |_, (index, entry)| replay.play(index, entry))
}

/// Whether `replay` is at the state the base `wanted` is of. Equal states
/// are cut into equal chunks.
fn gave(replay: &Replay, wanted: &Manifest) -> Result<bool> {
    let (at, state) = replay.at();
    let held = Held::read(Release::OURS, &mut Reader::new(wanted.meta()));
    let held = held.map(Held::into_applied);
    let same = held.is_ok_and(|(applied, carried)| (applied, &carried) == at);
    if !same {
        return Ok(false);
    }
    let mut digests = wanted.chunks().iter();
    for chunk in state.chunks_after(None) {
        let (chunk, _) = chunk?;
        if digests
            .next()
            .is_none_or(|digest| blake3::hash(&chunk) != *digest)
        {
            return Ok(false);
        }
    }
    Ok(digests.next().is_none())
}

/// The folder of the checks of `shard`.
pub(super) fn checks(shard: ShardId) -> String {
    format!("{CHECKS}/{}", named(shard.get()))
}

/// The clock and the last entry the name of a base says.
fn parts(name: &str) -> Option<(Deadline, Index)> {
    let (_, index) = name.split_once('-')?;
    Some((moment(name)?, Index::new(number(index)?)))
}

#[cfg(test)]
mod tests {
    use super::{LARGEST, Manifest, is_large};

    #[test]
    fn a_base_of_more_chunks_than_the_largest_is_not_made_again() {
        let of = |chunks| Manifest::new(Vec::new(), vec![[0; 32]; chunks]);
        assert!(!is_large(&of(LARGEST)));
        assert!(is_large(&of(LARGEST + 1)));
    }
}
