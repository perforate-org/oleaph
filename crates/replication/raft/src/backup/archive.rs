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
//! <archive>/mark/<node>                  how far the archive holds each shard,
//!                                        as far as `node` knows
//! <archive>/check/<shard>/<base>         whether `base` is what the one before
//!                                        it and the entries between give
//! <archive>/held/<space>-<digest>    a chunk that shards of a space
//!                                        name, which lies beside them
//! <archive>/gone/<space>-<digest>    since when none does
//! <archive>/release/<release>        a release that wrote to it, see
//!                                    oleaph_release
//! ```
//!
//! Numbers in names are 16 hexadecimal digits, so that names sort as they
//! do. A moment is all the nanoseconds of it: a base named by less would
//! seem to serve moments before it. Each file is an `oleaph_codec::Format`, checksum last, but for
//! chunks, which are named by the BLAKE3 hash of their bytes.
//!
//! - **Rounds.** Each node sends, every so often, what the shards it leads
//!   applied since their marks ([`Archive::round`]), all in one file, then
//!   moves the marks. A leader that stops in between sends the same entries
//!   again, or the next one does: a [`Rewind`] skips those it knows. The
//!   marks of all shards are one file for each node, and those that reach
//!   furthest hold: however many shards there are, a round reads and writes
//!   as few files, each of which an object store charges for. The leader's
//!   followers keep what they applied until the mark says it was sent, so
//!   whoever leads next goes on from it.
//!   What a leader keeps is bounded, and entries it let go of before they
//!   were sent are moments the archive does not give back. So a round lets
//!   go of entries as soon as a file holds them, and goes on sending those
//!   of every shard while it sends a base, which may take long.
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

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oleaph_cft::{Index, Term, Trailed};
use oleaph_codec::DecodeError;
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_release::{self as release, Foreign};
use oleaph_shard::{ShardId, ShardState};
use oleaph_storage::Deadline;
use oleaph_vault::{Directory, Vault};

use crate::backup::Backup;
use crate::backup::rewind::{Played, Rewind, Unplayable};
use crate::config::Config;
use crate::replica::cft::Replica;
use crate::snapshot::SnapshotBytes;
use crate::types::NodeId;

use self::format::{Digest, Manifest, Mark, Marks, Section, page, sections};
use self::last::Last;
use self::library::{Find, Library};

pub(crate) mod audit;
mod format;
pub(crate) mod held;
pub(crate) mod last;
pub(crate) mod library;
pub(crate) mod trim;

