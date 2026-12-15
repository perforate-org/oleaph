//! The states a replica held at its checkpoints, so that it can forget the
//! blocks that made them.
//!
//! A state is kept in chunks, each in a file of its own under `chunks/`,
//! named by its hash in hex, and a state at a height is file
//! `<height as 20 digits>.state`, which holds its [`Manifest`] and nothing
//! else. A chunk that two states share is written once: a checkpoint
//! writes only the chunks the store lacks, which are those its blocks
//! changed. A chunk no kept state names is removed once the states that
//! named it are forgotten.
//!
//! The first chunk of a state holds the record of the leaders' last turns,
//! then the receipts of its recent ingress, then the open imports, then
//! the shard's terms; a chunk of each parcel the imports staged follows,
//! in the order they list them, and the other chunks hold the shard's
//! state as [`ShardState::chunks`] cuts it. The root of a certified
//! checkpoint names the chunks, so loading checks them against the
//! certificate.
//!
//! Every file is written to a temporary file, synced and renamed into
//! place; a state's chunks are durable before its manifest is, and
//! leftover temporary files are removed on open.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::ShardState;
use oleaph_wal::{disk, sync_dir};

use super::imports::Imports;
use super::receipts::Receipts;
use super::terms::Terms;
use crate::chain::vote::BlockId;
use crate::checkpoint::{
    Checkpoint, CheckpointCertificate, ChunkHash, Framed, Height, Manifest, Milestone,
};
use crate::core::Annals;
use crate::view::View;

const SUFFIX: &str = ".state";
const TEMP_PREFIX: &str = ".state-";

/// The directory of the chunks, in the directory of the states.
const CHUNKS: &str = "chunks";

/// What a replica keeps of its state at a checkpoint: the shard's state,
/// the receipts of its recent ingress, its open imports, its terms and the
/// turns of its leaders on record.
#[cfg(test)]
pub(crate) type Parts<'kept> = (
    &'kept ShardState,
    &'kept Receipts,
    &'kept Imports,
    &'kept Terms,
    &'kept Annals,
);

/// What a replica keeps of its state at a checkpoint, as [`decode`]
/// reads it back: the shard's state, the receipts of its recent ingress,
/// its open imports, its terms and the turns of its leaders on record.
pub(crate) type Kept = (ShardState, Receipts, Imports, Terms, Annals);

/// One chunk of a state at a checkpoint, as the replica hands it over to
/// be kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// Cut afresh, with its hash: the store may lack it.
    Fresh(ChunkHash, Vec<u8>),
    /// The chunk of this hash, which the state at the replica's last
    /// checkpoint holds, and so the store too.
    Kept(ChunkHash),
}

impl Piece {
    /// `bytes`, cut afresh.
    pub(crate) fn fresh(bytes: Vec<u8>) -> Self {
        Self::Fresh(ChunkHash::of(&bytes), bytes)
    }

    /// The hash of the chunk.
    pub(crate) const fn hash(&self) -> ChunkHash {
        match self {
            Self::Fresh(hash, _) | Self::Kept(hash) => *hash,
        }
    }
}

/// A replica's state at one of its checkpoints, named by its manifest,
/// with the chunks it cut afresh, which the store may lack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    checkpoint: Checkpoint,
    manifest: Manifest,
    fresh: Vec<(ChunkHash, Vec<u8>)>,
}

impl Snapshot {
    /// The state of `parts`, which block `last`, of its view, left at
    /// `height`, every chunk cut afresh.
    ///
    /// # Errors
    ///
    /// When the state does not encode, as [`Manifest::of`].
    #[cfg(test)]
    pub(crate) fn take(
        height: Height,
        last: (BlockId, View),
        parts: Parts<'_>,
    ) -> io::Result<Self> {
        let (state, receipts, imports, terms, annals) = parts;
        let mut chunks = leading((receipts, imports, terms, annals), &[], Milestone::NONE)?;
        chunks.extend(state.chunks()?);
        Ok(Self::of(height, last, chunks.into_iter().map(Piece::fresh)))
    }

