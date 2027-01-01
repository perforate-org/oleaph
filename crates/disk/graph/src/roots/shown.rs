//! Reads that show the pages they read, so that one who trusts the pages
//! can run the same read on them alone.
//!
//! A replica runs a read on its tract's memory through a tracer,
//! which notes every page the graph's code reads, and sends what it found
//! with those pages. Whoever checks the pages against a root it trusts
//! runs the read again on a memory of those pages alone: the graph's code
//! reads the same pages, as it is deterministic, and finds the same. A
//! read that reaches for a page it was not shown fails, rather than
//! reading zeros in its place.
//!
//! The pages come from a graph its own replica wrote, so the graph opens
//! them as one of its own ([`Graph::open`]), checking the header only:
//! what proves them is the root, not the graph's checks.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use lara_graph::low_level::LowLevel;
use lara_graph::memory::{GrowFailed, Memory};
use lara_graph::{Graph, NodeId};

use crate::found::Finding;
use crate::id::{GlobalVertexId, Tract};
use crate::partitions::Partitions;
use crate::partitions::memory::{PAGE, SharedMemory};
use crate::partitions::reads::{Allowance, Unread, read_in};
use crate::partitions::tract::names::View;
use crate::read::GraphRead;
use crate::refusal::{Failure, Refusal};
use crate::roots::Nodes;

/// A read as a replica ran it: what it found, how many pages its
/// tract holds, and the pages it read to find it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Traced {
    found: Finding,
    count: u32,
    pages: BTreeMap<u32, [u8; PAGE]>,
    nodes: Nodes,
}

impl Traced {
    /// What the read found.
    #[cfg(test)]
    pub(crate) const fn found(&self) -> &Finding {
        &self.found
    }

    /// How many pages the tract holds.
    #[cfg(test)]
    pub(crate) const fn count(&self) -> u32 {
        self.count
    }

    /// The pages it read, by number, ascending.
    pub(crate) fn pages(&self) -> impl Iterator<Item = (u32, &[u8; PAGE])> + '_ {
        self.pages.iter().map(|(&page, bytes)| (page, bytes))
    }

    /// The nodes of the vertices it names, which the pages show for those they
    /// are but do not name.
    pub(crate) const fn nodes(&self) -> Nodes {
        self.nodes
    }
}

/// Why the pages shown do not show a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum Unshown {
    /// The read reached for a page it was not shown.
    #[error("the read reached for page {0}, which it was not shown")]
    Page(u32),
    /// The node said to be the vertex, or to stand for it, does not.
    #[error("node {1:?} is not {0}")]
    Node(GlobalVertexId, NodeId),
    /// No page tells what it finds.
    #[error("no page shows it")]
    Untold,
}

/// The vertices whose nodes `read` needs to know, in the order of [`Nodes`].
const fn named(read: &GraphRead) -> [Option<GlobalVertexId>; 2] {
    let far = match read {
        GraphRead::Between(ends) => Some(ends.to()),
        GraphRead::Neighbors(_)
        | GraphRead::Edges(_)
        | GraphRead::Degree(_)
        | GraphRead::Property(..)
        | GraphRead::Properties(_)
        | GraphRead::Labels(_)
        | GraphRead::Incident(..)
        | GraphRead::Room(_) => None,
    };
    [read.vertex(), far]
}

/// Runs `read` in `partitions` as [`Partitions::read`] does, noting the pages
/// of the vertex's tract it reads; `None` when no tract has it, or no page
/// shows what it finds, as of a vertex that is not there.
pub(crate) fn trace(read: &GraphRead, partitions: &Partitions) -> Option<Traced> {
    let view = partitions.view(read.vgp()).ok()?;
    let names = view.names()?;
    let memory = LowLevel::new(view.graph()).memory();
    let noted = RefCell::default();
    let tracer = Tracer {
        memory: memory.clone(),
        read: &noted,
    };
    let nodes = named(read).map(|vertex| names.node(vertex?));
    // Its own nodes are those they are.
    let found = run(read, (view.tract(), tracer), nodes).ok()?;
    let pages = noted
        .into_inner()
        .into_iter()
        .filter_map(|page| {
            let bytes = memory.page(usize::try_from(page).ok()?)?;
            Some((page, *bytes))
        })
        .collect();
    Some(Traced {
        found,
        count: u32::try_from(memory.pages()).unwrap_or(u32::MAX),
        pages,
        nodes,
    })
}

