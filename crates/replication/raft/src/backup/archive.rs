//! The archive: the log of every shard, and images to play it from, kept
//! where a cluster's nodes all reach, so that a new cluster can start from
//! the shards as they were at any moment it covers.
//!
//! ```text
//! <archive>/log/<moment>-<node>-<part>   entries of the shards `node` led,
//!                                        sent at `moment` on its clock
//! <archive>/base/<shard>/<clock>-<index> an image of a shard, whose clock
//!                                        was at `clock` after entry `index`
//! <archive>/chunk/<digest>               a chunk of an image
//! <archive>/mark/<shard>                 how far the archive holds a shard
//! <archive>/check/<shard>/<base>         whether `base` is what the one before
//!                                        it and the entries between give
//! ```
//!
//! Numbers in names are 16 hexadecimal digits, so that names sort as they
//! do. Each file is an `oleaph_codec::Format`, checksum last, but for
//! chunks, which are named by the BLAKE3 hash of their bytes.
//!
//! - **Rounds.** Each node sends, every so often, what the shards it leads
//!   applied since their marks ([`Archive::round`]), all in one file, then
//!   moves the marks. A leader that stops in between sends the same entries
//!   again, or the next one does: a [`Rewind`] skips those it knows. Its
//!   followers keep what they applied until the mark says it was sent, so
//!   whoever leads next goes on from it.
//! - **Bases.** A shard gets a base when the archive first sees it, when
//!   entries got lost between two rounds, and once the entries since the
//!   last take as many bytes as it did, or a day: playing them then takes
//!   no longer than reading the base. Images share the chunks that did not
//!   change between them.
//! - **Checks.** A new base says what the last one and the entries since
//!   must give: [`Audit::check`](audit::Audit::check) plays them, and compares. So an archive
//!   that would not restore, or a replica that went astray, shows while the
//!   cluster still runs.
//! - **Trims.** Files that no moment to be kept needs are removed
//!   ([`Trim`](trim::Trim)).
//! - **What it covers.** Every moment from a shard's first base to its
//!   mark's `closed`. A shard nobody writes to closes no moment, so its
//!   leader has it apply a `Tick` before a round.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oleaph_cft::{Index, Term, Trailed};
use oleaph_codec::DecodeError;
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::backup::Backup;
use crate::backup::rewind::{Played, Rewind, Unplayable};
use crate::config::Config;
use crate::replica::cft::Replica;
use crate::snapshot::SnapshotBytes;
use crate::types::NodeId;

use self::format::{Digest, Manifest, Mark, Section, page, sections};
use self::vault::Vault;

pub(crate) mod audit;
mod format;
pub(crate) mod trim;
mod vault;

const LOG: &str = "log";
const CHUNK: &str = "chunk";
const MARKS: &str = "mark";

/// About how many bytes of entries one file holds.
const PAGE: u64 = 8 << 20;

/// How far the clocks of two nodes may be apart for a restore to find the
/// first entries after a base at once. Further apart, it says that they
/// are missing.
const APART: Duration = Duration::from_secs(10 * 60);

/// The archive of a cluster.
#[derive(Debug, Clone)]
pub struct Archive {
    vault: Vault,
}

/// Why an archive could not be written, or gives nothing back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Broken {
    /// Its files could not be read or written, or a shard's state could not
    /// be read.
    #[error("archive I/O failed: {0}")]
    Io(#[from] io::Error),
    /// A file is damaged.
    #[error("{} is damaged: {error}", path.display())]
    Damaged {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        error: DecodeError,
    },
    /// A file is gone.
    #[error("{} is missing", .0.display())]
    Missing(PathBuf),
    /// It holds entries of the shard that the shard's log does not: it is
    /// another cluster's, or this one's from before it lost its last
    /// entries, or was restored. Archive to a new directory.
    #[error("the archive holds another log of {0}: archive to a new directory")]
    Foreign(ShardId),
    /// It does not cover the moment asked for.
    #[error(transparent)]
    Unplayable(#[from] Unplayable),
}

type Result<T, E = Broken> = std::result::Result<T, E>;

/// What a node sent to the archive in one round.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sent {
    /// How many entries.
    pub entries: usize,
    /// The shards of its bases.
    pub bases: Vec<ShardId>,
}

