//! What each chunk of the partitions holds, told by the trees over their
//! pages: a chunk is a whole subtree of [`CHUNK_PAGES`] leaves, so its hash
//! is there already, and a page that changes costs the hashes above it alone.

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Dense, Digest};

use crate::partitions::chunks::{CHUNK_PAGES, Keeping, Mark, Pages};
use crate::partitions::sheet::Sheet;

/// The context of a chunk's digest.
const CHUNK: &str = "oleaph 2026-12 graph chunk of a tree";

/// How far above the pages the subtree of a chunk is.
const HEIGHT: usize = 8;

const _: () = assert!(CHUNK_PAGES == 1 << HEIGHT, "a chunk is a subtree");

/// The digest of the chunk that begins `from`, whose subtree has the hash
/// `subtree`.
fn digest(from: Mark, subtree: Digest) -> Digest {
    let mut told = Vec::with_capacity(41);
    from.encode(&mut told);
    told.extend_from_slice(subtree.as_bytes());
    Digest::new(blake3::derive_key(CHUNK, &told))
}

/// The hash of each page of a chunk, to tell which of them another has not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prints {
    from: Mark,
    leaves: Vec<Digest>,
}

impl Prints {
    /// Those of the pages `chunk` holds: `None` for one that does not read.
    #[must_use]
    pub fn of(chunk: &[u8]) -> Option<Self> {
        Pages::read(chunk).ok().map(|pages| Self::over(&pages))
    }

    /// As [`Self::of`], of a chunk that was read.
    fn over(pages: &Pages<'_>) -> Self {
        let leaves = pages.each().map(|(page, bytes)| Dense::leaf(page, bytes));
        Self {
            from: pages.from(),
            leaves: leaves.collect(),
        }
    }

    /// Those of the chunk that begins `from`, of the memory whose tree is
    /// `tree`.
    pub(super) fn within(from: Mark, tree: &Dense) -> Self {
        let first = usize::try_from(from.page()).unwrap_or(usize::MAX);
        let leaves = tree.leaves().iter().skip(first).take(1 << HEIGHT);
        Self {
            from,
            leaves: leaves.copied().collect(),
        }
    }

    /// Where the chunk begins.
    #[must_use]
    pub const fn from(&self) -> Mark {
        self.from
    }

    /// The name of the chunk, as [`Listed::name`] tells it: `None` for one of
    /// no pages, or of more than a chunk has.
    #[must_use]
    pub fn name(&self) -> Option<Digest> {
        let subtree = Dense::subtree(HEIGHT, self.leaves.iter().copied());
        subtree.map(|subtree| digest(self.from, subtree))
    }

    /// How many pages the chunk has.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.leaves.len()
    }

    /// How many of the pages are not those of `base`.
    #[must_use]
    pub fn apart(&self, base: &Self) -> usize {
        self.places(base).count()
    }

    /// The pages that are not those of `base`, by their place in the chunk.
    pub(super) fn places(&self, base: &Self) -> impl Iterator<Item = u32> {
        let places = (0_u32..).zip(&self.leaves).zip(0_usize..);
        let apart = places.filter(|((_, leaf), at)| base.leaves.get(*at) != Some(leaf));
        apart.map(|((place, _), _)| place)
    }
}

/// A chunk of a graph's pages, by what it is to hold: whoever knows this
/// knows from it whether a chunk is the one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed {
    from: Mark,
    /// How many pages its memory has. The digest does not tell that, so that
    /// a memory that grew keeps those of its other chunks.
    pages: u32,
    /// Whether its partition is held, or on its way in.
    keeping: Keeping,
    digest: Digest,
}

impl Listed {
    /// Each chunk of `sheet`, whose tree is `tree`, in order.
    pub(super) fn each(
        (sheet, keeping): (Sheet, Keeping),
        tree: &Dense,
    ) -> impl Iterator<Item = Self> {
        let pages = tree.count();
        let starts = (0..pages).step_by(1 << HEIGHT);
        let subtrees = starts.zip(tree.subtrees(HEIGHT));
        subtrees.map(move |(first, subtree)| {
            let from = Mark::new(sheet, first);
            Self {
                from,
                pages,
                keeping,
                digest: digest(from, subtree),
            }
        })
    }

