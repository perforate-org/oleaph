//! The states a replica held at its checkpoints, so that it can forget the
//! blocks that made them.
//!
//! All of a state but its keys is kept in chunks, each in a file of its
//! own under `chunks/`, named by its hash in hex. The keys are kept as
//! their medium keeps them, in files under `keys/` ([`Shelf`]). A state at
//! a height is file `<height as 20 digits>.state`: its [`Manifest`], then
//! the twigs its keys are handed over by, their count first, then its
//! shelf. Beside it, in `<height as 20 digits>.shown`, is what shows that
//! state to others, once the member has it. A chunk that two states share is written once: a checkpoint
//! writes only the chunks the store lacks, which are those its blocks
//! changed, and of the keys only those its blocks wrote. A chunk no kept
//! state names is removed once the states that named it are forgotten.
//!
//! The first chunk of a state holds the record of the leaders' last turns,
//! then the clock and which chunks hold the receipts of its recent
//! ingress, then the open imports, then the shard's terms; the chunks of
//! the receipts follow, then one of each parcel the imports staged, in
//! the order they list them, then what is kept for the apps, then the
//! chains of its callers, then the head
//! of the shard's state.
//! The chunks of its graph's pages are kept by themselves ([`graph`]): of most,
//! only the pages that changed since the state before are written, into
//! `<height as 20 digits>.patches`.
//! The root of a certified checkpoint names the chunks and the keys.
//!
//! The files of a state and of what shows it end in a checksum of the rest.
//! Every file is written to a temporary file, synced and renamed into
//! place; a state's chunks and keys are durable before its manifest is, and
//! leftover temporary files are removed on open.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::mem;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use oleaph_beacon::Draws;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Path as Way, Twig};
#[cfg(test)]
use oleaph_graph::Renewal;
use oleaph_graph::{Partitions, Roots};
use oleaph_shard::FieldedShard;
use oleaph_storage::{Fielded, Gathered, Gathering, Shelf, Shelved, Shelving, Stock, Version};
use oleaph_wal::{disk, sync_dir};

use super::certified::{Before, Cuts};
use super::imports::Imports;
use super::pieces::{Grain, Larder, Piece, Portion};
use super::receipts::Receipts;
use super::rules::apps::Apps;
use super::terms::Terms;
use crate::checkpoint::{ChunkHash, Framed, Height, Manifest, Milestone, Tips};
use crate::order::callers::Callers;
use crate::replica::Annals;
use crate::wire::{put_count, read_count};
pub(crate) use backlog::Backlog;
pub use births::Fate;
pub(crate) use births::{Birth, Birthmark, Births};
pub(crate) use graph::{Chunks, Drawn, Grown};
use graph::{Lasts, Patches};
pub(crate) use lost::is_loss;
use scribe::Scribe;
pub use slack::{KeysIn, Slack};

const SUFFIX: &str = ".state";
const TEMP_PREFIX: &str = ".state-";

/// The suffix of the file of what shows a state to others.
const SHOWN: &str = ".shown";

/// The directory of the chunks, in the directory of the states.
const CHUNKS: &str = "chunks";

/// The directory of the keys, in the directory of the states.
const KEYS: &str = "keys";

/// The suffix of the file of the pages of its graph's chunks that changed.
const PATCHES: &str = ".patches";

mod backlog;
mod births;
mod graph;
mod lost;
mod scribe;
mod slack;

/// What a replica keeps of its state at a checkpoint: the shard's state,
/// the receipts of its recent ingress, its open imports, what it
/// keeps for its apps, its terms, the turns of its leaders on record and
/// its callers' chains.
#[cfg(test)]
pub(crate) type Parts<'kept> = (
    &'kept FieldedShard,
    &'kept Receipts,
    &'kept Imports,
    &'kept Apps,
    &'kept Terms,
    &'kept Annals,
    &'kept Callers,
    &'kept Draws,
);

/// What a replica keeps of its state at a checkpoint, as [`decode`]
/// reads it back: the shard's state, the receipts of its recent ingress,
/// its open imports, what it keeps for its apps, its terms, the turns of
/// its leaders on record, its callers' chains and what its committee dealt.
pub(crate) type Kept = (
    FieldedShard,
    Receipts,
    Imports,
    Apps,
    Terms,
    Annals,
    Callers,
    Draws,
);

/// The keys of a state at a checkpoint, as they are to be kept.
#[derive(Debug)]
pub(crate) struct Keeps {
    /// Subtrees of the tree over them, side by side, all of it together.
    twigs: Vec<Twig>,
    /// How much of them goes in one, at most.
    grain: Grain,
    /// What is to learn how much does.
    cuts: Cuts,
    /// How they are written: not at all, for a ledger that keeps none.
    shelving: Option<Shelving>,
}

impl Keeps {
    /// Those whose tree `twigs` make, each of no more than `grain`, written by
    /// `shelving`: `cuts` learn what each came to.
    pub(crate) fn new(
        (twigs, cuts): (Vec<Twig>, Cuts),
        grain: Grain,
        shelving: Option<Shelving>,
    ) -> Self {
        Self {
            twigs,
            grain,
            cuts,
            shelving,
        }
    }
}

/// A replica's state at one of its checkpoints, named by its manifest,
/// with the chunks it cut afresh, which the store may lack, and its keys.
#[derive(Debug)]
pub(crate) struct Snapshot {
    milestone: Milestone,
    manifest: Manifest,
    fresh: Vec<(ChunkHash, Vec<u8>)>,
    graph: Drawn,
    keys: Keeps,
    /// The shards split off before it that are to be on disk first.
    births: Births,
}

impl Snapshot {
    /// The state in `pieces`, in order, `graph` and `keys`, at `height`.
    ///
    /// # Errors
    ///
    /// When the twigs of the keys make no tree.
    pub(crate) fn of(
        height: Height,
        pieces: impl IntoIterator<Item = Piece>,
        graph: Drawn,
        keys: Keeps,
    ) -> io::Result<Self> {
        let mut hashes = Vec::new();
        let mut fresh = Vec::new();
        for piece in pieces {
            hashes.push(piece.hash());
            if let Piece::Fresh(hash, bytes) = piece {
                fresh.push((hash, bytes));
            }
        }
        let root = Twig::root(&keys.twigs);
        let root = root.ok_or_else(|| io::Error::other("subtrees of no tree"))?;
        let manifest = Manifest::named(hashes, graph.list(), root);
        Ok(Self {
            milestone: Milestone::new(height, manifest.root()),
            manifest,
            fresh,
            graph,
            keys,
            births: Births::default(),
        })
    }

    /// The same, which is written once each of `births` is on disk.
    pub(crate) fn after(self, births: Births) -> Self {
        Self { births, ..self }
    }

    /// The state it is, as a later ledger says it was kept.
    pub(crate) const fn milestone(&self) -> Milestone {
        self.milestone
    }

    /// The chunks it cut afresh.
    #[cfg(test)]
    pub(crate) fn fresh(&self) -> &[(ChunkHash, Vec<u8>)] {
        &self.fresh
    }
}

/// A state a replica kept, as it finds it when it starts again.
#[derive(Debug)]
pub(crate) struct Stored {
    milestone: Milestone,
    /// All but the keys and the graph, framed.
    framed: Vec<u8>,
    graph: Grown,
    /// The keys, where they are kept from now on too.
    keys: Fielded,
    /// Where the tree over them was cut.
    cuts: Cuts,
}

impl Stored {
    /// The state it is.
    #[cfg(test)]
    pub(crate) const fn milestone(&self) -> Milestone {
        self.milestone
    }

    /// Where the tree over its keys was cut: what the next goes by.
    pub(crate) fn cuts(&self) -> Cuts {
        self.cuts.clone()
    }