const LOG: &str = "log";
const BASES: &str = "base";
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
    vault: Arc<dyn Vault>,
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
    #[error("{path} is damaged: {error}")]
    Damaged {
        /// The file.
        path: String,
        /// What is wrong.
        error: io::Error,
    },
    /// A file is gone.
    #[error("{0} is missing")]
    Missing(String),
    /// It holds entries of the shard that the shard's log does not: it is
    /// another cluster's, or this one's from before it lost its last
    /// entries, or was restored. Archive to a new directory.
    #[error("the archive holds another log of {0}: archive to a new directory")]
    Foreign(ShardId),
    /// Another release wrote it.
    #[error(transparent)]
    Release(#[from] Foreign),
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
    pub fn new(root: PathBuf) -> Self {
        Self::on(Directory::new(root))
    }

    /// The archive whose files `vault` holds.
    #[must_use]
    pub fn on(vault: impl Vault + 'static) -> Self {
        Self {
            vault: Arc::new(vault),
        }
    }

    /// Where its files are, for what else a node keeps there, in folders of
    /// its own.
    #[must_use]
    pub fn vault(&self) -> &dyn Vault {
        self.vault.as_ref()
    }

    /// Where its files are, for whoever reads them for longer than this
    /// lasts.
    #[must_use]
    pub fn shared(&self) -> Arc<dyn Vault> {
        Arc::clone(&self.vault)
    }

    /// The bytes of `name` in `folder`, if it is there.
    ///
    /// # Errors
    ///
    /// When it cannot be read. [`Broken::Damaged`] when the vault says that
    /// it is not as it was put.
    pub fn get(&self, folder: &str, name: &str) -> Result<Option<Vec<u8>>> {
        self.vault.get(folder, name).map_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData {
                self.damaged(folder, name, error)
            } else {
                error.into()
            }
        })
    }

    /// Has it be this release's, before anything is sent to it. To be asked
    /// before each round: someone may have cleared it since the last.
    ///
    /// # Errors
    ///
    /// [`Broken::Release`] when it is another's, or cannot be reached.
    pub fn claim(&self) -> Result<()> {
        Ok(release::claim(self.vault(), || self.is_used())?)
    }

    /// Checks that this release reads it, or that it holds nothing.
    ///
    /// # Errors
    ///
    /// As [`Archive::claim`].
    pub fn check(&self) -> Result<()> {
        match release::check(self.vault()) {
            Err(Foreign::Unnamed(_)) if !self.is_used()? => Ok(()),
            checked => Ok(checked?),
        }
    }

    /// Whether anything is there, whoever put it, but the folder that another
    /// node may be about to name its release in.
    fn is_used(&self) -> io::Result<bool> {
        let names = self.vault.names("")?;
        Ok(names.iter().any(|name| name != release::FOLDER))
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
    /// by `clock`, this node's, and lets go of what the archive holds.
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
        clock: impl Fn() -> Deadline,
    ) -> Result<Sent> {
        let mut round = Round {
            archive: self,
            node,
            replicas,
            clock: &clock,
            part: 0,
            page: Page::default(),
            marks: self.marks()?,
            grounding: None,
            sent: Sent::default(),
        };
        round.entries()?;
        for replica in replicas {
            round.ground(replica)?;
        }
        Ok(round.sent)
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
        Ok(self.marks()?.until())
    }

    /// Every shard as it was at the moment `to`, with the apps of then: their
    /// bodies are those that `find` finds in the meta shard.
    ///
    /// # Errors
    ///
    /// [`Broken::Unplayable`] when the archive does not cover the moment,
    /// and otherwise when it cannot be read, or a file is damaged.
    pub fn rewind(&self, to: Deadline, find: Find) -> Result<Backup> {
        let library = self.library(to, find);
        let mut rewind = Rewind::to(to).reading_from(Arc::new(library));
        let serving = self.serving(to)?;
        for Serving { shard, name, .. } in &serving {
            rewind.start(&self.image(&bases(*shard), name)?)?;
        }
        let from = serving.iter().map(|base| base.clock).min();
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

    /// The meta shard as it was at `at` or up to ten minutes after, as far as
    /// the archive reaches: `None` when it has no image of it.
    ///
    /// # Errors
    ///
    /// As [`Archive::rewind`].
    pub fn recorded(&self, at: Deadline) -> Result<Option<ShardState>> {
        let to = at.after(APART);
        let Some(base) = self.last_base(ShardId::META, to)? else {
            return Ok(None);
        };
        let mut rewind = Rewind::to(to);
        rewind.start(&self.image(&bases(base.shard), &base.name)?)?;
        let mut early = Early::default();
        for page in self.pages(base.clock)? {
            if rewind.is_there() {
                break;
            }
            let mut sections = self.read(LOG, &page, sections)?;
            sections.retain(|section| section.shard() == ShardId::META);
            early.extend(sections);
            early.play(|section| play(&mut rewind, section))?;
        }
        // Its entries may end before.
        Ok(rewind.into_state(ShardId::META))
    }

    /// The bodies that the meta shard had at the moment `at`, or shortly
    /// after: its clock may be behind that of a shard which ran an app just
    /// installed.
    fn library(&self, at: Deadline, find: Find) -> Library {
        let archive = self.clone();
        // One that cannot be read lacks them all, which whoever plays the
        // shard tells.
        Library::new(move || archive.recorded(at).ok().flatten(), find)
    }

    /// The moment, by any node's clock, that an image of each of `shards` was
    /// taken after, if the meta shard may lose at `now` what they need no
    /// more: `None` when one has none.
    ///
    /// A restore to just before an image plays the log from the one before it,
    /// and reads the meta shard as of ten minutes after that moment
    /// ([`Archive::recorded`]). So an image counts once those are over, and as
    /// long again for what the clocks of nodes differ by.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn grounded(
        &self,
        shards: impl IntoIterator<Item = ShardId>,
        now: Deadline,
    ) -> Result<Option<Deadline>> {
        let settled = now.ago(APART).ago(APART);
        let mut oldest = Deadline::MAX;
        for shard in shards {
            let Some(last) = self.last_base(shard, settled)? else {
                return Ok(None);
            };
            oldest = oldest.min(last.clock);
        }
        Ok(Some(oldest.ago(APART)))
    }

    /// The last base of each shard that is not after `to`.
    fn serving(&self, to: Deadline) -> Result<Vec<Serving>> {
        let mut serving = Vec::new();
        for shard in self.vault.names(BASES)? {
            let Some(shard) = number(&shard).map(ShardId::new) else {
                continue;
            };
            serving.extend(self.last_base(shard, to)?);
        }
        Ok(serving)
    }

    /// The last base of `shard` that is not after `to`.
    fn last_base(&self, shard: ShardId, to: Deadline) -> Result<Option<Serving>> {
        let names = self.vault.names(&bases(shard))?.into_iter();
        let mut names = names.filter_map(|name| Some((moment(&name)?, name)));
        let last = names.rfind(|(clock, _)| *clock <= to);
        Ok(last.map(|(clock, name)| Serving { shard, clock, name }))
    }

    /// The pages that may hold entries applied at `clock` or later, in
    /// order.
    fn pages(&self, clock: Deadline) -> Result<impl Iterator<Item = String> + use<>> {
        let from = apart_from(clock);
        let names = self.vault.names(LOG)?.into_iter();
        Ok(names.filter(move |name| moment(name).is_some_and(|sent| sent >= from)))
    }

    /// How far it holds every shard.
    fn marks(&self) -> Result<Marks> {
        let mut marks = Marks::default();
        for name in self.vault.names(MARKS)? {
            marks.learn(self.read(MARKS, &name, Marks::decode)?);
        }
        Ok(marks)
    }

    /// The chunks of the last base of `shard`, as far as it can be read:
    /// none, when it has none.
    fn chunks(&self, shard: ShardId) -> Result<BTreeSet<Digest>> {
        let folder = bases(shard);
        let Some(last) = self.vault.names(&folder)?.pop() else {
            return Ok(BTreeSet::new());
        };
        match self.read(&folder, &last, Manifest::decode) {
            Ok(base) => Ok(base.chunks().iter().copied().collect()),
            Err(Broken::Damaged { .. } | Broken::Missing(_)) => Ok(BTreeSet::new()),
            Err(error) => Err(error),
        }
    }

    /// The image of the base `name` in `folder`, its chunks put together.
    fn image(&self, folder: &str, name: &str) -> Result<SnapshotBytes> {
        let base = self.read(folder, name, Manifest::decode)?;
        let mut chunks = Vec::with_capacity(base.chunks().len());
        for digest in base.chunks() {
            let named = hex(digest);
            let chunk = self
                .get(CHUNK, &named)?
                .ok_or_else(|| Broken::Missing(self.vault.place(CHUNK, &named)))?;
            if blake3::hash(&chunk) != *digest {
                return Err(self.damaged(CHUNK, &named, DecodeError::Checksum));
            }
            chunks.push(chunk);
        }
        Ok(SnapshotBytes::of_encoded(base.meta(), &chunks)?)
    }

    /// The files that give back the last moment it holds every shard at:
    /// `None` when there is none yet, a shard is too new, or entries got lost
    /// shortly before. There is one a few rounds later.
    ///
    /// Nodes may send to it and trim it meanwhile: what a trim removes, the
    /// last moment needs no more.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or a file that says which others are needed is
    /// damaged.
    pub fn last(&self) -> Result<Option<Last>> {
        last::last(self)
    }

    /// The file `name` in `folder`, which is there, as `decode` reads it.
    fn read<R>(
        &self,
        folder: &str,
        name: &str,
        decode: impl FnOnce(&[u8]) -> Result<R, DecodeError>,
    ) -> Result<R> {
        let framed = self
            .get(folder, name)?
            .ok_or_else(|| Broken::Missing(self.vault.place(folder, name)))?;
        decode(&framed).map_err(|error| self.damaged(folder, name, error))
    }

    /// The error for a damaged file.
    fn damaged(
        &self,
        folder: &str,
        name: &str,
        error: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Broken {
        Broken::Damaged {
            path: self.vault.place(folder, name),
            error: io::Error::new(io::ErrorKind::InvalidData, error),
        }
    }
}