    /// Where it begins, as [`Partitions::chunk_from`] cuts it.
    ///
    /// [`Partitions::chunk_from`]: crate::Partitions::chunk_from
    #[must_use]
    pub const fn from(&self) -> Mark {
        self.from
    }

    /// How many pages its memory has.
    pub(super) const fn pages(&self) -> u32 {
        self.pages
    }

    /// Whether its partition is held, or on its way in.
    pub(super) const fn keeping(&self) -> Keeping {
        self.keeping
    }

    /// What names the pages it is to hold, and where: whatever else their
    /// memory has.
    #[must_use]
    pub const fn name(&self) -> Digest {
        self.digest
    }

    /// The name of what `chunk` holds, as [`Self::name`] tells it: `None` for
    /// one that does not read.
    #[must_use]
    pub fn named(chunk: &[u8]) -> Option<Digest> {
        Prints::of(chunk).and_then(|prints| prints.name())
    }

    /// Whether `other` holds the same pages, though its memory may have
    /// others besides.
    pub(super) fn alike(&self, other: &Self) -> bool {
        (self.from, self.digest) == (other.from, other.digest)
    }

    /// Whether `chunk` holds the pages it is to hold. How many pages their
    /// memory has the chunk may tell otherwise: it did when it was cut.
    #[must_use]
    pub fn is(&self, chunk: &[u8]) -> bool {
        Self::named(chunk) == Some(self.digest)
    }

    /// As [`Self::is`], of a chunk that was read.
    pub(super) fn is_of(&self, pages: &Pages<'_>) -> bool {
        Prints::over(pages).name() == Some(self.digest)
    }