    /// All but the keys, framed.
    pub(crate) fn framed(&self) -> &[u8] {
        &self.framed
    }

    /// What it holds, all of it, with the trees over its graph, the state
    /// kept before it, and the state it is.
    ///
    /// # Errors
    ///
    /// When it holds none.
    pub(crate) fn decode(self) -> Result<(Kept, Roots, (Before, Milestone)), DecodeError> {
        let (graph, roots) = self.graph;
        let (kept, before) = decode(&self.framed, self.keys, graph)?;
        Ok((kept, roots, (before, self.milestone)))
    }
}

/// The chunks of a state at a checkpoint before the shard's: the
/// replica's own, then those of its receipts, then the parcels its
/// imports staged, then what it keeps for its apps, then its callers'
/// chains. `start` is where
/// the committee's consensus starts again at that height, as it writes
/// it: none for a consensus that starts from the last block alone.
///
/// # Errors
///
/// When a part does not encode.
pub(crate) fn leading(
    (receipts, imports, apps, terms, annals, callers, draws): (
        &mut Receipts,
        &Imports,
        &mut Apps,
        &Terms,
        &Annals,
        &Callers,
        &Draws,
    ),
    start: &[u8],
    before: Before,
) -> io::Result<Vec<Piece>> {
    let mut own = Vec::new();
    annals.encode(&mut own)?;
    put_bytes(&mut own, start)?;
    let rolls = receipts.cut(&mut own)?;
    let parcels = imports.encode(&mut own)?;
    let apps = apps.cut(&mut own)?;
    let chains = callers.encode(&mut own)?;
    terms.encode(&mut own)?;
    draws.encode(&mut own)?;
    before.encode(&mut own)?;
    let mut pieces = vec![Piece::fresh(own)];
    pieces.extend(rolls);
    pieces.extend(parcels.into_iter().map(Piece::fresh));
    pieces.extend(apps);
    pieces.extend(chains.into_iter().map(Piece::fresh));
    Ok(pieces)
}

/// `parts` without the keys and the graph, framed, with where the consensus starts
/// again, `start`, and the state last kept before, `kept`, as they arrive
/// from the others.
///
/// # Errors
///
/// When a part does not encode.
#[cfg(test)]
pub(crate) fn encode(parts: Parts<'_>, start: &[u8], before: Before) -> io::Result<Vec<u8>> {
    let (state, receipts, imports, apps, terms, annals, callers, draws) = parts;
    let (mut receipts, mut apps) = (receipts.clone(), apps.clone());
    let own = (
        &mut receipts,
        imports,
        &mut apps,
        terms,
        annals,
        callers,
        draws,
    );
    let mut chunks: Vec<Vec<u8>> = leading(own, start, before)?
        .into_iter()
        .map(|piece| match piece {
            Piece::Fresh(_, bytes) => Ok(bytes),
            Piece::Kept(_) => Err(io::Error::other("a checkpoint had the chunk")),
        })
        .collect::<io::Result<_>>()?;
    chunks.push(state.head()?);
    Framed::frame(&chunks)
}

/// The leaves of the tree over the keys of `state`.
#[cfg(test)]
pub(crate) fn leaves(state: &FieldedShard) -> oleaph_storage::StateLeaves {
    let all = state.kv().all_versions().map(|record| {
        let (key, versions) = record.unwrap();
        let mut content = Vec::new();
        versions.encode(&mut content).unwrap();
        (Fielded::label(&key), content)
    });
    all.collect()
}

/// What `framed`, all of a state but its keys and its graph, `keys` and
/// `graph` hold.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn decode(
    framed: &[u8],
    keys: Fielded,
    graph: Partitions,
) -> Result<(Kept, Before), DecodeError> {
    let mut chunks = Framed::read(framed)?.chunks();
    let mut own = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
    let annals = Annals::decode(&mut own)?;
    let _start = own.bytes()?;
    let receipts = Receipts::decode(&mut own, &mut chunks)?;
    let imports = Imports::decode(&mut own, &mut chunks)?;
    let apps = Apps::decode(&mut own, &mut chunks)?;
    let callers = Callers::decode(&mut own, &mut chunks)?;
    let terms = Terms::decode(&mut own)?;
    let draws = Draws::decode(&mut own)?;
    let before = Before::decode(&mut own)?;
    own.finish()?;
    let head = chunks.next().ok_or(DecodeError::Truncated)?;
    if chunks.next().is_some() {
        return Err(DecodeError::Trailing);
    }
    let state = FieldedShard::beside(keys, head, graph)?;
    Ok((
        (
            state, receipts, imports, apps, terms, annals, callers, draws,
        ),
        before,
    ))
}

/// The annals that `encoded`, a state framed, holds: they come first, so
/// the state need not decode.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn annals(encoded: &[u8]) -> Result<Annals, DecodeError> {
    let head = Framed::read(encoded)?
        .chunks()
        .next()
        .ok_or(DecodeError::Truncated)?;
    Annals::decode(&mut Reader::new(head))
}

/// Where the committee's consensus starts again at the height of
/// `encoded`, a state framed, as it wrote it: it comes after the
/// annals, so the state need not decode.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn start(encoded: &[u8]) -> Result<&[u8], DecodeError> {
    let head = Framed::read(encoded)?
        .chunks()
        .next()
        .ok_or(DecodeError::Truncated)?;
    let mut own = Reader::new(head);
    let _annals = Annals::decode(&mut own)?;
    own.bytes()
}

