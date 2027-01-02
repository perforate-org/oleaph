//! Playing all that an archive holds again, to see whether this release does
//! with every command what the one that wrote the archive did
//! (`docs/install.md`).
//!
//! Three things show it:
//!
//! - **Images.** The one that a replica took of a CFT shard says what the
//!   entries up to it did, in short: it has to be the same here.
//! - **Signatures.** The committee of a BFT shard signed the states it came to:
//!   they have to be the same here.
//! - **What is said of each entry.** Another release that plays the same
//!   archive has to say the same. So one can look up the first entry that
//!   the two do otherwise, and compare what came after the last image.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};

use oleaph_bft::Height;
use oleaph_bft::dag::Certificate;
use oleaph_charter::Charter;
use oleaph_raft::{Applied, Archive, Broken, Likeness, Retrace, Trace};
use oleaph_shard::{ShardId, SpaceId};

use crate::NodeError;
use crate::args::archival::replay::{Replaying, Telling};
use crate::charter::founding;
use crate::charter::past::chronicle::{Chronicle, Told, Untold, Watching};
use crate::charter::past::restore::BODIES;

/// Why an archive did not play to what it was.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unplayed {
    /// It cannot be read, or lacks entries.
    #[error(transparent)]
    Archive(#[from] Broken),
    /// A BFT shard does not play to what its committee signed.
    #[error("{0} (bft): {1}")]
    Untold(ShardId, #[source] Untold),
    /// An entry, or one shortly before, does something else here.
    #[error(
        "{shard}: entry {at}, or one after {alike}, does not do what it did when the archive was \
         written"
    )]
    Astray {
        /// The shard.
        shard: ShardId,
        /// Where the difference shows first.
        at: u64,
        /// The last entry that showed none.
        alike: u64,
    },
    /// A BFT shard whose charter was not given.
    #[error("{0} (bft): give the charter of its space with `--charter`")]
    Unchartered(ShardId),
    /// What it came to cannot be told.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// What came of a shard so far.
#[derive(Debug, Default)]
struct Course {
    /// How many entries it played.
    played: u64,
    /// How often something showed that it came to what it was.
    shown: u64,
    /// The last entry where it did.
    alike: u64,
    /// The first entry where it came to something else.
    astray: Option<u64>,
}

impl Course {
    fn entry(&mut self, index: u64, likeness: Likeness) {
        self.played = self.played.saturating_add(1);
        match likeness {
            Likeness::Alike if self.astray.is_none() => {
                self.shown = self.shown.saturating_add(1);
                self.alike = index;
            }
            Likeness::Astray => {
                let _first = self.astray.get_or_insert(index);
            }
            Likeness::Alike | Likeness::Untold | _ => {}
        }
    }
}

/// Plays the archive that `replaying` names again, and says on `out` what came of
/// it.
///
/// # Errors
///
/// When it does not play to what it was, or cannot be read.
pub fn replay(replaying: &Replaying, out: &mut impl Write) -> Result<(), NodeError> {
    let archive = replaying.from().read()?;
    let compiled = tempfile::tempdir()?;
    crate::speak(compiled.path())?;
    entries(archive.clone(), replaying.telling(), out)?;
    heights(&archive, replaying, out)
}

/// Why the shards in `courses` did not come to what they were, if one did not.
fn astray(courses: BTreeMap<ShardId, Course>) -> Result<(), Unplayed> {
    let mut astray = courses.into_iter().filter_map(|(shard, course)| {
        let (at, alike) = (course.astray?, course.alike);
        Some(Unplayed::Astray { shard, at, alike })
    });
    astray.next().map_or(Ok(()), Err)
}

/// Plays the CFT shards of `archive`.
fn entries(archive: Archive, telling: Telling, out: &mut impl Write) -> Result<(), Unplayed> {
    let mut shards = BTreeMap::<ShardId, Course>::new();
    let mut said = Ok(());
    Retrace::of(archive).play(BODIES, |trace| {
        let course = shards.entry(trace.shard()).or_default();
        course.entry(trace.index(), trace.likeness());
        if telling == Telling::Each && said.is_ok() {
            said = tell(&trace, out);
        }
    })?;
    said?;
    for (shard, course) in &shards {
        let Course { played, shown, .. } = course;
        writeln!(out, "{shard}: {played} entries; images compared: {shown}")?;
    }
    astray(shards)
}

/// Says what the entry of `trace` came to.
fn tell(trace: &Trace<'_>, out: &mut impl Write) -> io::Result<()> {
    let (shard, index) = (trace.shard(), trace.index());
    let (what, footprint) = (trace.deed().what(), trace.footprint());
    let answer = Answer::of(trace.deed().applied())?;
    writeln!(out, "{shard} {index} {what} {footprint:032x} {answer}")
}

