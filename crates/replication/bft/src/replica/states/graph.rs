//! The graph of a state at a checkpoint, as a depot keeps it: of a chunk of
//! its pages that it wrote before, only the pages that changed since.
//!
//! A chunk is written whole once, as the other chunks of a state are, and is
//! the base of what it is at the checkpoints after: each of those writes the
//! pages of it that changed since the one before into a file of patches,
//! `<height as 20 digits>.patches`, and its state says which patches make the
//! chunk of the base. Once they are more than half of the chunk, it is written
//! whole again, or, if they are of a few pages over and over, those once more.
//! And once the files are larger than the graph, what is still needed of the
//! oldest goes into the newest, so that they can go. So a page that changed is
//! written a few times, and not at each checkpoint after, and all of it takes
//! about twice the room of the graph.
//!
//! B-trees keep the changes of a page beside it likewise ("Closing the B-tree
//! vs. LSM-tree Write Amplification Gap", FAST 2022), and file systems that are
//! logs clean the oldest of them likewise (Rosenblum and Ousterhout, 1992).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Listed, Mark, PAGE, Partitions, Prints, Renewal, Roots, patch, patched};

use super::{CHUNKS, TEMP_PREFIX, name, patches_of, undecodable};
use crate::checkpoint::{ChunkHash, Height};
use crate::wire::{put_count, read_count};

/// A graph, and the trees over it.
pub(crate) type Grown = (Partitions, Roots);

/// The graph of a state, to be kept: a copy, which shares its pages, and what
/// each of its chunks holds.
#[derive(Debug, Default)]
pub(crate) struct Drawn {
    graph: Partitions,
    chunks: Vec<(Listed, Prints)>,
}

impl Drawn {
    /// That of `graph`, which has the chunks `chunks`, in order.
    pub(crate) fn of(graph: &Partitions, chunks: Vec<(Listed, Prints)>) -> Self {
        Self {
            chunks,
            graph: graph.clone(),
        }
    }

    /// What each chunk holds, in order.
    pub(crate) fn list(&self) -> Vec<Listed> {
        self.chunks.iter().map(|(listed, _)| *listed).collect()
    }

    /// About how many bytes the pages are.
    fn size(&self) -> u64 {
        let pages = self.chunks.iter().map(|(_, prints)| prints.count());
        let bytes = pages.sum::<usize>().saturating_mul(PAGE);
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }
}

/// Where some pages of a chunk are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Patch {
    /// The state whose file of patches it is in.
    of: Height,
    /// Where it begins there, and how many bytes it is.
    at: u64,
    len: u64,
    /// How many pages it has.
    pages: u64,
}

/// What makes a chunk that is not written whole.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Made {
    /// The chunk that was.
    base: ChunkHash,
    /// What changed since, the earliest first.
    patches: Vec<Patch>,
}

/// The chunks of a state that are not written whole, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Patches(BTreeMap<ChunkHash, Made>);

impl Patches {
    /// The names of the bases.
    pub(super) fn bases(&self) -> impl Iterator<Item = &ChunkHash> {
        self.0.values().map(|made| &made.base)
    }

    /// The states whose files of patches they are in.
    pub(super) fn files(&self) -> impl Iterator<Item = Height> {
        let patches = self.0.values().flat_map(|made| &made.patches);
        patches.map(|patch| patch.of)
    }

    /// Whether it has the chunk `name`.
    pub(super) fn have(&self, name: &ChunkHash) -> bool {
        self.0.contains_key(name)
    }

    /// Writes how many there are, `u32`, then of each its name, its base's, how
    /// many patches make it, `u32`, and `of u64 | at u64 | len u64 | pages u64`
    /// of each.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are too many for their count.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (name, made) in &self.0 {
            out.write_all(name.as_bytes())?;
            out.write_all(made.base.as_bytes())?;
            put_count(out, made.patches.len())?;
            let numbers = made.patches.iter();
            let numbers =
                numbers.flat_map(|patch| [patch.of.get(), patch.at, patch.len, patch.pages]);
            for number in numbers {
                out.write_all(&number.to_le_bytes())?;
            }
        }
        Ok(())
    }

    /// Reads what [`Patches::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut chunks = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let name = ChunkHash::new(reader.read()?);
            let base = ChunkHash::new(reader.read()?);
            let patches = (0..read_count(reader)?).map(|_| {
                Ok(Patch {
                    of: Height::new(reader.read()?),
                    at: reader.read()?,
                    len: reader.read()?,
                    pages: reader.read()?,
                })
            });
            let patches = patches.collect::<Result<_, DecodeError>>()?;
            let _none = chunks.insert(name, Made { base, patches });
        }
        Ok(Self(chunks))
    }
}