/// `error`, as that of reading a state that does not decode.
pub(super) fn undecodable(error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// The directory of a replica's states.
#[derive(Debug, Clone)]
pub(crate) struct States {
    dir: PathBuf,
}

impl States {
    /// Opens `dir`, creating it when needed, removing temporary files
    /// that a crash left behind and chunks no state names.
    ///
    /// # Errors
    ///
    /// When it cannot be read or created, or a state there does not
    /// decode.
    pub(crate) fn open(dir: PathBuf) -> io::Result<Self> {
        let states = Self { dir };
        clear(&states.dir)?;
        clear(&states.chunks())?;
        clear(&states.keys())?;
        states.sweep()?;
        Ok(states)
    }

    /// Writes `snapshot` durably, its graph going by `lasts`, those of the
    /// state written before it, which are its own after.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or the store lacks a chunk it kept.
    fn keep(&self, snapshot: Snapshot, lasts: &mut Lasts) -> io::Result<Written> {
        write(&self.dir, snapshot, lasts)
    }

    /// The newest state kept, with its keys to hand over, and what the next
    /// goes by: none when none was kept.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or the store lacks a part of it.
    fn newest(&self) -> io::Result<Option<(Stored, Whole, Lasts)>> {
        let Some((height, entry, framed)) = self.last()? else {
            return Ok(None);
        };
        let beside = self.kept()?.into_iter().map(|(_, path)| Entry::read(&path));
        let beside = beside.collect::<io::Result<Vec<Entry>>>()?;
        let beside: Vec<&Shelf> = beside.iter().map(|other| &other.shelf).collect();
        let dir = self.keys();
        let newest = Version::new(u64::MAX);
        let keys = Fielded::open(&dir, &entry.shelf, &beside, newest);
        let keys = keys.map_err(io::Error::other)?;
        let stock = keys.stock().ok_or_else(|| graph::lacking(&dir))?;
        let chunks = self.chunks_of(&entry.patches);
        let (graph, lasts) = chunks.graph(entry.manifest.pages())?;
        let stored = Stored {
            milestone: Milestone::new(height, entry.manifest.root()),
            framed,
            graph,
            keys,
            cuts: Cuts::after(&entry.twigs),
        };
        Ok(Some((stored, self.whole(height, entry, stock), lasts)))
    }

    /// The state of `entry`, kept at `height`, whose keys are `stock`.
    fn whole(&self, height: Height, entry: Entry, stock: Stock) -> Whole {
        Whole {
            height,
            states: self.clone(),
            chunks: self.chunks_of(&entry.patches),
            larder: Larder::new(entry.twigs, stock),
            shelf: entry.shelf,
        }
    }

    /// The newest state kept that something shows to others.
    fn exhibit(&self) -> io::Result<Option<(Whole, Exhibit)>> {
        let kept = self.kept()?.into_iter().map(|(height, _)| height);
        let Some(height) = kept.filter(|height| self.shows(*height).exists()).max() else {
            return Ok(None);
        };
        let path = self.path(height);
        let entry = Entry::read(&path)?;
        let exhibit = Exhibit {
            framed: self.framed(&path, &entry.manifest)?,
            shown: self.shown(height)?,
        };
        let stock = Stock::open(&self.keys(), &entry.shelf).map_err(io::Error::other)?;
        Ok(Some((self.whole(height, entry, stock), exhibit)))
    }

    /// Writes `shown`, what shows the state at `height` to others, durably.
    fn show(&self, height: Height, shown: &[u8]) -> io::Result<()> {
        let path = self.shows(height);
        let shown = lost::summed(shown.to_vec());
        disk::replace(&self.dir, &path, TEMP_PREFIX, |file| file.write_all(&shown))
    }

    /// What shows the state at `height` to others.
    fn shown(&self, height: Height) -> io::Result<Vec<u8>> {
        let path = self.shows(height);
        lost::checked(&path, fs::read(&path)?)
    }

    /// Where what shows the state at `height` is.
    fn shows(&self, height: Height) -> PathBuf {
        self.path(height)
            .with_extension(SHOWN.trim_start_matches('.'))
    }

    /// Deletes the states that `fits` has not, by all of each but its keys,
    /// framed, and what shows it.
    fn drop_unfit(&self, fits: impl Fn(&[u8], Option<&[u8]>) -> bool) -> io::Result<()> {
        let mut fit = BTreeSet::new();
        for (height, path) in self.kept()? {
            let entry = Entry::read(&path)?;
            let is_shown = self.shows(height).exists();
            let shown = is_shown.then(|| self.shown(height)).transpose()?;
            if fits(&self.framed(&path, &entry.manifest)?, shown.as_deref()) {
                let _new = fit.insert(height);
            }
        }
        self.retain(&fit, Height::new(u64::MAX))
    }

    /// The height of the newest state kept, what its file holds, and its
    /// chunks, framed.
    fn last(&self) -> io::Result<Option<(Height, Entry, Vec<u8>)>> {
        let kept = self.kept()?;
        let Some((height, path)) = kept.into_iter().max_by_key(|(height, _)| *height) else {
            return Ok(None);
        };
        let entry = Entry::read(&path)?;
        let framed = self.framed(&path, &entry.manifest)?;
        Ok(Some((height, entry, framed)))
    }

    /// The chunks `manifest`, of the state file at `path`, names, but those of
    /// the graph, framed.
    fn framed(&self, path: &Path, manifest: &Manifest) -> io::Result<Vec<u8>> {
        // Those are all written whole.
        let whole = self.chunks_of(&Patches::default());
        let chunks = manifest
            .chunks()
            .iter()
            .map(|hash| whole.held(hash)?.ok_or_else(|| graph::lacking(path)))
            .collect::<io::Result<Vec<_>>>()?;
        Framed::frame(&chunks)
    }

    /// The manifest of the state kept at `height`.
    ///
    /// # Errors
    ///
    /// When none was kept, or it does not decode.
    pub(crate) fn manifest(&self, height: Height) -> io::Result<Manifest> {
        Ok(Entry::read(&self.path(height))?.manifest)
    }

    /// Deletes the states up to the height `until` but those at `heights`, what
    /// shows them, and the chunks no state names then. No state may be being
    /// written.
    ///
    /// # Errors
    ///
    /// When one cannot be deleted.
    fn retain(&self, heights: &BTreeSet<Height>, until: Height) -> io::Result<()> {
        let goes = |height: Height| height <= until && !heights.contains(&height);
        for suffix in [SUFFIX, SHOWN] {
            self.leave(suffix, goes)?;
        }
        sync_dir(&self.dir)?;
        self.sweep()
    }

    /// Deletes the files that end in `suffix` at the heights that go, as `goes`
    /// says.
    fn leave(&self, suffix: &str, goes: impl Fn(Height) -> bool) -> io::Result<()> {
        let files = self.files(suffix)?.into_iter();
        for (_, path) in files.filter(|(height, _)| goes(*height)) {
            disk::remove_file(&path)?;
        }
        Ok(())
    }

    /// Removes the chunks and the patches no kept state names. No state may
    /// be being written: they are named by no state yet.
    ///
    /// # Errors
    ///
    /// When a state does not decode, or a chunk cannot be removed.
    pub(crate) fn sweep(&self) -> io::Result<()> {
        let (mut named, mut patches) = (BTreeSet::new(), BTreeSet::new());
        for (_, path) in self.kept()? {
            let entry = Entry::read(&path)?;
            let whole = entry.manifest.names();
            let whole = whole.filter(|chunk| !entry.patches.have(chunk));
            named.extend(whole.map(|chunk| name(&chunk)));
            named.extend(entry.patches.bases().map(name));
            patches.extend(entry.patches.files());
        }
        self.leave(PATCHES, |height| !patches.contains(&height))?;
        let chunks = self.chunks();
        let mut removed = false;
        for entry in fs::read_dir(&chunks)? {
            let entry = entry?;
            let file = entry.file_name();
            let unnamed = file
                .to_str()
                .is_some_and(|file| !named.contains(file) && !is_temporary(file.as_ref()));
            if unnamed {
                disk::remove_file(&entry.path())?;
                removed = true;
            }
        }
        if removed {
            sync_dir(&chunks)?;
        }
        Ok(())
    }

    /// The states kept, by height, with their paths.
    fn kept(&self) -> io::Result<Vec<(Height, PathBuf)>> {
        self.files(SUFFIX)
    }

    /// The files of states that end in `suffix`, by height.
    fn files(&self, suffix: &str) -> io::Result<Vec<(Height, PathBuf)>> {
        let mut kept = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let height = entry
                .file_name()
                .to_str()
                .and_then(|name| parse(name, suffix));
            if let Some(height) = height {
                kept.push((height, entry.path()));
            }
        }
        Ok(kept)
    }

    /// Where the chunks are of a state, of which `patches` says which are not
    /// written whole.
    fn chunks_of(&self, patches: &Patches) -> Chunks {
        Chunks::new(self.dir.clone(), patches.clone())
    }

    fn chunks(&self) -> PathBuf {
        self.dir.join(CHUNKS)
    }

    /// Where the keys are kept.
    pub(crate) fn keys(&self) -> PathBuf {
        self.dir.join(KEYS)
    }

    fn path(&self, height: Height) -> PathBuf {
        path(&self.dir, height)
    }
}

/// Creates `dir` when needed, and removes the temporary files a crash
/// left in it.
fn clear(dir: &Path) -> io::Result<()> {
    disk::create_dir_all(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if is_temporary(&entry.file_name()) {
            disk::remove_file(&entry.path())?;
        }
    }
    Ok(())
}

/// Whether a file in the store is a temporary one, of a write a crash cut
/// short or one under way.
fn is_temporary(file: &std::ffi::OsStr) -> bool {
    file.to_str()
        .is_some_and(|file| file.starts_with(TEMP_PREFIX))
}

/// What a state file holds.
#[derive(Debug)]
struct Entry {
    manifest: Manifest,
    patches: Patches,
    twigs: Vec<Twig>,
    shelf: Shelf,
}

