//! Merkle trees over the partitions: a [`Dense`] tree over each
//! partition's pages, each leaf a page's number and bytes, and a [`Tree`]
//! of their roots, under each partition's number, `u16` big-endian. A
//! partition's root follows from its pages alone, wherever it is held,
//! and a read of it is proved by the pages it reads.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::Invalid;
use oleaph_crypto::merkle::{Branches, Dense, Digest, Tree, Witness};

use crate::answer::Refusal;
use crate::id::Vgp;
use crate::memory::PAGE;
use crate::neighbors::Neighbors;
use crate::neighbors::found::Neighboring;
use crate::partitions::Partitions;
use crate::partitions::seen::Seen;

/// The label of partition `vgp` in the tree of roots: its number,
/// big-endian.
const fn label(vgp: Vgp) -> [u8; 2] {
    vgp.get().to_be_bytes()
}

/// The range of `label` alone.
const fn only(label: &[u8]) -> (Bound<&[u8]>, Bound<&[u8]>) {
    (Bound::Included(label), Bound::Included(label))
}

/// The trees over the partitions a replica keeps, as they change: one
/// [`Dense`] tree over each partition's pages and a [`Tree`] that maps
/// each partition held to that tree's root.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// The graph as the trees last saw it.
    seen: Seen,
    partitions: BTreeMap<Vgp, Dense>,
    tree: Tree,
}

impl Roots {
    /// The trees of `graph`.
    #[must_use]
    pub fn of(graph: &Partitions) -> Self {
        let mut trees = Self::default();
        trees.update(graph, graph.held());
        trees
    }

    /// The root of the tree of roots, which names every page of every
    /// partition held.
    #[must_use]
    pub fn root(&self) -> Digest {
        self.tree.root()
    }

    /// Brings the trees of `partitions` up to date with `graph`: each
    /// page of them that changed, and their count of pages.
    pub fn update(&mut self, graph: &Partitions, partitions: impl IntoIterator<Item = Vgp>) {
        let mut batch = self.tree.batch();
        for vgp in partitions {
            let mut pages = Vec::new();
            let count = self.seen.changes(graph, vgp, |page, bytes| {
                pages.push((page, Dense::leaf(page, bytes)));
            });
            self.seen.catch_up(graph, vgp);
            if let Some(count) = count {
                let tree = self.partitions.entry(vgp).or_default();
                tree.update(count, pages);
                let _old = batch.insert(&label(vgp), tree.root());
            } else {
                let _gone = self.partitions.remove(&vgp);
                let _old = batch.remove(&label(vgp));
            }
        }
    }

    /// What shows a read of `neighbors` in `graph`: the root of its
    /// partition's tree, or its absence, and each page the read reads
    /// with the hashes beside them.
    #[must_use]
    pub fn prove(&self, graph: &Partitions, neighbors: &Neighbors) -> Paged {
        let vgp = neighbors.vgp();
        let witness = self.tree.witness(only(&label(vgp)));
        let shown = neighbors
            .trace(graph)
            .zip(self.partitions.get(&vgp))
            .map(|(traced, tree)| {
                let pages: BTreeMap<u32, Vec<u8>> = traced
                    .pages()
                    .map(|(page, bytes)| (page, bytes.to_vec()))
                    .collect();
                let numbers: BTreeSet<u32> = pages.keys().copied().collect();
                Read {
                    count: tree.count(),
                    branches: tree.prove(&numbers),
                    pages,
                }
            });
        Paged { witness, shown }
    }
}

/// The pages of a partition a read reads, with what shows them in its
/// tree.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    /// How many pages the partition has.
    count: u32,
    /// The pages, by number.
    pages: BTreeMap<u32, Vec<u8>>,
    /// The hashes beside them in the partition's tree.
    branches: Branches,
}

/// Why a [`Paged`] does not show a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unpaged {
    /// A witness or the hashes beside the pages do not check against the
    /// root.
    #[error("{0}")]
    Witness(Invalid),
    /// The pages are not those of the partition, or are not all the read
    /// reads.
    #[error("the pages do not show the read")]
    Pages,
}