/// Runs `read` on `pages` alone, the pages a replica showed of the vertex's
/// tract, which holds `count` pages, and says which `nodes` the vertices it
/// names are: what the replica found, if `pages` are what it read.
///
/// # Errors
///
/// [`Unshown`] when the read reaches for a page it was not shown, or a node
/// is not the one, or none is said of its vertex.
pub(crate) fn read_shown(
    read: &GraphRead,
    (tract, count): (Tract, u32),
    pages: impl IntoIterator<Item = (u32, [u8; PAGE])>,
    nodes: Nodes,
) -> Result<Finding, Unshown> {
    let missed = Cell::new(None);
    let shown = Shown {
        count,
        pages: pages.into_iter().collect(),
        missed: &missed,
    };
    let found = run(read, (tract, shown), nodes);
    missed.get().map_or(found, |page| Err(Unshown::Page(page)))
}

/// Opens the graph of `tract` on `memory` and runs `read` in it, where the
/// vertices it names are `nodes`. With none for the far end of the edges
/// between two it reads every edge the vertex has, as nothing else shows that
/// none goes there.
fn run<M: Memory>(
    read: &GraphRead,
    (tract, memory): (Tract, M),
    nodes: Nodes,
) -> Result<Finding, Unshown> {
    let Ok(graph) = Graph::open(memory) else {
        return Ok(Err(Refusal::Failed {
            vgp: read.vgp(),
            failure: Failure::Damaged,
        }));
    };
    let ([own, far], [node, other]) = (named(read), nodes);
    let own = own.zip(node).ok_or(Unshown::Untold)?;
    let said: Vec<_> = iter::once(own).chain(far.zip(other)).collect();
    let view = View::alone(tract, &graph, &said);
    for (vertex, at) in &said {
        if view.vertex(*at) != Ok(*vertex) {
            return Err(Unshown::Node(*vertex, *at));
        }
    }
    match read_in(view, read, &mut Allowance::default()) {
        Ok(found) => Ok(Ok(found)),
        Err(Unread::Refused(error)) => Ok(Err(error.into())),
        Err(Unread::Untold) => Err(Unshown::Untold),
    }
}

/// A tract's memory that notes each page read from it.
struct Tracer<'a> {
    memory: SharedMemory,
    read: &'a RefCell<BTreeSet<u32>>,
}

impl Tracer<'_> {
    fn note(&self, offset: u64, len: usize) {
        let mut read = self.read.borrow_mut();
        for (page, _, _) in SharedMemory::spans(offset, len) {
            let _new = read.insert(u32::try_from(page).unwrap_or(u32::MAX));
        }
    }
}

impl Memory for Tracer<'_> {
    fn size(&self) -> u64 {
        self.memory.size()
    }

    /// A read never grows its graph: it refuses, as [`Shown`] does, so
    /// what a replica traces is what a client can read again.
    fn grow(&mut self, pages: u64) -> Result<u64, GrowFailed> {
        Err(GrowFailed::new(self.size(), pages))
    }

    fn read(&self, offset: u64, buf: &mut [u8]) {
        self.note(offset, buf.len());
        self.memory.read(offset, buf);
    }

    fn write(&mut self, offset: u64, buf: &[u8]) {
        self.memory.write(offset, buf);
    }

    fn slice(&self, offset: u64, len: usize) -> Option<&[u8]> {
        self.note(offset, len);
        self.memory.slice(offset, len)
    }
}

/// A tract's memory of the pages shown alone, which notes the first
/// page read that it was not shown and reads it as zeros.
struct Shown<'a> {
    count: u32,
    pages: BTreeMap<u32, [u8; PAGE]>,
    missed: &'a Cell<Option<u32>>,
}