impl Entry {
    /// That of the file at `path`.
    fn read(path: &Path) -> io::Result<Self> {
        let bytes = lost::checked(path, fs::read(path)?)?;
        Self::decode(&bytes).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {error}", path.display()),
            )
        })
    }

    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.manifest.encode(&mut bytes)?;
        self.patches.encode(&mut bytes)?;
        put_count(&mut bytes, self.twigs.len())?;
        for twig in &self.twigs {
            twig.encode(&mut bytes)?;
        }
        self.shelf.encode(&mut bytes)?;
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let manifest = Manifest::decode(&mut reader)?;
        let patches = Patches::decode(&mut reader)?;
        let twigs = (0..read_count(&mut reader)?).map(|_| Twig::decode(&mut reader));
        let twigs = twigs.collect::<Result<_, _>>()?;
        let shelf = Shelf::decode(&mut reader)?;
        reader.finish()?;
        Ok(Self {
            manifest,
            patches,
            twigs,
            shelf,
        })
    }
}

/// A state written.
#[derive(Debug)]
struct Written {
    height: Height,
    patches: Patches,
    twigs: Vec<Twig>,
    shelved: Shelved,
}

impl Written {
    /// The state, which `states` keeps.
    fn whole(&self, states: &States) -> Whole {
        Whole {
            height: self.height,
            states: states.clone(),
            chunks: states.chunks_of(&self.patches),
            larder: Larder::new(self.twigs.clone(), Stock::of(&self.shelved)),
            shelf: self.shelved.shelf().clone(),
        }
    }
}

/// A state that is whole on disk, to show others while the member goes on:
/// once the depot lets it go, what is asked of it is no longer there.
#[derive(Debug, Clone)]
pub(crate) struct Whole {
    height: Height,
    states: States,
    chunks: Chunks,
    /// Its keys, to hand over.
    larder: Larder,
    /// The files its keys are in.
    shelf: Shelf,
}

impl Whole {
    /// The height it was kept at.
    pub(crate) const fn height(&self) -> Height {
        self.height
    }

    /// What the subtree `way` leads to is made of, in the tree over its
    /// keys, if it is the state kept at `height`.
    pub(crate) fn help(&self, height: Height, way: &Way, tips: &Tips) -> Option<Vec<Portion>> {
        let helping = (self.height == height).then(|| self.larder.help(way, tips))?;
        helping.ok().flatten()
    }

    /// Its manifest, if it is the state kept at `height`.
    pub(crate) fn manifest(&self, height: Height) -> Option<Manifest> {
        let own = self.height == height;
        own.then(|| self.states.manifest(height).ok()).flatten()
    }

    /// Its chunk of `index`, if it is the state kept at `height`.
    pub(crate) fn chunk(&self, height: Height, index: u32) -> Option<Vec<u8>> {
        let name = self.manifest(height)?.name(index)?;
        self.held(&name)
    }

    /// The chunk of the name `hash`, if it holds it, or another state has it
    /// whole.
    fn held(&self, hash: &ChunkHash) -> Option<Vec<u8>> {
        self.chunks.held(hash).ok().flatten()
    }

    /// All of it: its manifest, where its chunks are, and its keys.
    pub(crate) fn parts(self) -> Option<(Manifest, Chunks, Larder)> {
        Some((self.manifest(self.height)?, self.chunks, self.larder))
    }
}

/// Writes `snapshot` durably into `dir`, its keys and the chunks the store
/// lacks first, those of its graph going by `lasts`, which are its own after.
fn write(dir: &Path, snapshot: Snapshot, lasts: &mut Lasts) -> io::Result<Written> {
    let chunks = dir.join(CHUNKS);
    let height = snapshot.milestone.height();
    for (hash, bytes) in &snapshot.fresh {
        graph::place(&chunks, hash, bytes)?;
    }
    let (patches, own) = graph::write((dir, height), snapshot.graph, mem::take(lasts))?;
    *lasts = own;
    for hash in snapshot.manifest.chunks() {
        if !chunks.join(name(hash)).try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the store lacks a chunk the state kept from its last checkpoint",
            ));
        }
    }
    sync_dir(&chunks)?;
    let Keeps {
        twigs,
        grain,
        cuts,
        shelving,
    } = snapshot.keys;
    let shelving = shelving.ok_or_else(|| io::Error::other("keys kept in memory alone"))?;
    cuts.learn(&twigs, grain, |first, last| shelving.extent(first, last));
    let shelved = shelving.write().map_err(io::Error::other)?;
    let entry = Entry {
        manifest: snapshot.manifest,
        patches,
        twigs,
        shelf: shelved.shelf().clone(),
    };
    let bytes = lost::summed(entry.encode()?);
    let path = path(dir, height);
    // From here on the replica starts again after the splits before the state.
    snapshot.births.wait()?;
    disk::replace(dir, &path, TEMP_PREFIX, |file| file.write_all(&bytes))?;
    Ok(Written {
        height,
        patches: entry.patches,
        twigs: entry.twigs,
        shelved,
    })
}

/// The name of the file of the chunk of hash `hash`: the hash in hex.
fn name(hash: &ChunkHash) -> String {
    hash.as_bytes()
        .iter()
        .fold(String::with_capacity(64), |mut name, byte| {
            // Writing to a string cannot fail.
            let _written = write!(name, "{byte:02x}");
            name
        })
}

/// Where the state at `height` is kept in `dir`.
fn path(dir: &Path, height: Height) -> PathBuf {
    dir.join(format!("{:020}{SUFFIX}", height.get()))
}

/// Where the pages are, in `dir`, that changed in the graph since the state
/// before that at `height`.
fn patches_of(dir: &Path, height: Height) -> PathBuf {
    dir.join(format!("{:020}{PATCHES}", height.get()))
}

/// Something being written on a thread of its own, which ends as a `T`: see
/// [`Depot::gather`]. Dropping it waits for the thread.
#[derive(Debug)]
pub(crate) struct Writing<T> {
    /// `None` once joined.
    thread: Option<JoinHandle<io::Result<T>>>,
    /// What the thread ended with, once joined before it was asked for.
    joined: Option<io::Result<T>>,
}

impl<T: Send + 'static> Writing<T> {
    /// Has `write` run on a thread called `name`.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    fn start(
        name: String,
        write: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<Self> {
        Ok(Self {
            thread: Some(thread::Builder::new().name(name).spawn(write)?),
            joined: None,
        })
    }
}

impl<T> Writing<T> {
    /// Waits for it to be written, and returns it.
    ///
    /// # Errors
    ///
    /// When it could not be written, or the thread panicked.
    pub(crate) fn finish(mut self) -> io::Result<T> {
        self.joined.take().unwrap_or_else(|| self.join())
    }

    /// Whether it is written, or failed to be.
    fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for it to be written, keeping what that ended with for
    /// [`Writing::finish`].
    #[cfg(test)]
    fn wait(&mut self) {
        if self.thread.is_some() {
            self.joined = Some(self.join());
        }
    }

    fn join(&mut self) -> io::Result<T> {
        let thread = self
            .thread
            .take()
            .ok_or_else(|| io::Error::other("it was written already"))?;
        thread
            .join()
            .map_err(|_| io::Error::other("the thread writing it panicked"))?
    }
}

impl<T> Drop for Writing<T> {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _written = self.join();
        }
    }
}

/// The height a state file that ends in `suffix` is named after.
fn parse(name: &str, suffix: &str) -> Option<Height> {
    let digits = name.strip_suffix(suffix)?;
    if digits.len() != 20 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().map(Height::new)
}