impl Archive {
    /// The archive in the directory `root`, which need not exist yet.
    #[must_use]
    pub const fn new(root: PathBuf) -> Self {
        Self {
            vault: Vault::new(root),
        }
    }

    /// Whether nothing was ever sent to it.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.vault.names(MARKS)?.is_empty())
    }

    /// Sends what the shards that `replicas`, those of `node`, lead applied
    /// since the last round, which they must keep ([`Settings::trailing`]),
    /// at `now` on this node's clock, then lets go of what the archive
    /// holds.
    ///
    /// It reads and writes files, and bases take long: run it where that
    /// holds up nothing.
    ///
    /// [`Settings::trailing`]: crate::Settings::trailing
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or written, or a shard's state
    /// cannot be read. What was not sent goes with the next round.
    /// [`Broken::Foreign`] when the archive holds entries that a shard's
    /// log does not.
    pub fn round<C: Config>(
        &self,
        node: NodeId,
        replicas: &[Arc<Replica<C>>],
        now: Deadline,
    ) -> Result<Sent> {
        let mut round = Round {
            archive: self,
            node,
            now,
            part: 0,
            page: Page::default(),
            sent: Sent::default(),
        };
        for replica in replicas {
            if replica.duty() == Duty::Mine {
                round.shard(replica)?;
            }
        }
        round.send()?;
        let sent = round.sent;
        for replica in replicas {
            if let Some(mark) = self.mark(replica.shard_id())? {
                same(replica, &mark)?;
                replica.archived(mark.last());
            }
        }
        Ok(sent)
    }

    /// The first moment `shard` can be restored at from an image of its
    /// own: `None` when the archive holds none.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn since(&self, shard: ShardId) -> Result<Option<Deadline>> {
        let bases = self.vault.names(&bases(shard))?;
        Ok(bases.iter().find_map(|name| moment(name)))
    }

    /// The last moment every shard can be restored at, as far as the
    /// archive knows: `None` when it holds none.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn until(&self) -> Result<Option<Deadline>> {
        let mut until = None;
        for name in self.vault.names(MARKS)? {
            let Some(mark) = number(&name).map(ShardId::new) else {
                continue;
            };
            if let Some(mark) = self.mark(mark)? {
                let closed = mark.closed().before();
                until = Some(until.map_or(closed, |until: Deadline| until.min(closed)));
            }
        }
        Ok(until)
    }

    /// Every shard as it was at the moment `to`.
    ///
    /// # Errors
    ///
    /// [`Broken::Unplayable`] when the archive does not cover the moment,
    /// and otherwise when it cannot be read, or a file is damaged.
    pub fn rewind(&self, to: Deadline) -> Result<Backup> {
        let mut rewind = Rewind::to(to);
        let mut from: Option<Deadline> = None;
        for shard in self.vault.names("base")? {
            let folder = format!("base/{shard}");
            let bases = self.vault.names(&folder)?;
            let last = bases
                .iter()
                .filter_map(|name| Some((moment(name)?, name)))
                .rfind(|(clock, _)| *clock <= to);
            if let Some((clock, name)) = last {
                rewind.start(&self.image(&folder, name)?)?;
                from = Some(from.map_or(clock, |from| from.min(clock)));
            }
        }
        let from = from.ok_or(Unplayable::Early)?;
        let mut early = Early::default();
        for name in self.pages(from)? {
            if rewind.is_there() {
                break;
            }
            early.extend(self.read(LOG, &name, sections)?);
            early.play(|section| play(&mut rewind, section))?;
        }
        if !rewind.is_there() {
            early.missing(|section| play(&mut rewind, section))?;
        }
        Ok(rewind.finish()?)
    }

    /// The pages that may hold entries applied at `clock` or later, in
    /// order.
    fn pages(&self, clock: Deadline) -> Result<impl Iterator<Item = String> + use<>> {
        let from = apart_from(clock);
        let names = self.vault.names(LOG)?.into_iter();
        Ok(names.filter(move |name| moment(name).is_some_and(|sent| sent >= from)))
    }

    /// How far it holds `shard`, if it does.
    fn mark(&self, shard: ShardId) -> Result<Option<Mark>> {
        let name = named(shard.get());
        self.vault
            .get(MARKS, &name)?
            .map(|framed| Mark::decode(&framed).map_err(|error| self.damaged(MARKS, &name, error)))
            .transpose()
    }

    /// Notes how far it holds `shard`.
    fn put_mark(&self, shard: ShardId, mark: &Mark) -> Result<()> {
        let name = named(shard.get());
        Ok(self.vault.put(MARKS, &name, &mark.encode()?)?)
    }

    /// The image of the base `name` in `folder`, its chunks put together.
    fn image(&self, folder: &str, name: &str) -> Result<SnapshotBytes> {
        let base = self.read(folder, name, Manifest::decode)?;
        let mut chunks = Vec::with_capacity(base.chunks().len());
        for digest in base.chunks() {
            let named = hex(digest);
            let chunk = self
                .vault
                .get(CHUNK, &named)?
                .ok_or_else(|| Broken::Missing(self.vault.path(CHUNK, &named)))?;
            if blake3::hash(&chunk) != *digest {
                return Err(self.damaged(CHUNK, &named, DecodeError::Checksum));
            }
            chunks.push(chunk);
        }
        Ok(SnapshotBytes::of_encoded(base.meta(), &chunks)?)
    }

    /// The file `name` in `folder`, which is there, as `decode` reads it.
    fn read<R>(
        &self,
        folder: &str,
        name: &str,
        decode: impl FnOnce(&[u8]) -> Result<R, DecodeError>,
    ) -> Result<R> {
        let framed = self
            .vault
            .get(folder, name)?
            .ok_or_else(|| Broken::Missing(self.vault.path(folder, name)))?;
        decode(&framed).map_err(|error| self.damaged(folder, name, error))
    }

    /// The error for a damaged file.
    fn damaged(&self, folder: &str, name: &str, error: DecodeError) -> Broken {
        Broken::Damaged {
            path: self.vault.path(folder, name),
            error,
        }
    }
}