    /// The state in `pieces`, in order, which block `last`, of its view,
    /// left at `height`.
    pub(crate) fn of(
        height: Height,
        (block, view): (BlockId, View),
        pieces: impl IntoIterator<Item = Piece>,
    ) -> Self {
        let mut hashes = Vec::new();
        let mut fresh = Vec::new();
        for piece in pieces {
            hashes.push(piece.hash());
            if let Piece::Fresh(hash, bytes) = piece {
                fresh.push((hash, bytes));
            }
        }
        let manifest = Manifest::named(hashes);
        Self {
            checkpoint: Checkpoint::new(height, block, view, manifest.root()),
            manifest,
            fresh,
        }
    }

    /// The state framed as `encoded`, which block `last`, of its view,
    /// left at `height`: a state taken from the others whole.
    ///
    /// # Errors
    ///
    /// When `encoded` is not a frame.
    pub(crate) fn framed(
        height: Height,
        last: (BlockId, View),
        encoded: &[u8],
    ) -> Result<Self, DecodeError> {
        let chunks = Framed::read(encoded)?.chunks();
        Ok(Self::of(
            height,
            last,
            chunks.map(|chunk| Piece::fresh(chunk.to_vec())),
        ))
    }

    /// The state it is, as a later ledger says it was kept.
    pub(crate) const fn milestone(&self) -> Milestone {
        Milestone::new(self.checkpoint.height(), self.checkpoint.root())
    }

    /// The checkpoint that names it.
    #[cfg(test)]
    pub(crate) const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// The chunks it cut afresh.
    #[cfg(test)]
    pub(crate) fn fresh(&self) -> &[(ChunkHash, Vec<u8>)] {
        &self.fresh
    }
}

/// The chunks of a state at a checkpoint before the shard's: the
/// replica's own, then the parcels its imports staged. `start` is where
/// the committee's consensus starts again at that height, as it writes
/// it: none for a consensus that starts from the last block alone.
///
/// # Errors
///
/// When a part does not encode.
pub(crate) fn leading(
    (receipts, imports, terms, annals): (&Receipts, &Imports, &Terms, &Annals),
    start: &[u8],
    kept: Milestone,
) -> io::Result<Vec<Vec<u8>>> {
    let mut own = Vec::new();
    annals.encode(&mut own)?;
    put_bytes(&mut own, start)?;
    receipts.encode(&mut own)?;
    let parcels = imports.encode(&mut own)?;
    terms.encode(&mut own)?;
    kept.encode(&mut own)?;
    let mut chunks = vec![own];
    chunks.extend(parcels);
    Ok(chunks)
}

/// `parts` framed, with where the consensus starts again, `start`, and
/// the state last kept before, `kept`, as a state taken from the others
/// arrives.
///
/// # Errors
///
/// When a part does not encode.
#[cfg(test)]
pub(crate) fn encode(parts: Parts<'_>, start: &[u8], kept: Milestone) -> io::Result<Vec<u8>> {
    let (state, receipts, imports, terms, annals) = parts;
    let mut chunks = leading((receipts, imports, terms, annals), start, kept)?;
    chunks.extend(state.chunks()?);
    Framed::frame(&chunks)
}

/// What `encoded`, a state framed, holds, all of it.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn decode(encoded: &[u8]) -> Result<(Kept, Milestone), DecodeError> {
    let mut chunks = Framed::read(encoded)?.chunks();
    let mut own = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
    let annals = Annals::decode(&mut own)?;
    let _start = own.bytes()?;
    let receipts = Receipts::decode(&mut own)?;
    let imports = Imports::decode(&mut own, &mut chunks)?;
    let terms = Terms::decode(&mut own)?;
    let kept = Milestone::decode(&mut own)?;
    own.finish()?;
    let state = ShardState::assemble(chunks)?;
    Ok(((state, receipts, imports, terms, annals), kept))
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