/// A chunk as the last state has it.
#[derive(Debug)]
struct Last {
    name: ChunkHash,
    prints: Prints,
    made: Made,
    /// The pages of its base.
    base: Prints,
}

/// How to write a chunk.
enum Way {
    /// Not at all: it is there.
    There,
    Whole,
    /// Its pages that changed since the last state.
    Changed,
    /// Its pages that its base has not, in place of all the patches before.
    Again,
}

impl Last {
    /// One written whole.
    fn whole(name: ChunkHash, prints: Prints) -> Self {
        let made = Made {
            base: name,
            patches: Vec::new(),
        };
        Self {
            name,
            base: prints.clone(),
            prints,
            made,
        }
    }

    /// How to write what it is now, the chunk `name` of `prints`, for a state
    /// that is to go by no patch in the file of `past`, or one before it.
    fn way(&self, (name, prints): (ChunkHash, &Prints), past: Option<Height>) -> Way {
        let is_old = |patch: &Patch| Some(patch.of) <= past;
        let is_old = self.made.patches.first().is_some_and(is_old);
        if self.name == name && !is_old {
            return Way::There;
        }
        let count = |pages: usize| u64::try_from(pages).unwrap_or(u64::MAX);
        let most = count(prints.count()).div_euclid(2);
        let before: u64 = self.made.patches.iter().map(|patch| patch.pages).sum();
        let changed = count(prints.apart(&self.prints));
        if !is_old && before.saturating_add(changed) <= most {
            return Way::Changed;
        }
        // Were they as many as may be, the next page would be too much again.
        let room = if is_old { most } else { most.div_euclid(2) };
        if count(prints.apart(&self.base)) <= room {
            Way::Again
        } else {
            Way::Whole
        }
    }
}

/// The chunks of the last state written, by where each begins: what the next
/// one goes by.
#[derive(Debug, Default)]
pub(super) struct Lasts {
    chunks: BTreeMap<Mark, Last>,
    /// How large each file of patches is that they go by.
    files: BTreeMap<Height, u64>,
}

impl Lasts {
    /// The last of the files to go by no more, so that the rest take no more
    /// than `room` together.
    fn past(&self, room: u64) -> Option<Height> {
        let mut left: u64 = self.files.values().sum();
        let mut past = None;
        for (of, len) in &self.files {
            if left <= room {
                break;
            }
            left = left.saturating_sub(*len);
            past = Some(*of);
        }
        past
    }

    /// Lets the files go that none of the chunks goes by.
    fn tidy(&mut self) {
        let patches = self.chunks.values().flat_map(|last| &last.made.patches);
        let named: BTreeSet<_> = patches.map(|patch| patch.of).collect();
        self.files.retain(|of, _| named.contains(of));
    }

    /// What the state is to say of those that are not whole.
    fn patches(&self) -> Patches {
        let parted = self.chunks.values();
        let parted = parted.filter(|last| !last.made.patches.is_empty());
        Patches(parted.map(|last| (last.name, last.made.clone())).collect())
    }
}

/// Where a depot keeps the chunks of one of its states.
#[derive(Debug, Clone)]
pub(crate) struct Chunks {
    /// The directory of the states.
    dir: PathBuf,
    patches: Patches,
}

impl Chunks {
    /// Those of a state in the directory `dir`, of which `patches` says which
    /// are not written whole.
    pub(super) const fn new(dir: PathBuf, patches: Patches) -> Self {
        Self { dir, patches }
    }

    /// The chunk of the name `name`, if it is there.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or its file holds other bytes.
    pub(crate) fn held(&self, name: &ChunkHash) -> io::Result<Option<Vec<u8>>> {
        match self.patches.0.get(name) {
            None => self.whole(name),
            Some(made) => Ok(self.made(name, made)?.map(|(_, chunk)| chunk)),
        }
    }

