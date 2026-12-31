//! Merkle trees over the partitions: a [`Dense`] tree over the pages of each
//! tract's graph, each leaf a page's number and bytes, and a [`Tree`] of their
//! roots, under the numbers of each tract's first and last partition, `u32`
//! big-endian, and which of its memories it is, a byte ([`Layer`]). A tract's
//! root follows from its pages alone, wherever it is held, and a read of it is
//! proved by the pages it reads.

mod chunks;
mod grove;
mod patch;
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
use crate::id::{Tract, Vgp, number};
use crate::partitions::Partitions;
use crate::partitions::chunks::Keeping;
use crate::partitions::memory::PAGE;
use crate::partitions::sheet::{Layer, Sheet};
use crate::read::GraphRead;
use crate::refusal::Refusal;
pub use crate::roots::chunks::{Listed, Prints};
use crate::roots::grove::Grove;
pub use crate::roots::patch::{patch, patched};
pub use crate::roots::renewal::{Renewal, Unrenewed};

/// The label of `sheet` in the tree of roots: the numbers of its tract's
/// first and last partition, big-endian, and which of the tract's memories it
/// is. They go as the tracts do, as no two have a partition in common.
fn label(sheet: Sheet) -> [u8; Sheet::LEN] {
    let tract = sheet.tract();
    labelled(tract.first(), tract.last(), sheet.layer().number())
}

/// As [`label`], of its parts.
fn labelled(first: Vgp, last: Vgp, layer: u8) -> [u8; Sheet::LEN] {
    let mut label = [layer; Sheet::LEN];
    let vgps = [first, last].map(|vgp| vgp.get().to_be_bytes());
    for (to, from) in label.iter_mut().zip(vgps.as_flattened()) {
        *to = *from;
    }
    label
}

/// The sheet whose label is `label`.
fn sheet_of(label: &[u8]) -> Option<Sheet> {
    let (&[first, last], &[number]) = label.as_chunks::<4>() else {
        return None;
    };
    let [first, last] = [first, last].map(|vgp| Vgp::new(u32::from_be_bytes(vgp)));
    let mut layers = Layer::ALL.into_iter();
    let layer = layers.find(|layer| layer.number() == number)?;
    Some(Sheet::new(Tract::new(first, last)?, layer))
}

/// The labels, the first and the last, between which that of the tract that
/// `vgp` is in lies, when no other begins between `from` and it.
fn labels(from: Vgp, vgp: Vgp) -> [[u8; Sheet::LEN]; 2] {
    [
        labelled(from, Vgp::FIRST, 0),
        labelled(vgp, Vgp::new(u32::MAX), u8::MAX),
    ]
}

/// The range from `first` to `last`.
const fn between([first, last]: &[[u8; Sheet::LEN]; 2]) -> (Bound<&[u8]>, Bound<&[u8]>) {
    (Bound::Included(first), Bound::Included(last))
}

/// The trees over the partitions a replica keeps, as they change: one
/// [`Dense`] tree over the pages of each tract's graph and a [`Tree`] that maps
/// each tract held to that tree's root.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// The trees of the tracts held, as they were last brought up to
    /// date.
    held: Grove,
    tree: Tree,
    /// Those of the tracts on their way in, which no root names: see
    /// [`Roots::chunks`].
    arriving: Grove,
}

impl Roots {
    /// The trees of `graph`.
    #[must_use]
    pub fn of(graph: &Partitions) -> Self {
        let mut trees = Self::default();
        trees.update(graph, []);
        trees
    }

    /// The root of the tree of roots, which names every page of every
    /// partition held.
    #[must_use]
    pub fn root(&self) -> Digest {
        self.tree.root()
    }

    /// Brings the trees up to date with `graph`, of which `partitions` changed:
    /// each page of theirs that did, and their count of pages. Tracts that
    /// came, went or were cut it finds itself.
    pub fn update(&mut self, graph: &Partitions, partitions: impl IntoIterator<Item = Vgp>) {
        let changed: BTreeSet<Tract> = partitions
            .into_iter()
            .filter_map(|vgp| graph.tract(vgp))
            .collect();
        let held: BTreeMap<Sheet, _> = graph.sheets().collect();
        let mut batch = self.tree.batch();
        for (&sheet, &pages) in &held {
            let is_new = self.held.get(sheet).is_none();
            // One that was cut from another has the hashes of all but what
            // changed since.
            let from = is_new.then(|| self.held.nearest(pages, |gone| !held.contains_key(&gone)));
            if let Some(from) = from.flatten() {
                self.held.rename(from, sheet);
                let _old = batch.remove(&label(from));
            }
            if (is_new || changed.contains(&sheet.tract()))
                && let Some(root) = self.held.update(sheet, Some(pages))
            {
                let _old = batch.insert(&label(sheet), root);
            }
        }
        let gone = self.held.iter().map(|(sheet, _)| sheet);
        let gone: Vec<Sheet> = gone.filter(|sheet| !held.contains_key(sheet)).collect();
        for sheet in gone {
            let _none = self.held.update(sheet, None);
            let _old = batch.remove(&label(sheet));
        }
    }