/// The directory of a replica's states.
#[derive(Debug)]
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
        states.sweep()?;
        Ok(states)
    }

    /// Writes `snapshot` durably, and returns the checkpoint that names
    /// it.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or the store lacks a chunk it kept.
    pub(crate) fn keep(&self, snapshot: &Snapshot) -> io::Result<Checkpoint> {
        write(&self.dir, snapshot)
    }

    /// Writes `snapshot` durably on a thread of its own, while the
    /// replica goes on deciding.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub(crate) fn keep_behind(&self, snapshot: Snapshot) -> io::Result<Writing> {
        let dir = self.dir.clone();
        let thread = thread::Builder::new()
            .name(format!(
                "oleaph-bft-state-{}",
                snapshot.checkpoint.height().get()
            ))
            .spawn(move || write(&dir, &snapshot))?;
        Ok(Writing {
            thread: Some(thread),
        })
    }

    /// The state `certificate` certifies, framed.
    ///
    /// # Errors
    ///
    /// When it was not kept, or the store holds another state.
    pub(crate) fn load(&self, certificate: &CheckpointCertificate) -> io::Result<Vec<u8>> {
        let path = self.path(certificate.height());
        let manifest = self.manifest(certificate.height())?;
        if manifest.root() != certificate.root() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: not the state the committee certified", path.display()),
            ));
        }
        self.framed(&path, &manifest)
    }

    /// The newest state kept, framed, with its height: none when none
    /// was kept.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or the store lacks a chunk of it.
    pub(crate) fn newest(&self) -> io::Result<Option<(Height, Vec<u8>)>> {
        let kept = self.kept()?;
        let Some((height, path)) = kept.into_iter().max_by_key(|(height, _)| *height) else {
            return Ok(None);
        };
        let state = self.framed(&path, &read_manifest(&path)?)?;
        Ok(Some((height, state)))
    }

    /// The chunks `manifest`, the state file at `path`, names, framed.
    fn framed(&self, path: &Path, manifest: &Manifest) -> io::Result<Vec<u8>> {
        let chunks = manifest
            .chunks()
            .iter()
            .map(|hash| {
                self.held(hash)?.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{}: a chunk is missing", path.display()),
                    )
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Framed::frame(&chunks)
    }

    /// The manifest of the state kept at `height`.
    ///
    /// # Errors
    ///
    /// When none was kept, or it does not decode.
    pub(crate) fn manifest(&self, height: Height) -> io::Result<Manifest> {
        read_manifest(&self.path(height))
    }

    /// The chunk of hash `hash`, if the store holds it.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or its file holds other bytes.
    pub(crate) fn held(&self, hash: &ChunkHash) -> io::Result<Option<Vec<u8>>> {
        let path = self.chunks().join(name(hash));
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if ChunkHash::of(&bytes) != *hash {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: not the chunk it names", path.display()),
            ));
        }
        Ok(Some(bytes))
    }

    /// Deletes the states below `height`. Their chunks stay until
    /// [`States::sweep`].
    ///
    /// # Errors
    ///
    /// When one cannot be deleted.
    pub(crate) fn forget_below(&self, height: Height) -> io::Result<()> {
        for (kept, path) in self.kept()? {
            if kept < height {
                disk::remove_file(&path)?;
            }
        }
        sync_dir(&self.dir)
    }

    /// Removes the chunks no kept state names. No state may be being
    /// written: its chunks are named by no state yet.
    ///
    /// # Errors
    ///
    /// When a state does not decode, or a chunk cannot be removed.
    pub(crate) fn sweep(&self) -> io::Result<()> {
        let mut named = BTreeSet::new();
        for (_, path) in self.kept()? {
            named.extend(read_manifest(&path)?.chunks().iter().map(name));
        }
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
        let mut kept = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if let Some(height) = entry.file_name().to_str().and_then(parse) {
                kept.push((height, entry.path()));
            }
        }
        Ok(kept)
    }

    fn chunks(&self) -> PathBuf {
        self.dir.join(CHUNKS)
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

/// The manifest a state file at `path` holds.
fn read_manifest(path: &Path) -> io::Result<Manifest> {
    let bytes = fs::read(path)?;
    let mut reader = Reader::new(&bytes);
    Manifest::decode(&mut reader)
        .and_then(|manifest| reader.finish().map(|()| manifest))
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {error}", path.display()),
            )
        })
}

