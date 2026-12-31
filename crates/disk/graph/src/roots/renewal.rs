//! A graph brought to what another replica's is, by the chunks of it that
//! differ.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::memory::Memory as _;

use crate::id::Tract;
use crate::partitions::Partitions;
use crate::partitions::chunks::{CHUNK_PAGES, Keeping, Mark, Pages};
use crate::partitions::memory::{PAGE, SharedMemory};
use crate::partitions::sheet::{Checking, Layer, Layers, Sheet};
use crate::roots::Roots;
use crate::roots::chunks::Listed;

/// How many pages one of the graph's growth units holds.
const PAGES_PER_GROWTH: u32 = 16;

/// Why a graph is not brought to what a list of chunks says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unrenewed {
    /// It lists no graph: chunks of a partition are missing, or do not agree
    /// on it.
    #[error("the chunks listed are not those of a graph")]
    List,
    /// The chunk is none of those missing.
    #[error("the chunk is none of those missing")]
    Chunk,
    /// Some chunks are still missing.
    #[error("some chunks are still missing")]
    Missing,
    /// The pages make no graph, or not the one listed.
    #[error("the pages do not make the graph listed")]
    Graph,
}

/// A graph on its way to the one that a list of chunks says, from one a
/// replica holds: the chunks that both have stay, and each other is put in as
/// it comes, in any order.
///
/// The graph it began from stays as it is, so nothing is lost when it does
/// not get there.
#[derive(Debug, Clone)]
pub struct Renewal {
    graph: Partitions,
    roots: Roots,
    /// Each chunk of the graph it is on its way to, in order.
    list: Vec<Listed>,
    /// The memories listed, with their pages so far.
    pages: BTreeMap<Sheet, (Keeping, SharedMemory)>,
    missing: BTreeMap<Mark, Listed>,
}

impl Renewal {
    /// Begins from `graph`, whose trees are `roots`, up to date with it, to
    /// get to the one of which `list` has each chunk, as [`Roots::chunks`]
    /// lists them.
    ///
    /// # Errors
    ///
    /// [`Unrenewed::List`] when it is no such list.
    pub fn new(graph: &Partitions, roots: &Roots, list: Vec<Listed>) -> Result<Self, Unrenewed> {
        let mut roots = roots.clone();
        let mut pages = BTreeMap::new();
        for chunks in list.chunk_by(|one, other| one.from().sheet() == other.from().sheet()) {
            let (sheet, keeping, count) = memory(chunks).ok_or(Unrenewed::List)?;
            let mut memory = graph.memory(sheet).cloned().unwrap_or_default();
            memory.resize(count);
            if pages.insert(sheet, (keeping, memory)).is_some() {
                return Err(Unrenewed::List);
            }
        }
        let here = roots.chunks(graph).into_iter();
        let here: BTreeMap<Mark, Listed> = here.map(|chunk| (chunk.from(), chunk)).collect();
        let missing = list.iter().filter(|chunk| {
            let held = here.get(&chunk.from());
            held.is_none_or(|held| !held.alike(chunk))
        });
        let missing = missing.map(|chunk| (chunk.from(), *chunk)).collect();
        Ok(Self {
            graph: graph.clone(),
            roots,
            list,
            pages,
            missing,
        })
    }

    /// Where each chunk begins that is still to be put in, ascending.
    pub fn missing(&self) -> impl Iterator<Item = Mark> {
        self.missing.keys().copied()
    }

    /// Puts in `chunk`, one of those missing: where it begins.
    ///
    /// # Errors
    ///
    /// [`Unrenewed::Chunk`] when it is none of them, or does not hold what is
    /// listed: it changes nothing then.
    pub fn put(&mut self, chunk: &[u8]) -> Result<Mark, Unrenewed> {
        let pages = Pages::read(chunk).map_err(|_| Unrenewed::Chunk)?;
        let from = pages.from();
        let listed = self.missing.get(&from).ok_or(Unrenewed::Chunk)?;
        let (_, memory) = self.pages.get_mut(&from.sheet()).ok_or(Unrenewed::Chunk)?;
        if !listed.is_of(&pages) {
            return Err(Unrenewed::Chunk);
        }
        for (page, bytes) in pages.each() {
            // One that is the same stays shared with the graph it began
            // from, so that its hash is known.
            let held = usize::try_from(page).ok().and_then(|at| memory.glance(at));
            if held.is_none_or(|held| held != bytes) {
                let size = u64::try_from(PAGE).unwrap_or(u64::MAX);
                memory.write(u64::from(page).saturating_mul(size), bytes);
            }
        }
        let _put = self.missing.remove(&from);
        Ok(from)
    }