    /// The chunk of the name `name`, which is made as `made` says, after its
    /// base: if all of it is there.
    fn made(&self, name: &ChunkHash, made: &Made) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
        let Some(base) = self.whole(&made.base)? else {
            return Ok(None);
        };
        let patches = made.patches.iter().map(|patch| self.patch(patch));
        let Some(patches) = there(patches.collect::<io::Result<Vec<_>>>())? else {
            return Ok(None);
        };
        let patches = patches.iter().map(Vec::as_slice);
        let chunk = patched(&base, patches).map_err(undecodable)?;
        let chunk = is_named(&self.dir, name, chunk)?;
        Ok(Some((base, chunk)))
    }

    /// The bytes of `patch`.
    fn patch(&self, patch: &Patch) -> io::Result<Vec<u8>> {
        let mut file = fs::File::open(patches_of(&self.dir, patch.of))?;
        let _at = file.seek(SeekFrom::Start(patch.at))?;
        let mut bytes = Vec::new();
        let _len = file.take(patch.len).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// The chunk of the name `hash` that was written whole.
    fn whole(&self, hash: &ChunkHash) -> io::Result<Option<Vec<u8>>> {
        let path = self.dir.join(CHUNKS).join(name(hash));
        let bytes = there(fs::read(&path))?;
        bytes.map(|bytes| is_named(&path, hash, bytes)).transpose()
    }

    /// The graph whose chunks are `chunks`, with its trees, and what the next
    /// state is to go by.
    ///
    /// # Errors
    ///
    /// When a chunk cannot be read, or they make no graph.
    pub(super) fn graph(&self, chunks: &[Listed]) -> io::Result<(Grown, Lasts)> {
        let (none, roots) = (Partitions::default(), Roots::default());
        let renewal = Renewal::new(&none, &roots, chunks.to_vec());
        let mut renewal = renewal.map_err(io::Error::other)?;
        let mut lasts = Lasts::default();
        for listed in chunks {
            let name = ChunkHash::listed(listed);
            let missing = || lacking(&self.dir);
            let prints = |chunk: &[u8]| Prints::of(chunk).ok_or_else(missing);
            let (chunk, last) = if let Some(made) = self.patches.0.get(&name) {
                let (base, chunk) = self.made(&name, made)?.ok_or_else(missing)?;
                let last = Last {
                    name,
                    prints: prints(&chunk)?,
                    made: made.clone(),
                    base: prints(&base)?,
                };
                (chunk, last)
            } else {
                let chunk = self.whole(&name)?.ok_or_else(missing)?;
                let last = Last::whole(name, prints(&chunk)?);
                (chunk, last)
            };
            let mark = renewal.put(&chunk).map_err(io::Error::other)?;
            drop(lasts.chunks.insert(mark, last));
        }
        for of in self.patches.files() {
            let size = fs::metadata(patches_of(&self.dir, of))?.len();
            let _same = lasts.files.insert(of, size);
        }
        let grown = renewal.finish().map_err(io::Error::other)?;
        Ok((grown, lasts))
    }
}

/// What was `read`, or `None` when a file is not there.
fn there<T>(read: io::Result<T>) -> io::Result<Option<T>> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// That a chunk of the state at `path` is not there.
pub(super) fn lacking(path: &Path) -> io::Error {
    let said = format!("{}: a chunk is missing", path.display());
    io::Error::new(io::ErrorKind::NotFound, said)
}

/// `bytes`, read at `path`, if they are the chunk of the name `name`.
fn is_named(path: &Path, name: &ChunkHash, bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    if name.names(&bytes) {
        return Ok(bytes);
    }
    let said = format!("{}: not the chunk it names", path.display());
    Err(io::Error::new(io::ErrorKind::InvalidData, said))
}