impl Shown<'_> {
    /// Notes `page` as one it was not shown, unless it noted one first.
    fn miss(&self, page: u32) {
        self.missed.set(self.missed.get().or(Some(page)));
    }

    /// Reads `buf.len()` bytes at `offset` page by page, as `write` puts
    /// them, noting a page it was not shown.
    fn each(&self, offset: u64, len: usize, mut each: impl FnMut(usize, &[u8])) {
        let zeros = [0; PAGE];
        let mut done = 0_usize;
        for (page, within, here) in SharedMemory::spans(offset, len) {
            let number = u32::try_from(page).unwrap_or(u32::MAX);
            let bytes = self.pages.get(&number).unwrap_or_else(|| {
                self.miss(number);
                &zeros
            });
            if let Some(from) = bytes.get(within..within.saturating_add(here)) {
                each(done, from);
            }
            done = done.saturating_add(here);
        }
    }
}

impl Memory for Shown<'_> {
    fn size(&self) -> u64 {
        u64::from(self.count)
            .checked_div(crate::partitions::memory::PAGES_PER_GROWTH)
            .unwrap_or(0)
    }

    /// A read never grows its graph: it refuses.
    fn grow(&mut self, pages: u64) -> Result<u64, GrowFailed> {
        Err(GrowFailed::new(self.size(), pages))
    }

    fn read(&self, offset: u64, buf: &mut [u8]) {
        self.each(offset, buf.len(), |done, from| {
            if let Some(to) = buf.get_mut(done..done.saturating_add(from.len())) {
                to.copy_from_slice(from);
            }
        });
    }

    /// A read never writes its graph: a write lands in the pages shown,
    /// and one past them is noted as a page it was not shown.
    fn write(&mut self, offset: u64, buf: &[u8]) {
        let mut done = 0_usize;
        for (page, within, here) in SharedMemory::spans(offset, buf.len()) {
            let number = u32::try_from(page).unwrap_or(u32::MAX);
            let from = buf.get(done..done.saturating_add(here));
            done = done.saturating_add(here);
            let to = self
                .pages
                .get_mut(&number)
                .and_then(|bytes| bytes.get_mut(within..within.saturating_add(here)));
            let (Some(to), Some(from)) = (to, from) else {
                self.miss(number);
                continue;
            };
            to.copy_from_slice(from);
        }
    }
}

// The bytes, as lara-graph's proofs see a memory: under Verus its
// `Memory` asks for them, as for `SharedMemory`. Nothing here is verified.
#[cfg(verus_keep_ghost)]
vstd::prelude::verus! {

/// The tracer, to Verus: a type it does not look inside.
#[verifier::external_type_specification]
#[verifier::external_body]
struct ExTracer<'a>(Tracer<'a>);

impl vstd::prelude::View for Tracer<'_> {
    type V = vstd::prelude::Seq<u8>;

    uninterp spec fn view(&self) -> vstd::prelude::Seq<u8>;
}

/// The pages shown, to Verus: a type it does not look inside.
#[verifier::external_type_specification]
#[verifier::external_body]
struct ExShown<'a>(Shown<'a>);