    /// The graph listed, and its trees, once every chunk is in.
    ///
    /// # Errors
    ///
    /// [`Unrenewed::Missing`] before that, and [`Unrenewed::Graph`] when the
    /// chunks make another graph, or none.
    pub fn finish(self) -> Result<(Partitions, Roots), Unrenewed> {
        if !self.missing.is_empty() {
            return Err(Unrenewed::Missing);
        }
        let (mut graph, mut roots) = (self.graph, self.roots);
        // Each may come, go, or come to be held from being on its way in.
        let mut changed: BTreeSet<Tract> = graph.held().collect();
        changed.extend(self.pages.keys().map(|sheet| sheet.tract()));
        graph.turn_back();
        let (mut held, mut arriving) = (BTreeMap::new(), Vec::new());
        for (sheet, (keeping, pages)) in self.pages {
            match keeping {
                Keeping::Held => drop(held.insert(sheet, pages)),
                Keeping::Arriving => arriving.push((sheet, pages)),
            }
        }
        // One taken in anew would be the same, only later.
        let same = |tract: Tract| {
            let mut sheets = Layer::ALL.into_iter().map(|layer| Sheet::new(tract, layer));
            sheets.all(|sheet| graph.memory(sheet) == held.get(&sheet))
        };
        let stays: BTreeSet<_> = changed.iter().copied().filter(|of| same(*of)).collect();
        for tract in changed.difference(&stays) {
            graph.drop_exactly(*tract);
        }
        held.retain(|sheet, _| !stays.contains(&sheet.tract()));
        for (tract, layers) in Layers::of(held) {
            graph
                .open(tract, layers, Checking::Whole)
                .map_err(|_| Unrenewed::Graph)?;
        }
        for (sheet, pages) in arriving {
            let kept = graph.expect_in(sheet, pages);
            kept.map_err(|_| Unrenewed::Graph)?;
        }
        roots.update(&graph, changed.into_iter().map(Tract::first));
        if roots.chunks(&graph) != self.list {
            return Err(Unrenewed::Graph);
        }
        Ok((graph, roots))
    }
}