/// Writes `snapshot` durably into `dir`, the chunks the store lacks first,
/// and returns the checkpoint that names it.
fn write(dir: &Path, snapshot: &Snapshot) -> io::Result<Checkpoint> {
    let chunks = dir.join(CHUNKS);
    let mut placed = false;
    for (hash, bytes) in &snapshot.fresh {
        let path = chunks.join(name(hash));
        if !path.try_exists()? {
            disk::place(&chunks, &path, TEMP_PREFIX, |file| file.write_all(bytes))?;
            placed = true;
        }
    }
    for hash in snapshot.manifest.chunks() {
        if !chunks.join(name(hash)).try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the store lacks a chunk the state kept from its last checkpoint",
            ));
        }
    }
    if placed {
        sync_dir(&chunks)?;
    }
    let mut manifest = Vec::new();
    snapshot.manifest.encode(&mut manifest)?;
    let path = path(dir, snapshot.checkpoint.height());
    disk::replace(dir, &path, TEMP_PREFIX, |file| file.write_all(&manifest))?;
    Ok(snapshot.checkpoint)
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

/// A state being written on a thread of its own: see
/// [`States::keep_behind`]. Dropping it waits for the thread.
#[derive(Debug)]
pub(crate) struct Writing {
    /// `None` once joined.
    thread: Option<JoinHandle<io::Result<Checkpoint>>>,
}

impl Writing {
    /// Whether the state is written, or failed to be: [`Writing::finish`]
    /// then waits no longer.
    pub(crate) fn is_done(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the state to be written, and returns the checkpoint that
    /// names it.
    ///
    /// # Errors
    ///
    /// When it could not be written, or the thread panicked.
    pub(crate) fn finish(mut self) -> io::Result<Checkpoint> {
        self.join()
    }

    fn join(&mut self) -> io::Result<Checkpoint> {
        let thread = self
            .thread
            .take()
            .ok_or_else(|| io::Error::other("the state was written already"))?;
        thread
            .join()
            .map_err(|_| io::Error::other("the thread writing the state panicked"))?
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _written = self.join();
        }
    }
}

/// The height a state file is named after.
fn parse(name: &str) -> Option<Height> {
    let digits = name.strip_suffix(SUFFIX)?;
    if digits.len() != 20 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().map(Height::new)
}