/// Where a member keeps the state of its ledger at each checkpoint, to
/// start again from the last and to hand one to a member that lacks it.
///
/// A state is written behind, while the member goes on, which may come to the
/// next checkpoints meanwhile. Two are kept of those written
/// (`specs/settle/settle.qnt`): the newest, and the one the member settled
/// on. That is the last it has something for that shows it to whoever lags. It
/// hands out that one, and one before it for as long as someone takes that.
#[derive(Debug)]
pub(crate) struct Depot {
    states: States,
    /// What writes the states.
    scribe: Scribe,
    /// The keys being written into files.
    gathering: Option<Writing<Gathered>>,
    /// The newest state it knows written, if it is after the one settled on.
    newest: Option<Whole>,
    settled: Option<Whole>,
    /// The files of the states it lets go, until they are gone: by then the
    /// scribe let states go as often as it says with them.
    leaving: Vec<(u64, Shelf)>,
}

/// The states a depot holds as it opens.
#[derive(Debug)]
pub(crate) struct Found {
    newest: Stored,
    /// The one settled on.
    exhibit: Option<Exhibit>,
}

#[cfg(test)]
impl crate::replica::Haul {
    /// It, as one that kept it at `height` finds it: all of its keys are at
    /// hand.
    pub(crate) fn stored(&self, height: Height) -> Stored {
        let none = Milestone::NONE.root();
        let root = self.manifest().map_or(none, |manifest| manifest.root());
        Stored {
            milestone: Milestone::new(height, root),
            framed: self.framed().to_vec(),
            graph: self
                .graph(|list| Renewal::new(&Partitions::default(), &Roots::default(), list))
                .unwrap(),
            keys: self.all().unwrap(),
            cuts: Cuts::default(),
        }
    }
}

/// A state that something shows to others.
#[derive(Debug)]
struct Exhibit {
    /// All of it but its keys, framed.
    framed: Vec<u8>,
    /// What shows it.
    shown: Vec<u8>,
}

impl Found {
    /// The newest: what the ledger starts again from.
    pub(crate) fn newest(self) -> Stored {
        self.newest
    }

    /// All of the one settled on but its keys, framed, and what shows it, if
    /// the depot settled on one.
    pub(crate) fn settled(&self) -> Option<(&[u8], &[u8])> {
        let exhibit = self.exhibit.as_ref()?;
        Some((&exhibit.framed, &exhibit.shown))
    }
}

impl Depot {
    /// The depot in `dir`, which it creates when there is none.
    ///
    /// # Errors
    ///
    /// As [`States::open`].
    pub(crate) fn open(dir: PathBuf) -> io::Result<Self> {
        let states = States::open(dir)?;
        Ok(Self {
            scribe: Scribe::new(states.clone(), Lasts::default()),
            states,
            gathering: None,
            newest: None,
            settled: None,
            leaving: Vec::new(),
        })
    }

    /// Where a ledger that starts without a state is to keep its keys.
    pub(crate) fn keys(&self) -> PathBuf {
        self.states.keys()
    }

    /// The states kept, if some were. One goes that `fits` has not, by all
    /// of it but its keys, framed, and what shows it: the member stopped
    /// before it went on to it.
    ///
    /// # Errors
    ///
    /// When a state cannot be read.
    pub(crate) fn find(
        &mut self,
        fits: impl Fn(&[u8], Option<&[u8]>) -> bool,
    ) -> io::Result<Option<Found>> {
        self.states.drop_unfit(fits)?;
        let Some((stored, newest, lasts)) = self.states.newest()? else {
            return Ok(None);
        };
        let (settled, exhibit) = self.states.exhibit()?.unzip();
        let later = settled.as_ref().map(|settled| settled.height) < Some(newest.height);
        self.newest = later.then_some(newest);
        self.scribe = Scribe::new(self.states.clone(), lasts);
        self.settled = settled;
        if let Some((heights, until)) = self.keeps() {
            self.states.retain(&heights, until)?;
        }
        Ok(Some(Found {
            newest: stored,
            exhibit,
        }))
    }

    /// How far the writing of its states is behind.
    pub(crate) fn backlog(&self) -> Backlog {
        self.scribe.backlog()
    }

    /// The keys of the next of the states it kept, as they were kept, once that is
    /// written: the ledger starts again there from now on. It waits for one
    /// only while more than `behind` are still to be written.
    ///
    /// # Errors
    ///
    /// When one could not be written.
    pub(crate) fn written(&mut self, behind: usize) -> io::Result<Option<Shelved>> {
        let Some(written) = self.scribe.written(behind)? else {
            return Ok(None);
        };
        let before = self.newest.replace(written.whole(&self.states));
        self.tidy(before)?;
        Ok(Some(written.shelved))
    }

    /// The height of the newest state it knows written, unless it settled on
    /// that.
    pub(crate) fn unsettled(&self) -> Option<Height> {
        self.newest.as_ref().map(|newest| newest.height)
    }

    /// Settles on the newest state, which `shown` shows to others: those
    /// before go.
    ///
    /// # Errors
    ///
    /// When `shown` cannot be written, or a state cannot be deleted.
    pub(crate) fn settle(&mut self, shown: &[u8]) -> io::Result<()> {
        let Some(newest) = self.newest.take() else {
            return Ok(());
        };
        self.states.show(newest.height, shown)?;
        let before = self.settled.replace(newest);
        self.tidy(before)
    }

    /// Lets `gone` go, and whatever states there are before the newest but the
    /// one settled on.
    fn tidy(&mut self, gone: Option<Whole>) -> io::Result<()> {
        if let Some((heights, until)) = self.keeps() {
            let goes = self.scribe.retain(heights, until)?;
            self.leaving.extend(gone.map(|gone| (goes, gone.shelf)));
        }
        Ok(())
    }

    /// The heights of the states it keeps, of all those up to the last of them.
    fn keeps(&self) -> Option<(BTreeSet<Height>, Height)> {
        let heights: BTreeSet<_> = self.wholes().map(|whole| whole.height).collect();
        let last = heights.last().copied()?;
        Some((heights, last))
    }

    /// The states it keeps.
    fn wholes(&self) -> impl Iterator<Item = &Whole> {
        self.settled.iter().chain(&self.newest)
    }

    /// The files the keys of the states written that are there are in.
    ///
    /// # Errors
    ///
    /// When one could not be written, or not be let go.
    pub(crate) fn shelves(&mut self) -> io::Result<Vec<&Shelf>> {
        let gone = self.scribe.retained()?;
        self.leaving.retain(|(goes, _)| *goes > gone);
        let leaving = self.leaving.iter().map(|(_, shelf)| shelf);
        let kept = self.wholes().map(|whole| &whole.shelf);
        Ok(kept.chain(leaving).collect())
    }

    /// Keeps `snapshot`, the state at a checkpoint, behind: after those before
    /// it are [written](Depot::written).
    ///
    /// # Errors
    ///
    /// When it cannot start to be, or one before could not be.
    pub(crate) fn keep(&mut self, snapshot: Snapshot) -> io::Result<()> {
        self.scribe.write(snapshot)
    }

    /// Whether keys are being written into files, or are and were not
    /// [taken](Depot::gathered) yet.
    pub(crate) const fn is_gathering(&self) -> bool {
        self.gathering.is_some()
    }

    /// Writes keys of the ledger into files, as `gathering` says, behind.
    ///
    /// # Errors
    ///
    /// When it cannot start to.
    pub(crate) fn gather(&mut self, gathering: Gathering) -> io::Result<()> {
        let write = || gathering.write().map_err(io::Error::other);
        let name = "oleaph-bft-keys".to_owned();
        self.gathering = Some(Writing::start(name, write)?);
        Ok(())
    }