/// What a proof of a read of the graph shows: the root of the read's
/// partition's tree, or its absence, in the tree of roots, and the pages
/// the read reads, unless the partition is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paged {
    witness: Witness,
    shown: Option<Read>,
}

impl Paged {
    /// What a read of `neighbors` found, run again on the pages this
    /// shows, after checking them against `graph`, the root of the tree
    /// of roots.
    ///
    /// # Errors
    ///
    /// [`Unpaged`] when this is not of a tree with that root, or does
    /// not show the root of the partition's tree or its absence, or every
    /// page the read reads.
    pub fn neighbors(&self, graph: Digest, neighbors: &Neighbors) -> Result<Neighboring, Unpaged> {
        let vgp = neighbors.vgp();
        let labelled = label(vgp);
        let shown = self
            .witness
            .verify(graph, only(&labelled))
            .map_err(Unpaged::Witness)?;
        let (root, Some(pages)) = (shown.as_slice(), &self.shown) else {
            return match shown.as_slice() {
                [] => Ok(Err(Refusal::Unheld(vgp))),
                [_, ..] => Err(Unpaged::Pages),
            };
        };
        let [(_, root)] = root else {
            return Err(Unpaged::Pages);
        };
        let leaves = pages
            .pages
            .iter()
            .map(|(&page, bytes)| (page, Dense::leaf(page, bytes)))
            .collect();
        pages
            .branches
            .verify(*root, pages.count, &leaves)
            .map_err(Unpaged::Witness)?;
        let read = pages
            .pages
            .iter()
            .map(|(&page, bytes)| {
                let bytes: [u8; PAGE] = bytes.as_slice().try_into().map_err(|_| Unpaged::Pages)?;
                Ok((page, bytes))
            })
            .collect::<Result<Vec<_>, Unpaged>>()?;
        neighbors
            .read_shown(pages.count, read)
            .map_err(|_| Unpaged::Pages)
    }