/// One round of a node.
#[derive(Debug)]
struct Round<'a> {
    archive: &'a Archive,
    node: NodeId,
    now: Deadline,
    /// How many files it sent.
    part: u64,
    page: Page,
    sent: Sent,
}

/// What the next file of a round holds, and what to do once it is there.
#[derive(Debug, Default)]
struct Page {
    /// The sections, encoded one after the other.
    sections: Vec<u8>,
    count: u32,
    /// Where the file moves the marks.
    marks: BTreeMap<ShardId, Mark>,
}

/// The chunks of a base sent so far.
#[derive(Debug, Default)]
struct Pile {
    chunks: Vec<Digest>,
    bytes: u64,
}

impl Round<'_> {
    /// Sends what the shard of `replica`, which leads it, keeps past
    /// its mark, and a base when it needs one.
    fn shard<C: Config>(&mut self, replica: &Replica<C>) -> Result<()> {
        let shard = replica.shard_id();
        // What applies while it sends waits for the next round.
        let status = replica.status();
        let applied = Index::new(status.applied().unwrap_or_default());
        let mut mark = self.archive.mark(shard)?.unwrap_or(Mark::none());
        // A leader's log holds every entry that was ever applied.
        if mark.last().get() > status.last_log().unwrap_or_default() {
            return Err(Broken::Foreign(shard));
        }
        same(replica, &mark)?;
        while mark.last() < applied {
            let entries = match replica.trailed(mark.last(), PAGE) {
                Some(Trailed::Entries(entries)) => entries,
                Some(Trailed::Gone(before)) => {
                    mark.skip(before);
                    continue;
                }
                Some(_) | None => break,
            };
            self.sent.entries = self.sent.entries.saturating_add(entries.len());
            let section = Section::new(shard, mark.last(), entries);
            mark.reach(&section, self.page.add(&section)?);
            let _moved = self.page.marks.insert(shard, mark);
            if self.page.is_full() {
                self.send()?;
            }
        }
        if mark.is_afloat(self.now) && replica.is_initialized() {
            // The entries before it first, so that none are missing between
            // the last base's and this one's.
            self.send()?;
            mark.ground(self.now, self.base(replica)?);
            self.archive.put_mark(shard, &mark)?;
            self.sent.bases.push(shard);
        }
        Ok(())
    }

    /// Sends an image of the shard of `replica` as it is now: how many bytes
    /// its chunks take.
    fn base<C: Config>(&self, replica: &Replica<C>) -> Result<u64> {
        let shard = replica.shard_id();
        let vault = &self.archive.vault;
        let (picture, pile) = replica.picture(|pile: &mut Pile, chunk| {
            let len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            pile.bytes = pile.bytes.saturating_add(len);
            let digest = blake3::hash(&chunk);
            let name = hex(digest.as_bytes());
            if !vault.renew(CHUNK, &name)? {
                vault.put(CHUNK, &name, &chunk)?;
            }
            pile.chunks.push(digest.into());
            Ok(())
        })?;
        let name = format!(
            "{}-{}",
            named(picture.clock().millis()),
            named(picture.applied().get())
        );
        let folder = bases(shard);
        let manifest = Manifest::new(picture.into_meta(), pile.chunks);
        vault.put(&folder, &name, &manifest.encode()?)?;
        Ok(pile.bytes)
    }

    /// Sends the page, if it holds anything, then moves the marks it
    /// does.
    fn send(&mut self) -> Result<()> {
        let filled = std::mem::take(&mut self.page);
        if filled.count == 0 {
            return Ok(());
        }
        let name = format!(
            "{}-{}-{}",
            named(self.now.millis()),
            named(self.node.get()),
            named(self.part)
        );
        self.part = self.part.saturating_add(1);
        let framed = page(filled.count, &filled.sections)?;
        self.archive.vault.put(LOG, &name, &framed)?;
        for (shard, mark) in filled.marks {
            self.archive.put_mark(shard, &mark)?;
        }
        Ok(())
    }
}