/// The base a shard is restored from.
#[derive(Debug)]
struct Serving {
    shard: ShardId,
    /// The shard's clock then.
    clock: Deadline,
    /// The file, in the folder of the shard's bases.
    name: String,
}

/// One round of a node.
#[derive(Debug)]
struct Round<'a, C: Config, Clock> {
    archive: &'a Archive,
    node: NodeId,
    replicas: &'a [Arc<Replica<C>>],
    clock: &'a Clock,
    /// How many files it sent.
    part: u64,
    page: Page,
    /// How far the archive holds each shard.
    marks: Marks,
    /// The shard whose base it sends, and what it sent of its entries since
    /// that began.
    grounding: Option<(ShardId, Meanwhile)>,
    sent: Sent,
}

/// What a round sent of a shard's entries while it sent its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meanwhile {
    /// All it applied, of so many bytes.
    Sent(u64),
    /// Not all: the shard let go of some first.
    Lost,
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
    /// Those it put, as the last base does not have them.
    sent: BTreeSet<Digest>,
}

impl<C: Config, Clock: Fn() -> Deadline> Round<'_, C, Clock> {
    /// Sends what the shards this node leads keep past their marks, then lets
    /// go of what the archive holds of every shard.
    fn entries(&mut self) -> Result<()> {
        let replicas = self.replicas;
        for replica in replicas {
            if replica.duty() == Duty::Mine {
                self.entries_of(replica)?;
            }
        }
        self.send()?;
        for replica in replicas {
            let mark = self.marks.of(replica.shard_id());
            same(replica, &mark)?;
            replica.archived(mark.last());
        }
        Ok(())
    }

    /// Adds to the page what the shard of `replica`, which leads it, keeps
    /// past its mark, and sends each page that is full.
    fn entries_of(&mut self, replica: &Replica<C>) -> Result<()> {
        let shard = replica.shard_id();
        // What applies while it sends waits for the next round.
        let status = replica.status();
        let applied = Index::new(status.applied().unwrap_or_default());
        let mut mark = self.marks.of(shard);
        // A leader's log holds every entry that was ever applied.
        if mark.last().get() > status.last_log().unwrap_or_default() {
            return Err(Broken::Foreign(shard));
        }
        same(replica, &mark)?;
        while mark.last().next().is_some_and(|next| applied >= next) {
            let entries = match replica.trailed(mark.last(), PAGE) {
                Some(Trailed::Entries(entries)) => entries,
                Some(Trailed::Gone(before)) => {
                    mark.skip(before);
                    self.meanwhile(shard, |_| Meanwhile::Lost);
                    continue;
                }
                Some(_) | None => break,
            };
            self.sent.entries = self.sent.entries.saturating_add(entries.len());
            let section = Section::new(shard, mark.last(), entries);
            let bytes = self.page.add(&section)?;
            mark.reach(&section, bytes);
            self.meanwhile(shard, |before| match before {
                Meanwhile::Sent(before) => Meanwhile::Sent(before.saturating_add(bytes)),
                Meanwhile::Lost => Meanwhile::Lost,
            });
            let _moved = self.page.marks.insert(shard, mark);
            if self.page.is_full() {
                self.send()?;
            }
        }
        Ok(())
    }

    /// Notes what became of entries of `shard`, if it is the one whose base
    /// goes.
    fn meanwhile(&mut self, shard: ShardId, now: impl FnOnce(Meanwhile) -> Meanwhile) {
        if let Some((grounding, meanwhile)) = &mut self.grounding
            && *grounding == shard
        {
            *meanwhile = now(*meanwhile);
        }
    }

    /// Sends a base of the shard of `replica`, if this node leads it and it
    /// needs one.
    fn ground(&mut self, replica: &Replica<C>) -> Result<()> {
        let shard = replica.shard_id();
        let now = (self.clock)();
        let needs = self.marks.of(shard).is_afloat(now);
        if replica.duty() != Duty::Mine || !needs || !replica.is_initialized() {
            return Ok(());
        }
        // The entries before it first, so that none are missing between
        // the last base's and this one's.
        self.entries()?;
        self.grounding = Some((shard, Meanwhile::Sent(0)));
        let bytes = self.base(replica)?;
        self.sent.bases.push(shard);
        // One that entries after it are missing from serves no moment past
        // them: the shard still needs another.
        if let Some((_, Meanwhile::Sent(since))) = self.grounding.take() {
            let mut mark = self.marks.of(shard);
            mark.ground(now, bytes, since);
            self.marks.set(shard, mark);
            self.note()?;
        }
        Ok(())
    }

    /// Sends what the shards keep past their marks, when that of one is as
    /// much as a file holds.
    fn keep_up(&mut self) -> io::Result<()> {
        let much = |replica: &Arc<Replica<C>>| replica.unarchived() >= PAGE;
        if !self.replicas.iter().any(much) {
            return Ok(());
        }
        self.entries().map_err(|broken| {
            if let Broken::Io(error) = broken {
                error
            } else {
                io::Error::other(broken)
            }
        })
    }

    /// Sends an image of the shard of `replica` as it is now, and what the
    /// shards apply meanwhile: how many bytes its chunks take.
    fn base(&mut self, replica: &Replica<C>) -> Result<u64> {
        let shard = replica.shard_id();
        let vault = Arc::clone(&self.archive.vault);
        let there = self.archive.chunks(shard)?;
        let (picture, pile) = replica.picture(|pile: &mut Pile, chunk| {
            let len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            pile.bytes = pile.bytes.saturating_add(len);
            let digest = blake3::hash(&chunk).into();
            if !there.contains(&digest) && pile.sent.insert(digest) {
                vault.put(CHUNK, &hex(&digest), &chunk)?;
            }
            pile.chunks.push(digest);
            self.keep_up()
        })?;
        let name = format!(
            "{}-{}",
            named(picture.clock().nanos()),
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
            named((self.clock)().nanos()),
            named(self.node.get()),
            named(self.part)
        );
        self.part = self.part.saturating_add(1);
        let framed = page(filled.count, &filled.sections)?;
        self.archive.vault.put(LOG, &name, &framed)?;
        for (shard, mark) in filled.marks {
            self.marks.set(shard, mark);
        }
        self.note()
    }

    /// Notes how far the archive holds each shard.
    fn note(&self) -> Result<()> {
        let (name, marks) = (named(self.node.get()), self.marks.encode()?);
        Ok(self.archive.vault.put(MARKS, &name, &marks)?)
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
    clock.ago(APART)
}