/// Writes the graph `drawn` durably for the state at `height` in the directory
/// `dir`, but for the entries of the directory of the chunks: `lasts` are those
/// of the state before. Returns what the state is to say of the chunks that are
/// not whole, and what the next one is to go by.
///
/// # Errors
///
/// When it cannot be written.
pub(super) fn write(
    (dir, height): (&Path, Height),
    drawn: Drawn,
    mut lasts: Lasts,
) -> io::Result<(Patches, Lasts)> {
    let old = lasts.past(drawn.size());
    let mut next = Lasts::default();
    let mut parted = Vec::new();
    for (listed, prints) in drawn.chunks {
        let (mark, name) = (listed.from(), ChunkHash::listed(&listed));
        let last = lasts.chunks.remove(&mark);
        let way = last.as_ref();
        let way = way.map_or(Way::Whole, |before| before.way((name, &prints), old));
        let last = match (way, last) {
            (Way::There, Some(last)) => last,
            (Way::Whole, _) | (_, None) => {
                let chunk = drawn.graph.chunk_from(mark);
                let chunk = chunk.ok_or_else(|| lacking(dir))?;
                place(&dir.join(CHUNKS), &name, &chunk)?;
                Last::whole(name, prints)
            }
            (Way::Again, Some(last)) => {
                let bytes = patch((&prints, &last.base), &drawn.graph);
                parted.push((mark, bytes, prints.apart(&last.base)));
                let patches = Vec::new();
                let made = Made {
                    patches,
                    ..last.made
                };
                Last {
                    name,
                    prints,
                    made,
                    ..last
                }
            }
            (Way::Changed, Some(last)) => {
                let bytes = patch((&prints, &last.prints), &drawn.graph);
                parted.push((mark, bytes, prints.apart(&last.prints)));
                Last {
                    name,
                    prints,
                    ..last
                }
            }
        };
        drop(next.chunks.insert(mark, last));
    }
    next.files = lasts.files;
    if !parted.is_empty() {
        let mut bytes = Vec::new();
        for (mark, part, pages) in parted {
            let part = part.ok_or_else(|| lacking(dir))?;
            let [at, len, pages] =
                [bytes.len(), part.len(), pages].map(|size| u64::try_from(size).unwrap_or(0));
            let of = height;
            let patch = Patch { of, at, len, pages };
            if let Some(last) = next.chunks.get_mut(&mark) {
                last.made.patches.push(patch);
            }
            bytes.extend(part);
        }
        let file = patches_of(dir, height);
        oleaph_wal::disk::replace(dir, &file, TEMP_PREFIX, |out| out.write_all(&bytes))?;
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let _none = next.files.insert(height, size);
    }
    next.tidy();
    Ok((next.patches(), next))
}