impl Page {
    /// Adds `section`: how many bytes it takes.
    fn add(&mut self, section: &Section) -> io::Result<u64> {
        let before = self.sections.len();
        section.encode(&mut self.sections)?;
        self.count = self.count.saturating_add(1);
        let bytes = self.sections.len().saturating_sub(before);
        Ok(u64::try_from(bytes).unwrap_or(u64::MAX))
    }

    /// Whether it holds as much as a file should.
    fn is_full(&self) -> bool {
        u64::try_from(self.sections.len()).is_ok_and(|bytes| bytes >= PAGE)
    }
}

/// Sections read before others they follow: of a shard whose last leader's
/// file comes later, or which no split made yet.
#[derive(Debug, Default)]
struct Early(Vec<Section>);

impl Early {
    fn extend(&mut self, sections: Vec<Section>) {
        self.0.extend(sections);
    }

    /// Gives them to `play` until none follows what it played: it says what
    /// became of each.
    fn play(
        &mut self,
        mut play: impl FnMut(&Section) -> Result<Played, Unplayable>,
    ) -> Result<(), Unplayable> {
        // Each pass plays one at least, or is the last.
        for _pass in 0..self.0.len() {
            let before = self.0.len();
            for section in std::mem::take(&mut self.0) {
                let early = match play(&section) {
                    Err(Unplayable::Gap { .. }) => true,
                    played => played? == Played::Unborn,
                };
                self.0.extend(early.then_some(section));
            }
            if self.0.len() == before {
                break;
            }
        }
        Ok(())
    }