/// Where a member keeps the state of its ledger at each checkpoint, to
/// start again from the last and to hand it to a member that lacks it.
///
/// A state is written behind, while the member goes on: the one before
/// it is forgotten once the next checkpoint finds it written.
#[derive(Debug)]
pub(crate) struct Depot {
    states: States,
    /// The state being written.
    writing: Option<Writing>,
    /// The height of the newest state it knows written.
    written: Option<Height>,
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
            states,
            writing: None,
            written: None,
        })
    }

    /// The newest state kept, framed, with its height, if one was: what
    /// the ledger starts again from.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    pub(crate) fn newest(&mut self) -> io::Result<Option<(Height, Vec<u8>)>> {
        let newest = self.states.newest()?;
        self.written = newest.as_ref().map(|(height, _)| *height);
        Ok(newest)
    }

    /// Keeps `snapshot`, the state at a checkpoint, and returns the
    /// height of the state before it, once that one is written: the
    /// ledger starts again there at the earliest.
    ///
    /// # Errors
    ///
    /// When the state before it could not be written.
    pub(crate) fn keep(&mut self, snapshot: Snapshot) -> io::Result<Option<Height>> {
        let mut finished = None;
        if let Some(writing) = self.writing.take() {
            finished = Some(writing.finish()?.height());
            self.written = finished;
        }
        if let Some(written) = self.written {
            self.states.forget_below(written)?;
            self.states.sweep()?;
        }
        self.writing = Some(self.states.keep_behind(snapshot)?);
        Ok(finished)
    }

    /// The height of the last state it holds whole.
    pub(crate) const fn written(&self) -> Option<Height> {
        self.written
    }

    /// The manifest of the state kept at `height`, if that is the last
    /// it holds whole.
    pub(crate) fn manifest(&self, height: Height) -> Option<Manifest> {
        let whole = self.written == Some(height);
        whole.then(|| self.states.manifest(height).ok()).flatten()
    }

    /// The chunk of `index` of the state kept at `height`, if that is
    /// the last it holds whole.
    pub(crate) fn chunk(&self, height: Height, index: u32) -> Option<Vec<u8>> {
        let manifest = self.manifest(height)?;
        let hash = manifest.chunks().get(usize::try_from(index).ok()?)?;
        self.held(hash)
    }

    /// The chunk of the name `hash`, if a state it keeps holds it.
    pub(crate) fn held(&self, hash: &ChunkHash) -> Option<Vec<u8>> {
        self.states.held(hash).ok().flatten()
    }

    /// Keeps `snapshot`, a state the ledger took from the others, as
    /// the last it holds whole.
    ///
    /// # Errors
    ///
    /// When the state cannot be written.
    pub(crate) fn take(&mut self, snapshot: &Snapshot) -> io::Result<()> {
        // One written behind is of an earlier height: it need not end
        // well.
        drop(self.writing.take());
        let height = self.states.keep(snapshot)?.height();
        self.written = Some(height);
        self.states.forget_below(height)?;
        self.states.sweep()
    }

    /// Where the consensus starts again at the newest state kept, as
    /// the state holds it, once the state is written.
    #[cfg(test)]
    pub(crate) fn start(&mut self) -> io::Result<Option<Vec<u8>>> {
        if let Some(writing) = self.writing.take() {
            self.written = Some(writing.finish()?.height());
        }
        let Some((_, state)) = self.states.newest()? else {
            return Ok(None);
        };
        let start = start(&state).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Some(start.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::super::imports::Imports;
    use super::super::receipts::Receipts;
    use super::{Depot, Height, Piece, Snapshot, States, decode, name, parse};
    use crate::chain::vote::BlockId;
    use crate::checkpoint::{CheckpointCertificate, ChunkHash};
    use crate::core::Annals;
    use crate::replica::terms::Terms;
    use crate::view::View;

    const LAST: (BlockId, View) = (BlockId::new([1; 32]), View::new(2));

    /// `state`, with no receipts or imports, on the first terms, at
    /// `height`.
    fn snapshot(height: u64, state: &ShardState) -> Snapshot {
        let parts = (
            state,
            &Receipts::default(),
            &Imports::default(),
            &Terms::first(),
            &Annals::default(),
        );
        Snapshot::take(Height::new(height), LAST, parts).unwrap()
    }

    /// A state of `keys` keys of 64 bytes each, all written at version 1.
    fn state(keys: u32) -> ShardState {
        let mut state = ShardState::default();
        let batch = (0..keys).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [7; 64])
        });
        let _applied = state.apply(Version::new(1), Command::Kv(batch));
        state
    }

    #[test]
    fn a_depot_gives_the_parts_of_the_last_state_it_holds_whole() {
        let dir = tempfile::tempdir().unwrap();
        let mut depot = Depot::open(dir.path().join("states")).unwrap();
        assert_eq!(depot.newest().unwrap(), None);
        assert_eq!(depot.written(), None);
        let two = Height::new(2);
        let four = Height::new(4);
        let first = depot.keep(snapshot(2, &state(10))).unwrap();
        let second = depot.keep(snapshot(4, &state(20))).unwrap();
        assert_eq!((first, second), (None, Some(two)));
        assert_eq!(depot.written(), Some(two));
        // That at four may not be whole yet: it gives no part of it.
        assert_eq!(depot.manifest(four), None);
        assert_eq!(depot.chunk(four, 0), None);
        let manifest = depot.manifest(two).unwrap();
        for index in 0..u32::try_from(manifest.count()).unwrap() {
            let chunk = depot.chunk(two, index).unwrap();
            assert!(manifest.holds(index, &chunk), "{index}");
            assert_eq!(depot.held(&ChunkHash::of(&chunk)), Some(chunk));
        }
        assert_eq!(depot.chunk(two, u32::MAX), None, "no such chunk");
        assert_eq!(depot.held(&ChunkHash::of(b"none")), None);
        // A state taken from the others is the last it holds whole.
        let taken = snapshot(6, &state(30));
        depot.take(&taken).unwrap();
        let six = Height::new(6);
        assert_eq!(depot.written(), Some(six));
        let root = taken.milestone().root();
        assert_eq!(depot.manifest(six).unwrap().root(), root);
        assert_eq!(depot.manifest(two), None, "let go");
        assert_eq!(depot.start().unwrap(), Some(Vec::new()));
        // One that opens again finds it.
        drop(depot);
        let mut again = Depot::open(dir.path().join("states")).unwrap();
        let newest = again.newest().unwrap().map(|(height, _)| height);
        assert_eq!(newest, Some(six));
        assert_eq!(again.written(), Some(six));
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
        let state = state(1);
        let snapshot = snapshot(3, &state);
        let checkpoint = states.keep(&snapshot).unwrap();
        let manifest = states.manifest(Height::new(3)).unwrap();
        assert_eq!(manifest.root(), checkpoint.root(), "its manifest");
        assert_eq!(
            manifest.count(),
            3,
            "its own, the shard's head, one of keys"
        );
        for (index, hash) in (0..).zip(manifest.chunks()) {
            let bytes = states.held(hash).unwrap().unwrap();
            assert!(manifest.holds(index, &bytes), "chunk {index}");
        }
        assert_eq!(
            states.held(&ChunkHash::of(b"other")).unwrap(),
            None,
            "not held"
        );
        assert!(states.manifest(Height::new(4)).is_err(), "not kept");
        let certified = CheckpointCertificate::new(checkpoint, BTreeMap::new());
        let ((loaded, ..), _) = decode(&states.load(&certified).unwrap()).unwrap();
        assert_eq!(loaded, state, "loads whole");
    }

    #[test]
    fn a_chunk_is_written_once_and_goes_once_no_state_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let mut held = state(40_000);
        let first = snapshot(10, &held);
        let _first = states.keep(&first).unwrap();
        let count = chunks(dir.path());
        assert!(count > 3, "several chunks of keys");
        let _applied = held.apply(
            Version::new(2),
            Command::Kv(WriteBatch::new().put(0_u32.to_be_bytes(), "new")),
        );
        let _second = states.keep(&snapshot(20, &held)).unwrap();
        assert_eq!(
            chunks(dir.path()),
            count + 2,
            "a new head and the chunk written"
        );
        states.forget_below(Height::new(20)).unwrap();
        states.sweep().unwrap();
        assert_eq!(chunks(dir.path()), count, "the old head and chunk go");
        assert!(states.manifest(Height::new(10)).is_err(), "forgotten");
        let reopened = States::open(dir.path().join("states")).unwrap();
        assert_eq!(chunks(dir.path()), count, "all named");
        assert!(reopened.manifest(Height::new(20)).is_ok(), "kept");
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
            LAST,
            [
                Piece::fresh(b"head".to_vec()),
                Piece::Kept(ChunkHash::of(b"gone")),
            ],
        );
        assert!(states.keep(&lacking).is_err(), "refused");
        assert!(states.manifest(Height::new(2)).is_err(), "not kept");
    }

    #[test]
    fn a_damaged_chunk_is_not_held() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let snapshot = snapshot(3, &state(1));
        let _kept = states.keep(&snapshot).unwrap();
        let manifest = states.manifest(Height::new(3)).unwrap();
        let hash = manifest.chunks()[2];
        let path = dir.path().join("states/chunks").join(name(&hash));
        std::fs::write(&path, b"damaged").unwrap();
        assert!(states.held(&hash).is_err(), "damaged");
    }

    #[test]
    fn dropping_a_state_written_behind_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let taken = snapshot(5, &state(100_000));
        let root = taken.checkpoint().root();
        let writing = states.keep_behind(taken).unwrap();
        // Writing and syncing megabytes takes the thread far longer than
        // coming back here.
        assert!(!writing.is_done(), "still writing");
        drop(writing);
        let manifest = states.manifest(Height::new(5)).unwrap();
        assert_eq!(manifest.root(), root, "written");
    }

    #[test]
    fn only_state_files_name_a_height() {
        assert_eq!(
            parse("00000000000000000042.state"),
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
            assert_eq!(parse(name), None, "{name}");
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