/// The memory whose chunks are `chunks`: how its partition is kept, and how many
/// pages it has. `None` when they are not all of one.
fn memory(chunks: &[Listed]) -> Option<(Sheet, Keeping, usize)> {
    let first = chunks.first()?;
    let (sheet, keeping, count) = (first.from().sheet(), first.keeping(), first.pages());
    let mut starts = (0..count).step_by(usize::try_from(CHUNK_PAGES).ok()?);
    let whole = chunks.iter().all(|chunk| {
        let alike = (chunk.keeping(), chunk.pages()) == (keeping, count);
        alike && Some(chunk.from().page()) == starts.next()
    });
    let whole = whole && starts.next().is_none() && count.is_multiple_of(PAGES_PER_GROWTH);
    whole.then_some((sheet, keeping, usize::try_from(count).ok()?))
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use proptest::prelude::*;

    use super::*;
    use crate::change::Change;
    use crate::id::{Ends, GlobalVertexId, Vgp};

    /// Adds a vertex to partition `vgp`, and an edge from one of `far`.
    fn grow(graph: &mut Partitions, vgp: u32, far: u32) {
        let labels = Vec::new();
        let [vgp, far] = [vgp, far].map(Vgp::new);
        let added = graph.apply(&Change::AddNode { vgp, labels });
        assert!(added.is_ok(), "{added:?}");
        let [to, from] = [vgp, far].map(|vgp| GlobalVertexId::new(vgp, NodeId::new(0)));
        // There may be none there, which is fine.
        let _linked = graph.apply(&Change::AddEdge(Ends::new(from, EdgeLabel::new(0), to)));
    }

    /// Stages partition `vgp`, of `count` vertices, on its way into `graph`, as
    /// a tract of its own.
    fn stage(graph: &mut Partitions, vgp: u32, count: u32) {
        let mut other = Partitions::default();
        other.cover(Vec::new());
        for _ in 0..count {
            grow(&mut other, vgp, vgp);
        }
        let (chunk, _) = other.chunk_after(None).unwrap();
        assert_eq!(graph.stage(&chunk), Ok(Tract::of(Vgp::new(vgp))));
    }

    /// Brings `old` to `new`, a chunk at a time, the last first: how many it
    /// took.
    fn renew(old: &Partitions, new: &Partitions) -> usize {
        let roots = Roots::of(old);
        let list = Roots::of(new).chunks(new);
        let mut renewal = Renewal::new(old, &roots, list.clone()).unwrap();
        let mut missing: Vec<Mark> = renewal.missing().collect();
        let took = missing.len();
        while let Some(from) = missing.pop() {
            assert_eq!(renewal.clone().finish().err(), Some(Unrenewed::Missing));
            let chunk = new.chunk_from(from).unwrap();
            // How many pages it has, and what is in the last.
            for at in [20, chunk.len().saturating_sub(1)] {
                let mut forged = chunk.clone();
                forged[at] ^= 1;
                assert_eq!(renewal.put(&forged), Err(Unrenewed::Chunk), "forged");
            }
            assert_eq!(renewal.put(&chunk), Ok(from));
            assert_eq!(renewal.put(&chunk), Err(Unrenewed::Chunk), "it is in");
        }
        let (graph, mut trees) = renewal.finish().unwrap();
        assert_eq!(trees.chunks(&graph), list);
        assert_eq!(trees.root(), Roots::of(new).root());
        assert!(graph.held().eq(new.held()), "it holds the same");
        assert!(graph == *new, "all of it");
        took
    }

    /// Cuts `graph` before partition 2, and writes `most` of each side afresh.
    fn cut(graph: &mut Partitions, most: u32) {
        graph.cut(Vgp::new(2)).unwrap();
        write(graph, most);
    }

    /// Writes `most` of each tract that is written afresh.
    fn write(graph: &mut Partitions, most: u32) {
        let writing: Vec<_> = graph.writing().collect();
        for tract in writing {
            let _on = graph.write(tract.first(), most).unwrap();
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Whatever two graphs hold, one is brought to the other.
        #[test]
        fn a_graph_is_brought_to_any_other(
            common in proptest::collection::vec((0_u32..4, 0_u32..4), 0..20),
            old in proptest::collection::vec((0_u32..6, 0_u32..6), 0..20),
            new in proptest::collection::vec((0_u32..6, 0_u32..6), 0..20),
            staged in proptest::collection::vec((any::<bool>(), 4_u32..9, 1_u32..4), 0..4),
            (first, more) in (proptest::option::of(0_u32..30), 0_u32..30),
            last in proptest::option::of(0_u32..30),
        ) {
            let mut before = Partitions::default();
            before.cover(Tract::new(Vgp::FIRST, Vgp::new(3)).into_iter().collect());
            for (vgp, far) in common {
                grow(&mut before, vgp, far);
            }
            if let Some(most) = first {
                cut(&mut before, most);
            }
            let mut after = before.clone();
            write(&mut after, more);
            for (graph, grown) in [(&mut before, old), (&mut after, new)] {
                for (vgp, far) in grown {
                    grow(graph, vgp, far);
                }
            }
            for (is_new, vgp, count) in staged {
                let graph = if is_new { &mut after } else { &mut before };
                if graph.graph(Vgp::new(vgp)).is_none() {
                    stage(graph, vgp, count);
                }
            }
            if first.is_none() && let Some(most) = last {
                cut(&mut after, most);
            }
            let _took = renew(&before, &after);
            let _back = renew(&after, &before);
            prop_assert_eq!(renew(&after, &after), 0, "it has all of itself");
        }
    }

    #[test]
    fn it_takes_the_chunks_that_differ_alone() {
        let mut old = Partitions::default();
        for _ in 0..150_000 {
            grow(&mut old, 3, 9);
        }
        let mut new = old.clone();
        for _ in 0..10_000 {
            grow(&mut new, 3, 9);
        }
        let all = Roots::of(&new).chunks(&new).len();
        let took = renew(&old, &new);
        assert!((1..all).contains(&took), "{took} of {all}, as it grew");
        let back = renew(&new, &old);
        assert!((1..all).contains(&back), "{back} of {all}, as it shrank");
    }

    #[test]
    fn a_list_of_no_graph_is_refused() {
        let mut graph = Partitions::default();
        graph.cover(Vec::new());
        for _ in 0..60_000 {
            grow(&mut graph, 3, 9);
        }
        stage(&mut graph, 4, 1);
        let mut roots = Roots::of(&graph);
        let list = roots.chunks(&graph);
        assert!(list.len() > 2, "{list:?}");
        let of = |given: Vec<Listed>| Renewal::new(&graph, &roots, given).err();
        assert_eq!(of(list.clone()), None);
        for at in 0..list.len() - 1 {
            let mut fewer = list.clone();
            let _gone = fewer.remove(at);
            assert_eq!(of(fewer), Some(Unrenewed::List), "without {at}");
        }
        let mut twice = list.clone();
        twice.extend(&list);
        assert_eq!(of(twice), Some(Unrenewed::List), "twice");
        // One of another count of pages, and one kept otherwise.
        for (at, byte) in [(13, 1), (17, 1)] {
            let mut bytes = Vec::new();
            list[0].encode(&mut bytes);
            bytes[at] ^= byte;
            let mut other = list.clone();
            other[0] = Listed::decode(&mut oleaph_codec::Reader::new(&bytes)).unwrap();
            assert_eq!(of(other), Some(Unrenewed::List), "{at}");
        }
    }
}