    /// The files keys were written into, once they are.
    ///
    /// # Errors
    ///
    /// When they could not be written.
    pub(crate) fn gathered(&mut self) -> io::Result<Option<Gathered>> {
        let written = self.gathering.take_if(|writing| writing.is_finished());
        written.map(Writing::finish).transpose()
    }

    /// Waits for the states being written to be on disk, without taking
    /// them as written: a test sees the files a member keeps as they will
    /// be, and the next checkpoint still learns of them.
    #[cfg(test)]
    pub(crate) fn wait(&mut self) {
        // One that failed is learnt of later too.
        let _finished = self.scribe.finish();
        if let Some(gathering) = self.gathering.as_mut() {
            gathering.wait();
        }
    }

    /// The chunk of the name `hash`, if a state it keeps holds it.
    pub(crate) fn held(&self, hash: &ChunkHash) -> Option<Vec<u8>> {
        self.wholes().find_map(|whole| whole.held(hash))
    }

    /// The state it settled on.
    pub(crate) const fn settled(&self) -> Option<&Whole> {
        self.settled.as_ref()
    }

    /// Keeps `snapshot` as the newest state, and returns once it is written: it
    /// is the last to be [taken](Depot::written) as such. If `shown`
    /// shows it to others, that is there as soon as the state is: one that
    /// opens the depot next settled on it.
    ///
    /// # Errors
    ///
    /// When the state cannot be written.
    pub(crate) fn take(&mut self, snapshot: Snapshot, shown: Option<&[u8]>) -> io::Result<()> {
        if let Some(shown) = shown {
            self.states.show(snapshot.milestone.height(), shown)?;
        }
        self.scribe.write(snapshot)?;
        self.scribe.finish()
    }

