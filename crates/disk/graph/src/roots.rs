//! Merkle trees over the partitions: a [`Dense`] tree over each
//! partition's pages, each leaf a page's number and bytes, and a [`Tree`]
//! of their roots, under each partition's number, `u32` big-endian. A
//! partition's root follows from its pages alone, wherever it is held,
//! and a read of it is proved by the pages it reads.

mod chunks;
mod grove;
mod renewal;
mod seen;
mod shown;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::ops::Bound;

use lara_graph::NodeId;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::Invalid;
use oleaph_crypto::merkle::{Branches, Dense, Digest, Tree, Witness};

use crate::found::Finding;
use crate::id::{Vgp, number};
use crate::partitions::Partitions;
use crate::partitions::chunks::Keeping;
use crate::partitions::memory::PAGE;
use crate::read::GraphRead;
use crate::refusal::Refusal;
pub use crate::roots::chunks::Listed;
use crate::roots::grove::Grove;
pub use crate::roots::renewal::{Renewal, Unrenewed};

/// The label of partition `vgp` in the tree of roots: its number,
/// big-endian.
const fn label(vgp: Vgp) -> [u8; 4] {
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
    /// The trees of the partitions held, as they were last brought up to
    /// date.
    held: Grove,
    tree: Tree,
    /// Those of the partitions on their way in, which no root names: see
    /// [`Roots::chunks`].
    arriving: Grove,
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
            let pages = graph.graph(vgp).and_then(|_| graph.memory(vgp));
            let _old = match self.held.update(vgp, pages) {
                Some(root) => batch.insert(&label(vgp), root),
                None => batch.remove(&label(vgp)),
            };
        }
    }

    /// Each chunk that [`Partitions::chunk_after`] cuts `graph` into, in
    /// order, by what it holds. The trees are to be up to date with each
    /// partition held; it brings those of the partitions on their way in up
    /// to date itself.
    ///
    /// It reads no page that did not change since the trees saw it.
    #[must_use]
    pub fn chunks(&mut self, graph: &Partitions) -> Vec<Listed> {
        let coming: BTreeSet<Vgp> = graph.arrivals().map(|(vgp, _)| vgp).collect();
        self.arriving.retain(|vgp| coming.contains(&vgp));
        for (vgp, pages) in graph.arrivals() {
            let _root = self.arriving.update(vgp, Some(pages));
        }
        let held = self.held.iter().map(|tree| (tree, Keeping::Held));
        let arriving = self.arriving.iter().map(|tree| (tree, Keeping::Arriving));
        let trees = held.chain(arriving);
        let listed = trees.flat_map(|((vgp, tree), keeping)| Listed::each((vgp, keeping), tree));
        let mut chunks: Vec<_> = listed.collect();
        chunks.sort_unstable_by_key(Listed::from);
        chunks
    }

    /// What shows `read` in `graph`: the root of its
    /// partition's tree, or its absence, and each page the read reads
    /// with the hashes beside them.
    #[must_use]
    pub fn prove(&self, graph: &Partitions, read: &GraphRead) -> Paged {
        let vgp = read.vgp();
        let witness = self.tree.witness(only(&label(vgp)));
        let shown = shown::trace(read, graph)
            .zip(self.held.get(vgp))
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
                    ghost: traced.ghost(),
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
    /// The node that stands in the partition for the vertex of another that
    /// the read names, if one does: the pages show whether it is.
    ghost: Option<NodeId>,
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
    /// What `read` found, run again on the pages this
    /// shows, after checking them against `graph`, the root of the tree
    /// of roots.
    ///
    /// # Errors
    ///
    /// [`Unpaged`] when this is not of a tree with that root, or does
    /// not show the root of the partition's tree or its absence, or every
    /// page the read reads.
    pub fn read(&self, graph: Digest, read: &GraphRead) -> Result<Finding, Unpaged> {
        let vgp = read.vgp();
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
        let held = pages
            .pages
            .iter()
            .map(|(&page, bytes)| {
                let bytes: [u8; PAGE] = bytes.as_slice().try_into().map_err(|_| Unpaged::Pages)?;
                Ok((page, bytes))
            })
            .collect::<Result<Vec<_>, Unpaged>>()?;
        shown::read_shown(read, pages.count, held, pages.ghost).map_err(|_| Unpaged::Pages)
    }

    /// Writes the witness, then `0` for no pages, or `1`, the count of
    /// pages of the partition, `u32`, the count of pages shown, `u32`,
    /// each page's number, `u32`, and bytes, length prefixed, the
    /// hashes beside them, and `0` for no ghost, or `1` and its node, `u32`.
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
        pages.branches.encode(out)?;
        let Some(ghost) = pages.ghost else {
            return out.write_all(&[0]);
        };
        out.write_all(&[1])?;
        out.write_all(&number(ghost).to_le_bytes())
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
                let ghost = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(NodeId::new(reader.read::<u32>()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                Some(Read {
                    count,
                    pages,
                    branches,
                    ghost,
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
    use crate::found::Found;
    use crate::id::{Ends, GlobalVertexId};
    use crate::partitions::Applied;
    use crate::read::Neighbors;

    use super::*;

    /// Adds a vertex to partition `vgp`.
    fn add(graph: &mut Partitions, vgp: u32) -> GlobalVertexId {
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
    fn root_of(trees: &Roots, vgp: u32) -> Option<Digest> {
        trees.held.get(Vgp::new(vgp)).map(Dense::root)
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
        let read = GraphRead::Neighbors(Neighbors::new(
            vertex,
            EdgeLabel::new(0),
            Direction::Outgoing,
        ));
        let paged = trees.prove(&graph, &read);
        let mut bytes = Vec::new();
        paged.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Paged::decode(&mut reader).unwrap(), paged, "round trip");
        reader.finish().unwrap();
        assert_eq!(
            paged.read(trees.root(), &read),
            Ok(graph.read(&read)),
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
                assert!(forged.read(trees.root(), &read).is_err(), "{at}");
            }
        }
    }

    #[test]
    fn a_read_of_the_edges_to_another_partition_is_shown_with_its_ghost() {
        let mut graph = Partitions::default();
        let [from, to, other] = [3, 7, 7].map(|vgp| add(&mut graph, vgp));
        let label = EdgeLabel::new(0);
        for end in [to, other, to] {
            let linked = graph.apply(&Change::AddEdge(Ends::new(from, label, end)));
            assert_eq!(linked, Ok(Applied::Linked), "{end:?}");
        }
        let trees = Roots::of(&graph);
        let read = GraphRead::Between(Ends::new(from, label, to));
        let paged = trees.prove(&graph, &read);
        let mut bytes = Vec::new();
        paged.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        let sent = Paged::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(sent, paged, "round trip");
        let found = Ok(Found::Between(vec![None; 2]));
        assert_eq!(sent.read(trees.root(), &read), Ok(found), "both edges");
        // The other vertex's ghost in place of this one's.
        let another = trees.prove(&graph, &GraphRead::Between(Ends::new(from, label, other)));
        let forged = another.read(trees.root(), &read);
        assert_eq!(forged, Err(Unpaged::Pages), "not its ghost");
    }
}