/// What whoever proposed an entry was told, in short.
enum Answer {
    /// Nothing: nobody did.
    None,
    /// What came of a command, by the hash of its encoding.
    Data(blake3::Hash),
    /// The shard split.
    Split,
    /// The entry was not for the shard as it was.
    Misrouted,
    /// The shard could not split just then.
    Locked,
}

impl Answer {
    fn of(applied: Option<&Applied>) -> io::Result<Self> {
        Ok(match applied {
            Some(Applied::Data(outcome)) => {
                let mut encoded = Vec::new();
                outcome.encode(&mut encoded)?;
                Self::Data(blake3::hash(&encoded))
            }
            Some(Applied::Split(_)) => Self::Split,
            Some(Applied::Misrouted(_)) => Self::Misrouted,
            Some(Applied::Locked) => Self::Locked,
            Some(_) | None => Self::None,
        })
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Data(hash) => return write!(f, "{}", hash.to_hex()),
            Self::None => "-",
            Self::Split => "split",
            Self::Misrouted => "misrouted",
            Self::Locked => "locked",
        })
    }
}

/// A BFT shard as its heights are played.
struct Heights<'a, W> {
    shard: ShardId,
    /// How many ran, and the last.
    ran: u64,
    last: Height,
    /// How many came to a state their committee signed.
    signed: u64,
    telling: Telling,
    out: &'a mut W,
    said: io::Result<()>,
}

impl<'a, W: Write> Heights<'a, W> {
    const fn of(shard: ShardId, telling: Telling, out: &'a mut W) -> Self {
        Self {
            shard,
            ran: 0,
            last: Height::ZERO,
            signed: 0,
            telling,
            out,
            said: Ok(()),
        }
    }

    /// Says what came of it in all.
    fn close(self) -> io::Result<()> {
        self.said?;
        let (shard, ran, last) = (self.shard, self.ran, self.last.get());
        let signed = self.signed;
        writeln!(
            self.out,
            "{shard} (bft): {ran} heights up to {last}; signed states compared: {signed}"
        )
    }
}

impl<W: Write> Watching for Heights<'_, W> {
    fn ran(&mut self, height: Height) {
        self.ran = self.ran.saturating_add(1);
        self.last = height;
    }

    fn signed(&mut self, word: Option<&Certificate>) {
        let Some(applied) = word.map(Certificate::applied) else {
            return;
        };
        self.signed = self.signed.saturating_add(1);
        if self.telling == Telling::Each && self.said.is_ok() {
            let (shard, height) = (self.shard, applied.height().get());
            let root = blake3::Hash::from_bytes(*applied.root().as_bytes());
            self.said = writeln!(self.out, "{shard} {height} state {root}");
        }
    }
}

/// Plays the BFT shards of `archive`.
fn heights(
    archive: &Archive,
    replaying: &Replaying,
    out: &mut impl Write,
) -> Result<(), NodeError> {
    let charters = replaying.charters().iter().map(|path| {
        let charter = Charter::read(path)?;
        Ok::<_, oleaph_charter::Error>((path.as_path(), charter))
    });
    let charters = charters.collect::<Result<Vec<_>, _>>()?;
    for chronicle in Chronicle::all(archive).map_err(Unplayed::from)? {
        let shard = chronicle.shard();
        let untold = |error: Untold| Unplayed::Untold(shard, error);
        let broken = |error: Broken| untold(error.into());
        let told = chronicle.told().map_err(broken)?;
        let space = told.as_ref().map(Told::space);
        let charter = charters.iter().find(|(_, charter)| {
            space.map_or_else(
                || charter.shard() == shard,
                |space| self::space(charter) == space,
            )
        });
        let (path, charter) = charter.ok_or(Unplayed::Unchartered(shard))?;
        // Whoever keeps the archive believes it: what it shows is for no one else.
        let (vouchers, founding) = if let Some(told) = told {
            let born = chronicle.born().map_err(broken)?;
            let founding = founding::descendant(charter, shard, born)?;
            (told.vouchers().clone(), founding)
        } else {
            let founding = founding::ledger(charter, founding::state(charter, path)?)?;
            (founding::vouchers(charter), founding)
        };
        let lineage = chronicle.lineage(vouchers).map_err(untold)?;
        let mut heights = Heights::of(shard, replaying.telling(), out);
        let replayed = chronicle.replay(founding, lineage, &mut heights);
        replayed.map_err(untold)?;
        heights.close()?;
    }
    Ok(())
}

/// The space of `charter`.
fn space(charter: &Charter) -> SpaceId {
    let named = charter.space();
    named.map_or(SpaceId::DEFAULT, |(id, _)| *id)
}

#[cfg(test)]
mod tests;