/// Writes `bytes`, the chunk of the name `hash`, into the directory `dir`,
/// unless it is there. The directory is to be synced after.
///
/// # Errors
///
/// When it cannot be written.
pub(super) fn place(dir: &Path, hash: &ChunkHash, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name(hash));
    if path.try_exists()? {
        return Ok(());
    }
    oleaph_wal::disk::place(dir, &path, TEMP_PREFIX, |file| file.write_all(bytes))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_codec::Reader;
    use oleaph_graph::{Change, Ends, GlobalVertexId, Partitions, Prints, Roots, Vgp};

    use super::{Chunks, Drawn, Lasts, Patches, write};
    use crate::checkpoint::{ChunkHash, Height};

    const VGP: Vgp = Vgp::new(3);

    /// Adds an edge between two vertices of `graph`.
    fn link(graph: &mut Partitions, from: u32, to: u32) {
        let [from, to] = [from, to].map(|node| GlobalVertexId::new(VGP, NodeId::new(node)));
        let edge = Change::AddEdge(Ends::new(from, EdgeLabel::new(0), to));
        let _linked = graph.apply(&edge).unwrap();
    }

    /// A graph of `count` vertices, each with an edge to the next.
    fn grown(count: u32) -> Partitions {
        let mut graph = Partitions::default();
        for _ in 0..count {
            let labels = Vec::new();
            let _added = graph.apply(&Change::AddNode { vgp: VGP, labels }).unwrap();
        }
        (0..count)
            .zip(1..count)
            .for_each(|(from, to)| link(&mut graph, from, to));
        graph
    }

    /// The states of one graph, as a depot keeps them one after another.
    struct Kept<'d> {
        dir: &'d Path,
        graph: Partitions,
        roots: Roots,
        lasts: Lasts,
        count: u64,
    }

    impl<'d> Kept<'d> {
        fn new(dir: &'d Path, graph: Partitions) -> Self {
            fs::create_dir_all(dir.join("chunks")).unwrap();
            Self {
                dir,
                roots: Roots::of(&graph),
                graph,
                lasts: Lasts::default(),
                count: 0,
            }
        }

        /// Keeps it as it is: where its chunks are, and how many bytes were
        /// written.
        fn keep(&mut self) -> (Drawn, Chunks, u64) {
            self.count = self.count.saturating_add(1);
            self.roots.update(&self.graph, [VGP]);
            let drawn = Drawn::of(&self.graph, self.roots.printed(&self.graph));
            let before = self.size_of("chunks");
            let height = Height::new(self.count);
            let lasts = std::mem::take(&mut self.lasts);
            let again = Drawn::of(&self.graph, self.roots.printed(&self.graph));
            let (patches, next) = write((self.dir, height), again, lasts).unwrap();
            self.lasts = next;
            let beside = fs::metadata(super::patches_of(self.dir, height));
            let beside = beside.map_or(0, |file| file.len());
            // What the next goes by is what this one is, and names.
            for (listed, prints) in &drawn.chunks {
                let last = &self.lasts.chunks[&listed.from()];
                assert_eq!(last.name, ChunkHash::listed(listed));
                assert_eq!(&last.prints, prints);
            }
            let named: BTreeSet<_> = patches.files().collect();
            assert!(self.lasts.files.keys().eq(&named));
            // They read back as they were written.
            let mut bytes = Vec::new();
            patches.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Patches::decode(&mut reader).as_ref(), Ok(&patches));
            reader.finish().unwrap();
            let written = self.size_of("chunks").saturating_sub(before);
            let chunks = Chunks::new(self.dir.to_path_buf(), patches);
            (drawn, chunks, written.saturating_add(beside))
        }

        /// How many bytes the files in the directory `within` are.
        fn size_of(&self, within: &str) -> u64 {
            let files = fs::read_dir(self.dir.join(within)).unwrap();
            let files = files.map(|file| file.unwrap().metadata().unwrap());
            files
                .filter(fs::Metadata::is_file)
                .map(|file| file.len())
                .sum()
        }

        /// Removes the files of patches that the last state does not go by, as
        /// a depot that keeps one state does.
        fn sweep(&self, last: &Chunks) {
            let named: Vec<_> = last.patches.files().collect();
            let past = (0..=self.count).map(Height::new);
            for height in past.filter(|height| !named.contains(height)) {
                let _none = fs::remove_file(super::patches_of(self.dir, height));
            }
        }

        /// How many pages are not as they were in `before`.
        fn changed(&self, before: &Drawn) -> u64 {
            let now = Drawn::of(&self.graph, Roots::of(&self.graph).printed(&self.graph));
            let both = now.chunks.iter().zip(&before.chunks);
            let changed = both.map(|((_, prints), (_, then))| prints.apart(then));
            u64::try_from(changed.sum::<usize>()).unwrap()
        }

        fn size(&self) -> u64 {
            let list = Roots::of(&self.graph).chunks(&self.graph).into_iter();
            let chunks = list.map(|listed| self.graph.chunk_from(listed.from()).unwrap());
            chunks
                .map(|chunk| u64::try_from(chunk.len()).unwrap())
                .sum()
        }
    }

    /// Whether `chunks` hold what `drawn` was: how many pages the graph had
    /// beside those of a chunk, the chunk need not tell.
    fn hold(chunks: &Chunks, drawn: &Drawn) -> bool {
        drawn.chunks.iter().all(|(listed, prints)| {
            let held = chunks.held(&ChunkHash::listed(listed)).unwrap();
            held.and_then(|chunk| Prints::of(&chunk)).as_ref() == Some(prints)
        })
    }

    #[test]
    fn a_state_writes_the_pages_that_changed_since_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = Kept::new(dir.path(), grown(60_000));
        let size = kept.size();
        assert!(size > 2 << 20, "more than a chunk: {size}");
        let (first, at_first, whole) = kept.keep();
        assert_eq!(whole, size, "all of it");
        assert_eq!(kept.keep().2, 0, "nothing changed");
        let mut states = vec![(first, at_first)];
        for at in 0..8 {
            link(&mut kept.graph, 7, 100 + at);
            let changed = kept.changed(&states.last().unwrap().0);
            let (drawn, chunks, written) = kept.keep();
            let pages = written.div_euclid(4_096);
            assert_eq!(pages, changed, "those alone");
            assert!(written % 4_096 < 1_024, "and little beside: {written}");
            states.push((drawn, chunks));
        }
        for (drawn, chunks) in &states {
            assert!(hold(chunks, drawn), "each state by itself");
        }
    }

    #[test]
    fn a_chunk_is_whole_again_once_half_of_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = Kept::new(dir.path(), grown(60_000));
        let _first = kept.keep();
        // Each time another part of it.
        let parted = (0..200).map(|at| {
            (0..8).for_each(|other| link(&mut kept.graph, at * 256 + other * 16, at));
            let (drawn, chunks, _) = kept.keep();
            assert!(hold(&chunks, &drawn), "{at}");
            for made in chunks.patches.0.values() {
                let pages: u64 = made.patches.iter().map(|patch| patch.pages).sum();
                assert!(pages <= 128, "{pages}");
            }
            chunks.patches.0.len()
        });
        let parted: Vec<_> = parted.collect();
        let fewer = parted.windows(2).filter(|two| two[1] < two[0]).count();
        assert!(fewer > 0, "{parted:?}");
    }

    #[test]
    fn the_same_pages_over_and_over_are_put_together_beside_their_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = Kept::new(dir.path(), grown(60_000));
        let whole = kept.keep().2;
        let mut longest = 0;
        for at in 0..100 {
            link(&mut kept.graph, 7, 100 + at % 4);
            let (drawn, chunks, written) = kept.keep();
            assert!(written < whole.div_euclid(4), "{written} of {whole}");
            assert!(hold(&chunks, &drawn), "{at}");
            let made = chunks.patches.0.values();
            let most = made.map(|made| made.patches.len()).max();
            longest = longest.max(most.unwrap());
        }
        assert!((2..90).contains(&longest), "{longest} of a chunk");
        assert_eq!(kept.size_of("chunks"), whole, "none whole again");
    }

    #[test]
    fn the_files_of_patches_are_no_larger_than_the_graph() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = Kept::new(dir.path(), grown(60_000));
        let _first = kept.keep();
        let mut most = 0;
        for at in 0..60 {
            // Many pages of one part, and one of another.
            (0..60).for_each(|other| link(&mut kept.graph, other * 150, at));
            link(&mut kept.graph, 59_000, at);
            let (drawn, chunks, written) = kept.keep();
            kept.sweep(&chunks);
            assert!(hold(&chunks, &drawn), "{at}");
            let files: u64 = kept.lasts.files.values().sum();
            let all = kept.size_of(".");
            assert!(
                files <= all && all < files.saturating_add(4_096),
                "{files} of {all}"
            );
            assert!(
                files <= kept.size().saturating_add(written),
                "{files} at {at}"
            );
            most = most.max(files);
        }
        assert!(most > kept.size(), "they may be as large: {most}");
    }

    #[test]
    fn one_that_starts_again_goes_on_as_it_would_have() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = Kept::new(dir.path(), grown(60_000));
        let _first = kept.keep();
        for at in 0..2 {
            link(&mut kept.graph, 7, 9 + at);
            let _kept = kept.keep();
        }
        let (drawn, chunks, _) = kept.keep();
        let ((graph, mut roots), lasts) = chunks.graph(&drawn.list()).unwrap();
        assert_eq!(graph, kept.graph);
        assert_eq!(roots.chunks(&graph), drawn.list());
        assert_eq!(lasts.files, kept.lasts.files);
        assert_eq!(lasts.files.len(), 2);
        assert_eq!(lasts.chunks.len(), kept.lasts.chunks.len());
        for (mark, last) in &lasts.chunks {
            let before = &kept.lasts.chunks[mark];
            assert_eq!((last.name, &last.made), (before.name, &before.made));
            assert_eq!((&last.prints, &last.base), (&before.prints, &before.base));
        }
    }

    #[test]
    fn a_chunk_that_is_gone_or_damaged_is_not_held() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = Kept::new(dir.path(), grown(200));
        let _first = kept.keep();
        link(&mut kept.graph, 7, 9);
        let (drawn, chunks, _) = kept.keep();
        let (name, made) = chunks.patches.0.first_key_value().unwrap();
        assert!(chunks.patches.have(name) && !chunks.patches.have(&made.base));
        assert!(chunks.patches.bases().eq([&made.base]));
        assert!(chunks.patches.files().eq([Height::new(2)]));
        assert_eq!(chunks.held(&ChunkHash::of(b"other")).unwrap(), None);
        let file = super::patches_of(dir.path(), Height::new(2));
        let mut bytes = fs::read(&file).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&file, &bytes).unwrap();
        let damaged = chunks.held(name).unwrap_err();
        assert_eq!(damaged.kind(), std::io::ErrorKind::InvalidData);
        fs::remove_file(&file).unwrap();
        assert_eq!(chunks.held(name).unwrap(), None, "gone");
        let missing = chunks.graph(&drawn.list()).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        let base = dir.path().join("chunks").join(super::name(&made.base));
        fs::remove_file(base).unwrap();
        assert_eq!(chunks.held(name).unwrap(), None, "nor its base");
    }
}