    /// Writes the witness, then `0` for no pages, or `1`, the count of
    /// pages of the partition, `u32`, the count of pages shown, `u32`,
    /// each page's number, `u32`, and bytes, length prefixed, and the
    /// hashes beside them.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more than `u32::MAX` pages.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.witness.encode(out)?;
        let Some(pages) = &self.shown else {
            return out.write_all(&[0]);
        };
        out.write_all(&[1])?;
        out.write_all(&pages.count.to_le_bytes())?;
        let shown = u32::try_from(pages.pages.len()).map_err(io::Error::other)?;
        out.write_all(&shown.to_le_bytes())?;
        pages.pages.iter().try_for_each(|(page, bytes)| {
            out.write_all(&page.to_le_bytes())?;
            put_bytes(out, bytes)
        })?;
        pages.branches.encode(out)
    }

    /// Reads what [`Paged::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or a tag is unknown.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let witness = Witness::decode(reader)?;
        let shown = match reader.read::<u8>()? {
            0 => None,
            1 => {
                let count = reader.read::<u32>()?;
                let mut pages = BTreeMap::new();
                for _ in 0..reader.read::<u32>()? {
                    let page = reader.read::<u32>()?;
                    let _old = pages.insert(page, reader.bytes()?.to_vec());
                }
                let branches = Branches::decode(reader)?;
                Some(Read {
                    count,
                    pages,
                    branches,
                })
            }
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { witness, shown })
    }

    /// How many pages it shows.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn shown(&self) -> usize {
        self.shown.as_ref().map_or(0, |pages| pages.pages.len())
    }

    #[cfg(any(test, feature = "testing"))]
    /// It, with the page it shows `at` in order taken away.
    #[must_use]
    pub fn without(&self, at: usize) -> Self {
        let mut fewer = self.clone();
        if let Some(pages) = &mut fewer.shown {
            let page = pages.pages.keys().nth(at).copied();
            let _gone = page.and_then(|page| pages.pages.remove(&page));
        }
        fewer
    }

    #[cfg(any(test, feature = "testing"))]
    /// It, with a bit of the page it shows `at` in order changed.
    #[must_use]
    pub fn changed(&self, at: usize) -> Self {
        let mut changed = self.clone();
        let byte = changed
            .shown
            .as_mut()
            .and_then(|pages| pages.pages.values_mut().nth(at))
            .and_then(|bytes| bytes.first_mut());
        if let Some(byte) = byte {
            *byte ^= 1;
        }
        changed
    }

    #[cfg(any(test, feature = "testing"))]
    /// It, with the pages `other` shows.
    #[must_use]
    pub fn with_pages_of(&self, other: &Self) -> Self {
        Self {
            witness: self.witness.clone(),
            shown: other.shown.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel};

    use crate::change::Change;
    use crate::id::GlobalVertexId;
    use crate::partitions::Applied;

    use super::*;

    /// Adds a vertex to partition `vgp`.
    fn add(graph: &mut Partitions, vgp: u16) -> GlobalVertexId {
        let added = graph.apply(&Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        });
        let Ok(Applied::Added(vertex)) = added else {
            panic!("not added: {added:?}");
        };
        vertex
    }

    /// The root `trees` keeps of partition `vgp`'s tree.
    fn root_of(trees: &Roots, vgp: u16) -> Option<Digest> {
        trees.partitions.get(&Vgp::new(vgp)).map(Dense::root)
    }

    #[test]
    fn trees_kept_up_to_date_are_the_trees_made_afresh() {
        let mut graph = Partitions::default();
        let mut trees = Roots::of(&graph);
        for vgp in [3, 3, 9, 3] {
            let _vertex = add(&mut graph, vgp);
            trees.update(&graph, [Vgp::new(vgp)]);
            let afresh = Roots::of(&graph);
            assert_eq!(trees.root(), afresh.root(), "after {vgp}");
            assert_eq!(root_of(&trees, vgp), root_of(&afresh, vgp), "{vgp}");
        }
        let _released = graph.release(Vgp::new(9));
        trees.update(&graph, [Vgp::new(9)]);
        assert_eq!(trees.root(), Roots::of(&graph).root(), "let go");
        assert_eq!(root_of(&trees, 9), None, "no tree");
    }

    #[test]
    fn a_partition_s_root_is_its_pages_alone_wherever_it_is_held() {
        let (mut alone, mut beside) = (Partitions::default(), Partitions::default());
        let _one = add(&mut alone, 3);
        let _same = add(&mut beside, 3);
        let _other = add(&mut beside, 7);
        let (alone, beside) = (Roots::of(&alone), Roots::of(&beside));
        assert!(root_of(&alone, 3).is_some(), "held");
        assert_eq!(root_of(&alone, 3), root_of(&beside, 3), "the same root");
        assert_ne!(alone.root(), beside.root(), "though the shards differ");
    }

    #[test]
    fn a_read_is_shown_by_its_pages_and_by_no_others() {
        let mut graph = Partitions::default();
        let vertex = add(&mut graph, 3);
        let trees = Roots::of(&graph);
        let read = Neighbors::new(vertex, EdgeLabel::new(0), Direction::Outgoing);
        let paged = trees.prove(&graph, &read);
        let mut bytes = Vec::new();
        paged.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Paged::decode(&mut reader).unwrap(), paged, "round trip");
        reader.finish().unwrap();
        assert_eq!(
            paged.neighbors(trees.root(), &read),
            Ok(read.read(&graph)),
            "as read"
        );
        let read_from = &paged.shown.as_ref().unwrap().pages;
        assert!(!read_from.is_empty(), "it reads some page");
        assert_eq!(paged.shown(), read_from.len(), "each counted");
        for at in 0..paged.shown() {
            assert_eq!(paged.without(at).shown() + 1, paged.shown(), "one fewer");
            assert_ne!(paged.changed(at), paged, "changed {at}");
            assert_eq!(paged.changed(at).changed(at), paged, "and back {at}");
            for forged in [paged.without(at), paged.changed(at)] {
                assert!(forged.neighbors(trees.root(), &read).is_err(), "{at}");
            }
        }
    }
}