    /// Fails with what is missing before one that `play` refuses.
    fn missing(
        &self,
        mut play: impl FnMut(&Section) -> Result<Played, Unplayable>,
    ) -> Result<(), Unplayable> {
        self.0
            .iter()
            .try_for_each(|section| play(section).map(drop))
    }
}

/// Plays `section`: what became of its last entry.
fn play(rewind: &mut Rewind, section: &Section) -> Result<Played, Unplayable> {
    let mut last = Played::Known;
    for (index, entry) in section.entries() {
        last = rewind.play(section.shard(), index, entry)?;
        if last == Played::Unborn {
            break;
        }
    }
    Ok(last)
}

/// Fails when `replica` applied another entry than the last `mark` says the
/// archive holds, as far as it still knows.
fn same<C: Config>(replica: &Replica<C>, mark: &Mark) -> Result<()> {
    match replica.trailed_term(mark.last()) {
        Some(term) if mark.term() != Term::ZERO && mark.term() != term => {
            Err(Broken::Foreign(replica.shard_id()))
        }
        Some(_) | None => Ok(()),
    }
}

/// The earliest moment a page may be sent at, on another node's clock, that
/// holds an entry applied at `clock` or later.
fn apart_from(clock: Deadline) -> Deadline {
    let apart = u64::try_from(APART.as_millis()).unwrap_or(u64::MAX);
    Deadline::new(clock.millis().saturating_sub(apart))
}

/// The folder of the bases of `shard`.
fn bases(shard: ShardId) -> String {
    format!("base/{}", named(shard.get()))
}

/// `number` in the name of a file.
fn named(number: u64) -> String {
    format!("{number:016x}")
}

/// The number [`named`] wrote.
fn number(name: &str) -> Option<u64> {
    u64::from_str_radix(name, 16).ok()
}

/// The moment the name of a page or a base starts with.
fn moment(name: &str) -> Option<Deadline> {
    let (moment, _) = name.split_once('-')?;
    number(moment).map(Deadline::new)
}

/// `digest` in the name of a chunk.
fn hex(digest: &Digest) -> String {
    blake3::Hash::from_bytes(*digest).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use oleaph_cft::{Entry, Index, Payload, Term};
    use oleaph_shard::ShardId;

    use super::{Early, PAGE, Page, Section};
    use crate::backup::rewind::{Played, Unplayable};

    /// The entry after `after` alone.
    fn section(after: u64) -> Section {
        let entry = Entry::new(Term::new(1), Payload::Blank);
        Section::new(ShardId::FIRST, Index::new(after), vec![entry])
    }

    #[test]
    fn sections_play_in_the_order_they_follow_each_other() {
        let mut early = Early::default();
        early.extend([5, 2, 1, 0].map(section).into());
        let mut played = Index::ZERO;
        let mut tried = 0;
        early
            .play(|section| {
                tried += 1;
                let (found, _) = section.entries().next().unwrap();
                let next = played.next().unwrap();
                if found != next {
                    let shard = section.shard();
                    return Err(Unplayable::Gap { shard, next, found });
                }
                played = found;
                Ok(Played::Before)
            })
            .unwrap();
        assert_eq!(played, Index::new(3), "up to what is missing");
        assert_eq!(early.0.len(), 1, "the last waits");
        assert_eq!(tried, 4 + 3 + 2 + 1, "until a pass plays none");
    }

    #[test]
    fn a_page_is_full_once_it_holds_what_a_file_should() {
        let size = usize::try_from(PAGE).unwrap();
        let mut page = Page {
            sections: vec![0; size - 1],
            ..Page::default()
        };
        assert!(!page.is_full());
        page.sections.push(0);
        assert!(page.is_full());
    }
}