/// The folder of the bases of `shard`.
fn bases(shard: ShardId) -> String {
    format!("{BASES}/{}", named(shard.get()))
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
    number(moment).map(Deadline::from_nanos)
}

/// `digest` in the name of a chunk.
fn hex(digest: &Digest) -> String {
    blake3::Hash::from_bytes(*digest).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use oleaph_cft::{Entry, Index, Payload, Term};
    use oleaph_shard::ShardId;

    use super::{Archive, Broken, Early, PAGE, Page, Section};
    use crate::backup::rewind::{Played, Unplayable};

    /// The entry after `after` alone.
    fn section(after: u64) -> Section {
        let entry = Entry::new(Term::new(1), Payload::Blank);
        Section::new(ShardId::FIRST, Index::new(after), vec![entry])
    }

    #[test]
    fn a_node_claims_what_another_is_about_to_name() {
        let root = tempfile::tempdir().unwrap();
        // The other made the folder, and not the file in it yet.
        std::fs::create_dir_all(root.path().join("release")).unwrap();
        let archive = Archive::new(root.path().to_owned());
        archive.check().unwrap();
        archive.claim().unwrap();
        archive.check().unwrap();
    }

    #[test]
    fn files_that_no_release_is_named_beside_are_refused() {
        let root = tempfile::tempdir().unwrap();
        for folder in ["release", "marks"] {
            std::fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        let archive = Archive::new(root.path().to_owned());
        assert!(matches!(archive.check(), Err(Broken::Release(_))));
        assert!(matches!(archive.claim(), Err(Broken::Release(_))));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_said_to_be_damaged() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("log").join("1")).unwrap();
        let archive = Archive::new(root.path().to_owned());
        let failed = archive.get("log", "1").unwrap_err();
        assert!(matches!(failed, Broken::Io(_)), "{failed}");
        assert_eq!(archive.get("log", "2").unwrap(), None);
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