    /// Where the consensus starts again at the newest state kept, as
    /// the state holds it, once the state is written.
    #[cfg(test)]
    pub(crate) fn start(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.wait();
        let Some((_, _, framed)) = self.states.last()? else {
            return Ok(None);
        };
        let start = start(&framed).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Some(start.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_crypto::merkle::{Path as Way, Twig};
    use oleaph_shard::{FieldedShard, ShardState};
    use oleaph_storage::{Command, Fielded, Gathers as _, Housing as _, Version, WriteBatch};

    use super::super::certified::Cuts;
    use super::super::imports::Imports;
    use super::super::pieces::{Grain, Portion};
    use super::super::receipts::Receipts;
    use super::super::rules::apps::Apps;
    use super::{
        BTreeSet, Before, Depot, Drawn, Height, Keeps, Lasts, PATCHES, Patches, Piece, Roots,
        SUFFIX, Scribe, Snapshot, States, Whole, Writing, leading, leaves, name, parse,
    };
    use crate::checkpoint::Tips;
    use crate::checkpoint::{ChunkHash, Milestone};
    use crate::order::callers::Callers;
    use crate::replica::terms::Terms;
    use crate::replica::{Annals, Ledger};
    use oleaph_beacon::Draws;

    /// The member goes on with what it has while a thread still writes.
    #[test]
    fn what_a_thread_writes_is_finished_once_it_is_written() {
        let (written, waits) = std::sync::mpsc::channel();
        let write = move || waits.recv().map_err(std::io::Error::other);
        let mut writing = Writing::start("writes".to_owned(), write).unwrap();
        let was_finished = writing.is_finished();
        written.send(7).unwrap();
        assert!(!was_finished);
        writing.wait();
        assert!(writing.is_finished());
        assert_eq!(writing.finish().unwrap(), 7);
    }

    /// `state`, with no receipts or imports, on the first terms, at
    /// `height`: all of it fresh.
    fn snapshot(height: u64, state: &mut FieldedShard) -> Snapshot {
        let (mut receipts, mut apps) = (Receipts::default(), Apps::default());
        let (imports, terms) = (Imports::default(), Terms::first());
        let own = (
            &mut receipts,
            &imports,
            &mut apps,
            &terms,
            &Annals::default(),
            &Callers::default(),
            &Draws::default(),
        );
        let mut pieces = leading(own, &[], Before::NONE).unwrap();
        pieces.push(Piece::fresh(state.head().unwrap()));
        let graph = Drawn::of(
            state.graph(),
            Roots::of(state.graph()).printed(state.graph()),
        );
        let twigs = Twig::over(&leaves(state), Fielded::named)
            .into_iter()
            .collect();
        let shelving = state.shelving();
        Snapshot::of(
            Height::new(height),
            pieces,
            graph,
            Keeps::new((twigs, Cuts::default()), Grain::of(0), shelving),
        )
        .unwrap()
    }

    /// Writes of `keys` keys of 64 bytes each.
    fn first(keys: u32) -> WriteBatch {
        (0..keys).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [7; 64])
        })
    }

    /// A state of `keys` keys of 64 bytes each, all written at version 1,
    /// which `depot` is to keep.
    fn state(keys: u32, depot: &std::path::Path) -> FieldedShard {
        let mut state = FieldedShard::default();
        let _applied = state.apply(Version::new(1), Command::Kv(first(keys)));
        state.house(depot).unwrap();
        state
    }

    /// Writes `value` to the first key of `state`, as version `version`.
    fn write(state: &mut FieldedShard, version: u64, value: &str) {
        let batch = WriteBatch::new().put(0_u32.to_be_bytes(), value);
        let _applied = state.apply(Version::new(version), Command::Kv(batch));
    }

    /// The tree of a large state is cut, so that one behind takes a part.
    #[test]
    fn a_large_state_is_kept_with_its_tree_in_parts() {
        let sizes = |keys: u32| -> Vec<u64> {
            let mut held = ShardState::default();
            let _applied = held.apply(Version::new(1), Command::Kv(first(keys)));
            let mut ledger = Ledger::new(held);
            let kept = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
            let twigs = kept.keys.twigs.iter();
            let sizes = twigs.map(|twig| ledger.state().extent(twig.first(), twig.last()));
            sizes.collect()
        };
        assert_eq!(sizes(100).len(), 1, "a small one is whole");
        let sizes = sizes(20_000);
        assert!(
            sizes.iter().all(|size| !Grain::of(0).is_less_than(*size)),
            "{sizes:?}"
        );
        assert!(sizes.len() >= 8 && sizes.len() <= 32, "{sizes:?}");
    }

    #[test]
    fn a_depot_tells_all_who_ask_of_one_backlog() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path().join("states")).unwrap();
        let backlog = depot.backlog();
        backlog.tell();
        backlog.tell();
        assert!(depot.backlog().apart() > Duration::ZERO);
    }

    /// Keys are written into files one gathering at a time.
    #[test]
    fn a_depot_gathers_until_what_it_wrote_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        assert!(!depot.is_gathering());
        let held = state(10, &depot.keys());
        depot.gather(held.gathering().unwrap()).unwrap();
        assert!(depot.is_gathering(), "written or not");
    }

    /// The height of the state `depot` settled on.
    fn settled(depot: &Depot) -> Option<Height> {
        depot.settled().map(Whole::height)
    }

    #[test]
    fn a_depot_gives_the_parts_of_the_last_state_it_holds_whole() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        assert!(depot.find(|_, _| true).unwrap().is_none());
        assert_eq!(settled(&depot), None);
        let [two, four, six] = [2, 4, 6].map(Height::new);
        let mut held = state(10, &depot.keys());
        assert!(depot.written(0).unwrap().is_none(), "none on its way");
        depot.keep(snapshot(2, &mut held)).unwrap();
        assert_eq!(settled(&depot), None, "it may not be whole yet");
        let first = depot.written(0).unwrap().unwrap();
        assert_eq!((depot.unsettled(), settled(&depot)), (Some(two), None));
        depot.settle(b"two").unwrap();
        assert_eq!((depot.unsettled(), settled(&depot)), (None, Some(two)));
        held.shelved(&first);
        held.tidy(&depot.shelves().unwrap()).unwrap();
        let before = vec![Portion::Leaves(leaves(&held))];
        write(&mut held, 2, "new");
        depot.keep(snapshot(4, &mut held)).unwrap();
        // That at four may not be whole yet: it gives no part of it.
        let whole = depot.settled().unwrap();
        assert_eq!(whole.manifest(four), None);
        assert_eq!(whole.chunk(four, 0), None);
        assert_eq!(whole.help(four, &Way::TOP, &Tips::default()), None);
        assert_eq!(
            whole.help(two, &Way::TOP, &Tips::default()),
            Some(before),
            "as it was"
        );
        let manifest = whole.manifest(two).unwrap();
        for index in 0..u32::try_from(manifest.count()).unwrap() {
            let chunk = whole.chunk(two, index).unwrap();
            assert!(manifest.holds(index, &chunk), "{index}");
            assert_eq!(whole.held(&ChunkHash::of(&chunk)), Some(chunk));
        }
        assert_eq!(whole.chunk(two, u32::MAX), None, "no such chunk");
        assert_eq!(whole.held(&ChunkHash::of(b"none")), None);
        let second = depot.written(0).unwrap().unwrap();
        held.shelved(&second);
        held.tidy(&depot.shelves().unwrap()).unwrap();
        // It hands out the one it settled on until it has something that
        // shows the next, also once it opens again.
        assert_eq!(
            (depot.unsettled(), settled(&depot)),
            (Some(four), Some(two))
        );
        let offered = depot.settled().unwrap();
        assert_eq!(offered.manifest(four), None);
        assert!(
            offered.manifest(two).is_some()
                && offered.help(two, &Way::TOP, &Tips::default()).is_some()
        );
        drop(depot);
        depot = Depot::open(dir.path().join("states")).unwrap();
        let found = depot.find(|_, _| true).unwrap().unwrap();
        assert_eq!(found.settled().unwrap().1, b"two");
        assert_eq!(found.newest().milestone().height(), four);
        assert_eq!(
            (depot.unsettled(), settled(&depot)),
            (Some(four), Some(two))
        );
        assert!(
            depot
                .settled()
                .unwrap()
                .help(two, &Way::TOP, &Tips::default())
                .is_some()
        );
        // A state taken from the others is the last it holds whole.
        write(&mut held, 3, "newer");
        let taken = snapshot(6, &mut held);
        let root = taken.milestone().root();
        depot.take(taken, Some(b"six")).unwrap();
        assert!(depot.written(0).unwrap().is_some());
        assert_eq!((depot.unsettled(), settled(&depot)), (Some(six), Some(two)));
        depot.settle(b"six").unwrap();
        assert_eq!(settled(&depot), Some(six));
        let later = depot.settled().unwrap();
        assert_eq!(later.manifest(six).unwrap().root(), root);
        assert_eq!(later.manifest(two), None, "let go");
        assert_eq!(depot.start().unwrap(), Some(Vec::new()));
        // One that opens again finds it.
        drop(depot);
        let mut again = Depot::open(dir.path().join("states")).unwrap();
        let newest = again.find(|_, _| true).unwrap().unwrap().newest();
        assert_eq!(newest.milestone(), Milestone::new(six, root));
        assert_eq!(settled(&again), Some(six));
        let ((loaded, ..), _, _) = newest.decode().unwrap();
        assert_eq!(leaves(&loaded), leaves(&held), "with its keys");
        let now = vec![Portion::Leaves(leaves(&held))];
        assert_eq!(
            again
                .settled()
                .unwrap()
                .help(six, &Way::TOP, &Tips::default()),
            Some(now),
            "to hand over"
        );
    }

    /// What reads the keys of a state goes by its files until the state went,
    /// which it does behind.
    #[test]
    fn the_files_of_a_state_stay_until_it_went() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        let mut held = state(10, &depot.keys());
        for height in [2, 4] {
            write(&mut held, height, "new");
            depot.keep(snapshot(height, &mut held)).unwrap();
            held.shelved(&depot.written(0).unwrap().unwrap());
            depot.settle(b"shown").unwrap();
        }
        depot.scribe.finish().unwrap();
        let leaving = depot.leaving.clone();
        assert_eq!(leaving.len(), 1);
        assert_eq!(depot.shelves().unwrap().len(), 1, "the first went");
        // As if its thread had done nothing yet.
        depot.scribe = Scribe::new(depot.states.clone(), Lasts::default());
        depot.leaving = leaving;
        assert_eq!(depot.shelves().unwrap().len(), 2);
    }

    /// A member that stopped before it went on to a state it took starts
    /// again with those before.
    #[test]
    fn a_depot_lets_the_states_go_its_member_did_not_go_on_to() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        let [two, four] = [2, 4].map(Height::new);
        let mut held = state(10, &depot.keys());
        depot.take(snapshot(2, &mut held), Some(b"own")).unwrap();
        let own = depot.written(0).unwrap().unwrap();
        depot.settle(b"own").unwrap();
        held.shelved(&own);
        write(&mut held, 2, "new");
        depot.take(snapshot(4, &mut held), Some(b"next")).unwrap();
        drop(depot);
        let mut again = Depot::open(dir.path().join("states")).unwrap();
        let found = again.find(|_, shown| shown == Some(b"own")).unwrap();
        assert_eq!(found.unwrap().newest().milestone().height(), two);
        assert_eq!((again.unsettled(), settled(&again)), (None, Some(two)));
        assert!(again.states.manifest(four).is_err(), "gone");
        assert!(!again.states.shows(four).exists(), "and what shows it");
    }

    /// How many chunks the store holds.
    fn chunks(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir.join("states/chunks"))
            .unwrap()
            .count()
    }

    #[test]
    fn a_kept_state_is_served_by_its_manifest_and_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let mut state = state(1, &states.keys());
        let snapshot = snapshot(3, &mut state);
        let milestone = snapshot.milestone();
        let _written = states.keep(snapshot, &mut Lasts::default()).unwrap();
        let manifest = states.manifest(Height::new(3)).unwrap();
        let chunks = states.chunks_of(&Patches::default());
        assert_eq!(manifest.root(), milestone.root(), "its manifest");
        assert_eq!(manifest.count(), 2, "its own, the shard's head");
        for (index, hash) in (0..).zip(manifest.chunks()) {
            let bytes = chunks.held(hash).unwrap().unwrap();
            assert!(manifest.holds(index, &bytes), "chunk {index}");
        }
        assert_eq!(
            chunks.held(&ChunkHash::of(b"other")).unwrap(),
            None,
            "not held"
        );
        assert!(states.manifest(Height::new(4)).is_err(), "not kept");
        let (stored, ..) = states.newest().unwrap().unwrap();
        let ((loaded, ..), _, (_, kept)) = stored.decode().unwrap();
        assert_eq!((kept, loaded), (milestone, state), "loads whole");
    }

    #[test]
    fn a_chunk_is_written_once_and_goes_once_no_state_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let mut held = state(1000, &states.keys());
        let _first = states
            .keep(snapshot(10, &mut held), &mut Lasts::default())
            .unwrap();
        assert_eq!(chunks(dir.path()), 2, "its own and the head");
        write(&mut held, 2, "new");
        let _second = states
            .keep(snapshot(20, &mut held), &mut Lasts::default())
            .unwrap();
        assert_eq!(chunks(dir.path()), 3, "and a new head");
        states
            .retain(&BTreeSet::from([Height::new(20)]), Height::new(20))
            .unwrap();
        states.sweep().unwrap();
        assert_eq!(chunks(dir.path()), 2, "the old head goes");
        assert!(states.manifest(Height::new(10)).is_err(), "forgotten");
        let reopened = States::open(dir.path().join("states")).unwrap();
        assert_eq!(chunks(dir.path()), 2, "all named");
        assert!(reopened.manifest(Height::new(20)).is_ok(), "kept");
    }

    /// Adds `count` vertices to the graph of `state`, a version each from
    /// `version` on.
    fn grow(state: &mut FieldedShard, version: u64, count: u64) {
        for at in 0..count {
            let (vgp, labels) = (oleaph_graph::Vgp::new(3), Vec::new());
            let vertex = Command::Graph(oleaph_graph::Change::AddNode { vgp, labels });
            let version = Version::new(version.saturating_add(at));
            let _applied = state.apply(version, vertex);
        }
    }

    #[test]
    fn a_depot_keeps_what_the_graph_of_each_state_it_keeps_goes_by() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        let mut held = state(10, &depot.keys());
        grow(&mut held, 2, 500);
        let patches = || {
            let files = std::fs::read_dir(dir.path().join("states")).unwrap();
            let names = files.map(|file| file.unwrap().file_name());
            let ours = names.filter(|name| name.to_str().unwrap().ends_with(PATCHES));
            ours.count()
        };
        // More states than it keeps.
        for height in 1..6 {
            depot.keep(snapshot(height, &mut held)).unwrap();
            let shelved = depot.written(0).unwrap().unwrap();
            depot.wait();
            held.shelved(&shelved);
            held.tidy(&depot.shelves().unwrap()).unwrap();
            let whole = depot.newest.as_ref().unwrap();
            let manifest = whole.manifest(Height::new(height)).unwrap();
            for index in 0..u32::try_from(manifest.count()).unwrap() {
                let chunk = whole.chunk(Height::new(height), index).unwrap();
                assert!(manifest.holds(index, &chunk), "{index} at {height}");
                assert_eq!(depot.held(&manifest.name(index).unwrap()), Some(chunk));
            }
            let before = usize::try_from(height).unwrap().saturating_sub(1);
            assert_eq!(patches(), before, "what each before it wrote");
            grow(&mut held, 502_u64.saturating_add(height), 1);
        }
        drop(depot);
        // As a crash leaves it: written, and named by no state.
        let stray = super::patches_of(&dir.path().join("states"), Height::new(9));
        std::fs::write(&stray, b"stray").unwrap();
        let mut reopened = Depot::open(dir.path().join("states")).unwrap();
        let found = reopened.find(|_, _| true).unwrap().unwrap().newest();
        assert!(!stray.exists(), "gone");
        assert_eq!(patches(), 4);
        let ((mut again, ..), roots, _) = found.decode().unwrap();
        assert_eq!(roots.root(), Roots::of(again.graph()).root());
        grow(&mut again, 507, 1);
        assert_eq!(again.graph(), held.graph(), "it goes on");
        let before = chunks(dir.path());
        reopened.keep(snapshot(9, &mut again)).unwrap();
        assert!(reopened.written(0).unwrap().is_some());
        reopened.wait();
        assert_eq!(chunks(dir.path()), before, "by the same ones");
        assert_eq!(patches(), 5);
    }

    #[test]
    fn keys_kept_in_memory_alone_are_no_state_to_keep() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let unkept = snapshot(3, &mut FieldedShard::default());
        assert!(
            states.keep(unkept, &mut Lasts::default()).is_err(),
            "refused"
        );
        assert!(states.manifest(Height::new(3)).is_err(), "not kept");
    }

    #[test]
    fn opening_removes_what_a_crash_left_half_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("states");
        let _states = States::open(root.clone()).unwrap();
        let left = [root.join(".state-cut"), root.join("chunks/.state-cut")];
        for path in &left {
            std::fs::write(path, b"half").unwrap();
        }
        let _reopened = States::open(root).unwrap();
        for path in &left {
            assert!(!path.exists(), "{} removed", path.display());
        }
    }

    #[test]
    fn a_state_that_keeps_a_chunk_the_store_lacks_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let lacking = Snapshot::of(
            Height::new(2),
            [
                Piece::fresh(b"head".to_vec()),
                Piece::Kept(ChunkHash::of(b"gone")),
            ],
            Drawn::default(),
            Keeps::new((Vec::new(), Cuts::default()), Grain::of(0), None),
        );
        let refused = states
            .keep(lacking.unwrap(), &mut Lasts::default())
            .unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::NotFound, "{refused}");
        assert!(states.manifest(Height::new(2)).is_err(), "not kept");
    }

    #[test]
    fn a_damaged_chunk_is_not_held() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let snapshot = snapshot(3, &mut state(1, &states.keys()));
        let _kept = states.keep(snapshot, &mut Lasts::default()).unwrap();
        let manifest = states.manifest(Height::new(3)).unwrap();
        let hash = manifest.chunks()[1];
        let path = dir.path().join("states/chunks").join(name(&hash));
        std::fs::write(&path, b"damaged").unwrap();
        let chunks = states.chunks_of(&Patches::default());
        assert!(chunks.held(&hash).is_err(), "damaged");
    }

    /// A member goes on while its states are written, and one that ends waits
    /// for them.
    #[test]
    fn states_are_written_in_turn_behind_the_member() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        let mut held = state(100_000, &depot.keys());
        let mut roots = Vec::new();
        for height in 1_u64..5 {
            write(&mut held, height.saturating_add(1), "again");
            let taken = snapshot(height, &mut held);
            roots.push(taken.milestone().root());
            depot.keep(taken).unwrap();
        }
        let two = depot.written(2).unwrap();
        assert!(two.is_some(), "no more than two are still to be written");
        drop(depot);
        let states = States::open(dir.path().join("states")).unwrap();
        for (height, root) in (1..).zip(roots) {
            let manifest = states.manifest(Height::new(height)).unwrap();
            assert_eq!(manifest.root(), root, "{height}");
        }
    }

    /// One that cannot be written is told of, and those after it are not
    /// written either.
    #[test]
    fn a_state_that_cannot_be_written_ends_the_writing() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        let mut held = state(10, &depot.keys());
        depot.keep(snapshot(1, &mut held)).unwrap();
        depot
            .keep(snapshot(2, &mut FieldedShard::default()))
            .unwrap();
        let after = depot.keep(snapshot(3, &mut held));
        let told = after.and_then(|()| {
            while depot.written(0)?.is_some() {}
            Ok(())
        });
        let _refused = told.unwrap_err();
        // It may be told of only once it is on its way.
        let later = depot.keep(snapshot(4, &mut held));
        assert!(
            later.and_then(|()| depot.written(0)).is_err(),
            "nor any later"
        );
        drop(depot);
        let states = States::open(dir.path().join("states")).unwrap();
        assert!(states.manifest(Height::new(1)).is_ok());
        for height in 2..5 {
            let manifest = states.manifest(Height::new(height));
            assert!(manifest.is_err(), "{height}");
        }
    }

    #[test]
    fn only_state_files_name_a_height() {
        assert_eq!(
            parse("00000000000000000042.state", SUFFIX),
            Some(Height::new(42)),
            "a state"
        );
        let others = [
            "42.state",
            "000000000000000000042.state",
            "0000000000000000004x.state",
            "00000000000000000042.snap",
            ".state-tmp",
        ];
        for name in others {
            assert_eq!(parse(name, SUFFIX), None, "{name}");
        }
    }

    #[test]
    fn a_chunk_is_named_by_its_hash_in_hex() {
        let hash = ChunkHash::of(b"x");
        let named = name(&hash);
        assert_eq!(named.len(), 64, "two digits a byte");
        assert!(
            named.starts_with(&format!("{:02x}", hash.as_bytes()[0])),
            "in order"
        );
    }
}