    /// Each chunk that [`Partitions::chunk_after`] cuts `graph` into, in
    /// order, by what it holds. The trees are to be up to date with each
    /// tract held; it brings those of the tracts on their way in up to date
    /// itself.
    ///
    /// It reads no page that did not change since the trees saw it.
    #[must_use]
    pub fn chunks(&mut self, graph: &Partitions) -> Vec<Listed> {
        let coming: BTreeSet<Sheet> = graph.arrivals().map(|(sheet, _)| sheet).collect();
        self.arriving.retain(|sheet| coming.contains(&sheet));
        for (sheet, pages) in graph.arrivals() {
            let _root = self.arriving.update(sheet, Some(pages));
        }
        let held = self.held.iter().map(|tree| (tree, Keeping::Held));
        let arriving = self.arriving.iter().map(|tree| (tree, Keeping::Arriving));
        let trees = held.chain(arriving);
        let listed =
            trees.flat_map(|((sheet, tree), keeping)| Listed::each((sheet, keeping), tree));
        let mut chunks: Vec<_> = listed.collect();
        chunks.sort_unstable_by_key(Listed::from);
        chunks
    }

    /// As [`Self::chunks`], with the hash of each page.
    #[must_use]
    pub fn printed(&mut self, graph: &Partitions) -> Vec<(Listed, Prints)> {
        let chunks = self.chunks(graph).into_iter();
        chunks
            .filter_map(|listed| Some((listed, self.prints(&listed)?)))
            .collect()
    }

    /// The prints of the chunk `listed`, which [`Self::chunks`] listed last:
    /// `None` for one that it did not.
    fn prints(&self, listed: &Listed) -> Option<Prints> {
        let from = listed.from();
        let trees = match listed.keeping() {
            Keeping::Held => &self.held,
            Keeping::Arriving => &self.arriving,
        };
        trees
            .get(from.sheet())
            .map(|tree| Prints::within(from, tree))
    }

    /// What shows `read` in `graph`: the root of its tract's tree, or that no
    /// tract has its partition, and each page the read reads with the hashes
    /// beside them. No page shows a read of a tract whose graph is written
    /// afresh ([`Partitions::write`]), nor one of a vertex that is not there.
    #[must_use]
    pub fn prove(&self, graph: &Partitions, read: &GraphRead) -> Paged {
        let vgp = read.vgp();
        let before = graph.held().take_while(|tract| tract.first() <= vgp);
        let from = before.last().map_or(Vgp::FIRST, Tract::first);
        let witness = self.tree.witness(between(&labels(from, vgp)));
        let own = graph.tract(vgp);
        let own = own.filter(|tract| self.held.get(Sheet::new(*tract, Layer::Whole)).is_none());
        let shown = own
            .and_then(|tract| self.held.get(Sheet::new(tract, Layer::Own)))
            .zip(shown::trace(read, graph))
            .map(|(tree, traced)| {
                let pages: BTreeMap<u32, Vec<u8>> = traced
                    .pages()
                    .map(|(page, bytes)| (page, bytes.to_vec()))
                    .collect();
                let numbers: BTreeSet<u32> = pages.keys().copied().collect();
                Read {
                    count: tree.count(),
                    branches: tree.prove(&numbers),
                    pages,
                    nodes: traced.nodes(),
                }
            });
        Paged {
            from,
            witness,
            shown,
        }
    }
}

/// The nodes that a read's vertices are, or are stood for by: the one whose
/// edges it reads, and the one at their other end, if it names one.
type Nodes = [Option<NodeId>; 2];

/// The pages of a tract a read reads, with what shows them in its tree.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    /// How many pages the tract has.
    count: u32,
    /// The pages, by number.
    pages: BTreeMap<u32, Vec<u8>>,
    /// The hashes beside them in the tract's tree.
    branches: Branches,
    /// The nodes of the vertices it names: the pages show whether they are.
    nodes: Nodes,
}