impl vstd::prelude::View for Shown<'_> {
    type V = vstd::prelude::Seq<u8>;

    uninterp spec fn view(&self) -> vstd::prelude::Seq<u8>;
}

} // verus!

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel};

    use super::*;
    use crate::change::Change;
    use crate::found::Found;
    use crate::id::{Ends, Vgp};
    use crate::partitions::Applied;
    use crate::partitions::sheet::{Layer, Sheet};
    use crate::read::Neighbors;
    use crate::roots::seen::Seen;
    use crate::value::AnyProperty;

    /// Partition 1, which has a graph of its own.
    const ONE: Tract = Tract::of(Vgp::new(1));

    #[test]
    fn the_tracer_is_a_copy_that_notes_the_pages_it_lends() {
        let (partitions, hub) = hub(3);
        let Some(graph) = partitions.graph(hub.vgp()) else {
            panic!("partition 1 is held");
        };
        let memory = LowLevel::new(graph).memory().clone();
        let read = RefCell::new(BTreeSet::new());
        let tracer = Tracer {
            memory: memory.clone(),
            read: &read,
        };
        let at = u64::try_from(PAGE).unwrap_or(u64::MAX).saturating_add(8);
        assert_eq!(tracer.slice(at, 16), memory.slice(at, 16), "as it holds");
        assert!(tracer.slice(at, 16).is_some(), "lent in place");
        assert_eq!(
            read.borrow().clone(),
            BTreeSet::from([1]),
            "the page it lent from"
        );
        let mut tracer = tracer;
        tracer.write(at, &[7; 4]);
        let mut back = [0; 4];
        tracer.read(at, &mut back);
        assert_eq!(back, [7; 4], "it reads back what it wrote");
        assert_ne!(memory.slice(at, 4), Some(&[7; 4][..]), "on a copy alone");
    }

    #[test]
    fn the_memories_a_read_runs_on_refuse_to_grow() {
        let (partitions, hub) = hub(3);
        let read = RefCell::new(BTreeSet::new());
        let Some(graph) = partitions.graph(hub.vgp()) else {
            panic!("partition 1 is held");
        };
        let mut tracer = Tracer {
            memory: LowLevel::new(graph).memory().clone(),
            read: &read,
        };
        let size = tracer.size();
        assert!(tracer.grow(1).is_err(), "the tracer refuses");
        assert_eq!(tracer.size(), size, "and stays as it was");
        let missed = Cell::new(None);
        let mut shown = Shown {
            count: 0,
            pages: BTreeMap::new(),
            missed: &missed,
        };
        assert!(shown.grow(1).is_err(), "so does what a client reads on");
        shown.write(8, &[7; 4]);
        assert_eq!(missed.get(), Some(0), "a write to a page not shown");
        let _first = shown.pages.insert(1, [0; PAGE]);
        let at = u64::try_from(PAGE).unwrap_or(u64::MAX).saturating_add(8);
        shown.write(at, &[7; 4]);
        let mut back = [0; 4];
        shown.read(at, &mut back);
        assert_eq!(back, [7; 4], "a write to a page shown reads back");
    }

    fn add(partitions: &mut Partitions, vgp: u32) -> GlobalVertexId {
        let added = partitions.apply(&Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        });
        let Ok(Applied::Added(vertex)) = added else {
            panic!("not added: {added:?}");
        };
        vertex
    }

    /// Partition 1 with a hub of `edges` edges of label 2, a few to
    /// partition 4, which has a graph of its own, and the hub.
    fn hub(edges: usize) -> (Partitions, GlobalVertexId) {
        let mut partitions = Partitions::default();
        partitions.cover(Vec::new());
        let hub = add(&mut partitions, 1);
        for at in 0..edges {
            let vgp = if at % 7 == 0 { 4 } else { 1 };
            let to = add(&mut partitions, vgp);
            let linked = partitions.apply(&Change::AddEdge(Ends::new(hub, EdgeLabel::new(2), to)));
            assert!(linked.is_ok(), "linked: {linked:?}");
        }
        (partitions, hub)
    }

    /// The count and the pages of partition `vgp`.
    fn pages_of(partitions: &Partitions, vgp: Vgp) -> (u32, BTreeMap<u32, [u8; PAGE]>) {
        let mut pages = BTreeMap::new();
        let own = Sheet::new(Tract::of(vgp), Layer::Own);
        let count = Seen::default().changes(own, partitions.memory(own), |page, bytes| {
            let _old = pages.insert(page, *bytes);
        });
        (count.unwrap_or(0), pages)
    }

    /// Every read of `hub`, with the edges between it and each of `others`.
    fn reads(hub: GlobalVertexId, others: &[GlobalVertexId]) -> Vec<GraphRead> {
        let out = Neighbors::new(hub, EdgeLabel::new(2), Direction::Outgoing);
        let between = |&to| GraphRead::Between(Ends::new(hub, EdgeLabel::new(2), to));
        let alone = [
            GraphRead::Neighbors(out),
            GraphRead::Edges(out),
            GraphRead::Degree(out),
            GraphRead::Property(hub, AnyProperty::new(0)),
            GraphRead::Labels(hub),
            GraphRead::Incident(hub, 2),
            GraphRead::Incident(hub, u32::MAX),
        ];
        alone
            .into_iter()
            .chain(others.iter().map(between))
            .collect()
    }

    /// `traced`'s pages, to be shown.
    fn shown(traced: &Traced) -> impl Iterator<Item = (u32, [u8; PAGE])> + '_ {
        traced.pages().map(|(page, bytes)| (page, *bytes))
    }

    #[test]
    fn the_pages_a_read_traced_are_enough_to_run_it_again() {
        for edges in [0, 3, 200] {
            let (mut partitions, hub) = hub(edges);
            let [near, far] = [1, 4].map(|vgp| add(&mut partitions, vgp));
            let out = Neighbors::new(hub, EdgeLabel::new(2), Direction::Outgoing);
            let Ok(Found::Neighbors(mut ends)) = partitions.read(&GraphRead::Neighbors(out)) else {
                panic!("held");
            };
            assert_eq!(ends.len(), edges, "every edge");
            ends.truncate(2);
            ends.extend([near, far]);
            let (count, pages) = pages_of(&partitions, Vgp::new(1));
            for read in reads(hub, &ends) {
                let traced = trace(&read, &partitions).unwrap_or_else(|| panic!("held"));
                assert_eq!(traced.found(), &partitions.read(&read), "as read: {read:?}");
                assert_eq!(traced.count(), count, "the partition's pages");
                assert!(
                    traced.pages().count() < pages.len() || pages.len() <= 2,
                    "a few pages of {}",
                    pages.len(),
                );
                assert!(
                    traced
                        .pages()
                        .all(|(page, bytes)| pages.get(&page) == Some(bytes)),
                    "the partition's own"
                );
                assert_eq!(
                    read_shown(&read, (ONE, count), shown(&traced), traced.nodes()),
                    Ok(traced.found().clone()),
                    "the same, from the pages alone"
                );
                assert_eq!(
                    read_shown(&read, (ONE, count), shown(&traced), [None, None]),
                    Err(Unshown::Untold),
                    "not which node it is"
                );
                without_each(&read, &traced);
            }
        }
    }

    /// `read` misses each of `traced`'s pages that is left out.
    fn without_each(read: &GraphRead, traced: &Traced) {
        for (left_out, _) in traced.pages() {
            let fewer = shown(traced).filter(|&(page, _)| page != left_out);
            assert_eq!(
                read_shown(read, (ONE, traced.count()), fewer, traced.nodes()),
                Err(Unshown::Page(left_out)),
                "without page {left_out}"
            );
        }
    }

    /// The edges to a vertex of another graph are found by the node that
    /// stands for it, without those to others, and no other node passes for
    /// it, nor for the one whose edges they are.
    #[test]
    fn the_node_a_read_names_is_the_one_or_is_refused() {
        let (partitions, hub) = hub(200);
        let (count, pages) = pages_of(&partitions, Vgp::new(1));
        // The first vertex of partition 4 is the hub's first neighbor.
        let to = GlobalVertexId::new(Vgp::new(4), NodeId::new(0));
        let read = GraphRead::Between(Ends::new(hub, EdgeLabel::new(2), to));
        let traced = trace(&read, &partitions).unwrap_or_else(|| panic!("held"));
        let [Some(own), Some(ghost)] = traced.nodes() else {
            panic!("partition 1 has a node for {to:?}");
        };
        assert_eq!(traced.found(), &Ok(Found::Between(vec![None])));
        let told = |nodes| read_shown(&read, (ONE, count), pages.clone(), nodes);
        let found = Ok(traced.found().clone());
        assert_eq!(told([Some(own), Some(ghost)]), found);
        assert_eq!(told([Some(own), None]), found, "every edge tells the same");
        // The other of the two, and a node there is not.
        for other in [own, NodeId::new(9999)] {
            assert_ne!(other, ghost);
            let forged = told([Some(own), Some(other)]);
            assert_eq!(forged, Err(Unshown::Node(to, other)), "{other:?}");
        }
        for other in [ghost, NodeId::new(9999)] {
            let forged = told([Some(other), Some(ghost)]);
            assert_eq!(forged, Err(Unshown::Node(hub, other)), "{other:?}");
        }
    }

    #[test]
    fn a_vertex_not_there_and_a_partition_not_held_show_no_page() {
        let (partitions, hub) = hub(1);
        for (vgp, node) in [(1, 1), (9, 0)] {
            let gone = GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node));
            assert_eq!(trace(&GraphRead::Labels(gone), &partitions), None);
        }
        assert!(trace(&GraphRead::Labels(hub), &partitions).is_some());
    }
}