    /// Appends `vgp u32 | layer u8 | page u32 | pages u32 | keeping u8 | digest [32]`,
    /// `keeping` 0 for held and 1 for on its way in.
    pub fn encode(&self, out: &mut Vec<u8>) {
        self.from.encode(out);
        out.extend_from_slice(&self.pages.to_le_bytes());
        out.push(match self.keeping {
            Keeping::Held => 0,
            Keeping::Arriving => 1,
        });
        out.extend_from_slice(self.digest.as_bytes());
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            from: Mark::decode(reader)?,
            pages: reader.read()?,
            keeping: match reader.read::<u8>()? {
                0 => Keeping::Held,
                1 => Keeping::Arriving,
                other => return Err(DecodeError::Tag(other)),
            },
            digest: Digest::new(reader.read()?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::Change;
    use crate::id::{Tract, Vgp};
    use crate::partitions::sheet::Layer;
    use crate::partitions::{Applied, Partitions};
    use crate::roots::Roots;

    /// Adds `count` vertices to partition `vgp`.
    fn add(graph: &mut Partitions, vgp: u32, count: u32) {
        for _ in 0..count {
            let labels = Vec::new();
            let vgp = Vgp::new(vgp);
            let added = graph.apply(&Change::AddNode { vgp, labels });
            assert!(matches!(added, Ok(Applied::Added(_))), "{added:?}");
        }
    }

    /// Each chunk of `graph`, in order.
    fn cut(graph: &Partitions) -> Vec<Vec<u8>> {
        let mut mark = None;
        let next = || {
            let (chunk, last) = graph.chunk_after(mark)?;
            mark = Some(last);
            Some(chunk)
        };
        std::iter::from_fn(next).collect()
    }

    /// Whether `list` is of the chunks of `graph`, one by one.
    fn lists(list: &[Listed], graph: &Partitions) -> bool {
        let chunks = cut(graph);
        chunks.len() == list.len()
            && list.iter().zip(&chunks).all(|(listed, chunk)| {
                listed.is(chunk) && graph.chunk_from(listed.from()).as_ref() == Some(chunk)
            })
    }

    #[test]
    fn the_trees_list_each_chunk() {
        let mut graph = Partitions::default();
        graph.cover(Vec::new());
        // More than a chunk of pages, and less.
        add(&mut graph, 3, 150_000);
        add(&mut graph, 5, 1);
        let mut trees = Roots::of(&graph);
        let (root, first) = (trees.root(), trees.chunks(&graph));
        assert!(lists(&first, &graph), "held");
        assert!(first.len() > 2, "more than one of the first: {first:?}");

        let mut other = Partitions::default();
        other.cover(Vec::new());
        add(&mut other, 4, 1);
        assert_eq!(graph.stage(&cut(&other)[0]), Ok(Tract::of(Vgp::new(4))));
        let coming = trees.chunks(&graph);
        assert!(lists(&coming, &graph), "on its way in, between them");
        let kept: Vec<_> = coming.iter().rev().take(3).map(Listed::keeping).collect();
        assert_eq!(kept, [Keeping::Held, Keeping::Arriving, Keeping::Held]);
        assert_eq!(trees.root(), root, "which no root names");
        add(&mut other, 4, 1);
        assert_eq!(graph.stage(&cut(&other)[0]), Ok(Tract::of(Vgp::new(4))));
        let newer = trees.chunks(&graph);
        assert!(lists(&newer, &graph), "as it was staged last");
        assert_ne!(newer, coming);
        graph.turn_back();
        assert_eq!(trees.chunks(&graph), first, "turned back");

        add(&mut graph, 3, 10_000);
        trees.update(&graph, [Vgp::new(3)]);
        let changed = trees.chunks(&graph);
        assert!(lists(&changed, &graph), "after a change");
        let grew = changed[0].pages() > first[0].pages();
        let same = first.iter().zip(&changed).filter(|(a, b)| a.alike(b));
        assert!(
            grew && same.count() > 0,
            "though it grew, some are the same"
        );
        assert_ne!(changed, first);
    }

    #[test]
    fn a_listed_chunk_is_no_other() {
        let mut graph = Partitions::default();
        add(&mut graph, 3, 60_000);
        let chunk = graph.chunk_after(None).unwrap().0;
        let listed = Roots::of(&graph).chunks(&graph)[0];
        assert!(listed.is(&chunk));
        // Its partition, which of its memories, and what is on its pages.
        for (at, byte) in [
            (0, 4),
            (4, 9),
            (8, 1),
            (21, chunk[21] ^ 1),
            (9_000, chunk[9_000] ^ 1),
        ] {
            let mut forged = chunk.clone();
            forged[at] = byte;
            assert!(!listed.is(&forged), "at {at}");
        }
        // How many pages its memory has now, it need not tell.
        let mut grown = chunk.clone();
        grown[10] = 9;
        assert!(listed.is(&grown), "cut when it had others");
        // Fewer pages than it is cut into, and those from another on.
        let mut short = chunk.clone();
        short[17..21].copy_from_slice(&1_u32.to_le_bytes());
        short.truncate(21 + 4096);
        assert!(!listed.is(&short), "short");
        short[13..17].copy_from_slice(&1_u32.to_le_bytes());
        assert!(!listed.is(&short), "within");
        assert!(!listed.is(&chunk[1..]), "none");
    }

    #[test]
    fn a_listed_chunk_is_read_as_it_was_written() {
        for keeping in [Keeping::Held, Keeping::Arriving] {
            let listed = Listed {
                from: Mark::new(Sheet::new(Tract::of(Vgp::new(70_000)), Layer::Own), 256),
                pages: 512,
                keeping,
                digest: Digest::of(b"it"),
            };
            let mut bytes = Vec::new();
            listed.encode(&mut bytes);
            let mut reader = Reader::new(&bytes);
            assert_eq!(Listed::decode(&mut reader), Ok(listed));
            reader.finish().unwrap();
            bytes[17] = 2;
            let forged = Listed::decode(&mut Reader::new(&bytes));
            assert_eq!(forged, Err(DecodeError::Tag(2)));
        }
    }
}