/// Why a [`Paged`] does not show a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unpaged {
    /// A witness or the hashes beside the pages do not check against the
    /// root.
    #[error("{0}")]
    Witness(Invalid),
    /// The pages are not those of the tract, or are not all the read
    /// reads.
    #[error("the pages do not show the read")]
    Pages,
}

/// What a proof of a read of the graph shows: the root of the read's tract's
/// tree, or its absence, in the tree of roots, and the pages the read reads,
/// unless there is no such tract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paged {
    /// The first partition of the last tract that begins no later than the
    /// read's: the witness shows what is from there on.
    from: Vgp,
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
    /// not show the root of the tract's tree or its absence, or every
    /// page the read reads.
    pub fn read(&self, graph: Digest, read: &GraphRead) -> Result<Finding, Unpaged> {
        let vgp = read.vgp();
        let labels = labels(self.from, vgp);
        let shown = self
            .witness
            .verify(graph, between(&labels))
            .map_err(Unpaged::Witness)?;
        let unheld = || {
            let absent = Ok(Err(Refusal::Unheld(vgp)));
            self.shown.as_ref().map_or(absent, |_| Err(Unpaged::Pages))
        };
        let last = shown.last().map(|(label, root)| (sheet_of(label), *root));
        let Some((last, root)) = last else {
            // Of one that began earlier it says nothing.
            return if self.from == Vgp::FIRST {
                unheld()
            } else {
                Err(Unpaged::Pages)
            };
        };
        let last = last.ok_or(Unpaged::Pages)?;
        if !last.tract().contains(vgp) {
            return unheld();
        }
        let of_it = |label: &[u8]| sheet_of(label).is_some_and(|of| of.tract() == last.tract());
        let of_it = shown.iter().filter(|(label, _)| of_it(label)).count();
        // One that has more is written afresh, and goes by another graph.
        let (Some(pages), 1, Layer::Own) = (&self.shown, of_it, last.layer()) else {
            return Err(Unpaged::Pages);
        };
        let leaves = pages
            .pages
            .iter()
            .map(|(&page, bytes)| (page, Dense::leaf(page, bytes)))
            .collect();
        pages
            .branches
            .verify(root, pages.count, &leaves)
            .map_err(Unpaged::Witness)?;
        let held = pages
            .pages
            .iter()
            .map(|(&page, bytes)| {
                let bytes: [u8; PAGE] = bytes.as_slice().try_into().map_err(|_| Unpaged::Pages)?;
                Ok((page, bytes))
            })
            .collect::<Result<Vec<_>, Unpaged>>()?;
        let of = (last.tract(), pages.count);
        shown::read_shown(read, of, held, pages.nodes).map_err(|_| Unpaged::Pages)
    }

    /// Writes the partition it is shown from, `u32`, and the witness, then `0`
    /// for no pages, or `1`, the count of pages of the tract, `u32`, the count
    /// of pages shown, `u32`, each page's number, `u32`, and bytes, length
    /// prefixed, the hashes beside them, and, for each of two nodes, `0` for
    /// none, or `1` and its number, `u32`.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more than `u32::MAX` pages.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.from.get().to_le_bytes())?;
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
        pages.nodes.iter().try_for_each(|node| match node {
            None => out.write_all(&[0]),
            Some(node) => {
                out.write_all(&[1])?;
                out.write_all(&number(*node).to_le_bytes())
            }
        })
    }

    /// Reads what [`Paged::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or a tag is unknown.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = Vgp::new(reader.read::<u32>()?);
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
                let mut node = || match reader.read::<u8>()? {
                    0 => Ok(None),
                    1 => Ok(Some(NodeId::new(reader.read::<u32>()?))),
                    other => Err(DecodeError::Tag(other)),
                };
                let nodes = [node()?, node()?];
                Some(Read {
                    count,
                    pages,
                    branches,
                    nodes,
                })
            }
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            from,
            witness,
            shown,
        })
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
            from: self.from,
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

    /// The root `trees` keeps of the tree of partition `vgp`, a tract of its
    /// own.
    fn root_of(trees: &Roots, vgp: u32) -> Option<Digest> {
        trees
            .held
            .get(Sheet::new(Tract::of(Vgp::new(vgp)), Layer::Own))
            .map(Dense::root)
    }

    #[test]
    fn trees_kept_up_to_date_are_the_trees_made_afresh() {
        let mut graph = Partitions::default();
        graph.cover(Vec::new());
        let mut trees = Roots::of(&graph);
        for vgp in [3, 3, 9, 3] {
            let _vertex = add(&mut graph, vgp);
            trees.update(&graph, [Vgp::new(vgp)]);
            let afresh = Roots::of(&graph);
            assert_eq!(trees.root(), afresh.root(), "after {vgp}");
            assert_eq!(root_of(&trees, vgp), root_of(&afresh, vgp), "{vgp}");
        }
        graph.release(&Tract::of(Vgp::new(9)).vgps()).unwrap();
        trees.update(&graph, [Vgp::new(9)]);
        assert_eq!(trees.root(), Roots::of(&graph).root(), "let go");
        assert_eq!(root_of(&trees, 9), None, "no tree");
    }

    #[test]
    fn a_partition_s_root_is_its_pages_alone_wherever_it_is_held() {
        let (mut alone, mut beside) = (Partitions::default(), Partitions::default());
        alone.cover(Vec::new());
        beside.cover(Vec::new());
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
    fn a_read_of_the_edges_to_another_graph_is_shown_with_its_node() {
        let mut graph = Partitions::default();
        graph.cover(Vec::new());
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
        // The other vertex's node in place of this one's.
        let another = trees.prove(&graph, &GraphRead::Between(Ends::new(from, label, other)));
        let forged = another.read(trees.root(), &read);
        assert_eq!(forged, Err(Unpaged::Pages), "not its node");
    }

    #[test]
    fn a_partition_is_shown_to_be_in_no_tract() {
        let mut graph = Partitions::default();
        let vgps = |first, last| Tract::new(Vgp::new(first), Vgp::new(last)).unwrap();
        graph.cover(vec![vgps(3, 5), vgps(8, 9)]);
        let vertices = [4, 9].map(|vgp| add(&mut graph, vgp));
        let trees = Roots::of(&graph);
        let of = |vgp| GraphRead::Labels(GlobalVertexId::new(Vgp::new(vgp), NodeId::new(0)));
        for vgp in [0, 2, 6, 7, 10, 70_000] {
            let paged = trees.prove(&graph, &of(vgp));
            assert_eq!(paged.shown(), 0, "none to show");
            let unheld = Ok(Err(Refusal::Unheld(Vgp::new(vgp))));
            assert_eq!(paged.read(trees.root(), &of(vgp)), unheld, "{vgp}");
        }
        for vertex in vertices {
            let read = GraphRead::Labels(vertex);
            let paged = trees.prove(&graph, &read);
            let found = Ok(Ok(Found::Labels(Vec::new())));
            assert_eq!(paged.read(trees.root(), &read), found, "{vertex:?}");
            // As though none were there: from past the tract's start.
            let mut late = paged.clone();
            late.from = Vgp::new(vertex.vgp().get());
            late.witness = trees
                .tree
                .witness(between(&labels(late.from, vertex.vgp())));
            late.shown = None;
            assert_eq!(late.read(trees.root(), &read), Err(Unpaged::Pages), "late");
            let mut bare = paged;
            bare.shown = None;
            assert_eq!(bare.read(trees.root(), &read), Err(Unpaged::Pages), "bare");
        }
        // Held, and nothing in it.
        let paged = trees.prove(&graph, &of(3));
        assert_eq!(paged.read(trees.root(), &of(3)), Err(Unpaged::Pages));
    }

    #[test]
    fn no_page_shows_a_graph_written_afresh_until_it_is() {
        let mut graph = Partitions::default();
        let vertex = add(&mut graph, 3);
        let _beside = add(&mut graph, 7);
        let mut trees = Roots::of(&graph);
        graph.cut(Vgp::new(5)).unwrap();
        trees.update(&graph, []);
        assert_eq!(trees.root(), Roots::of(&graph).root(), "cut");
        let read = GraphRead::Labels(vertex);
        let shown = |by: &Roots, of: &Partitions| by.prove(of, &read).read(by.root(), &read);
        assert_eq!(shown(&trees, &graph), Err(Unpaged::Pages), "not yet");
        let _written = graph.write(vertex.vgp(), u32::MAX).unwrap();
        assert!(
            graph
                .tract(vertex.vgp())
                .is_some_and(|of| !graph.writing().any(|on| on == of))
        );
        trees.update(&graph, [vertex.vgp()]);
        assert_eq!(trees.root(), Roots::of(&graph).root(), "written");
        assert_eq!(shown(&trees, &graph), Ok(Ok(Found::Labels(Vec::new()))));
    }
}
