//! One tract: its graph, and, while that is written afresh since the tract
//! was cut from another, the fresh one too.

#[cfg(feature = "replica")]
use std::io;
use std::sync::Arc;

use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeId, NodeLabel, OpenError};

pub(crate) mod afresh;
pub(in crate::partitions) mod contents;
mod dense;
pub(in crate::partitions) mod edges;
mod ghosts;
mod named;
pub(crate) mod names;
mod own;
mod reached;
mod table;
pub(in crate::partitions) mod trial;

use crate::id::{Ends, GlobalVertexId, Tract, Vgp};
use crate::intent::{Act, EdgeIntent};
#[cfg(feature = "replica")]
use crate::partitions::memory::{SharedMemory, Swap};
use crate::partitions::removal::Lost;
use crate::partitions::sheet::{Checking, Layer, Layers};
use crate::partitions::tract::afresh::{Afresh, Writing};
use crate::partitions::tract::contents::Own;
use crate::partitions::tract::named::Named;
use crate::partitions::tract::names::{Names, View};
use crate::partitions::tract::reached::Reached;
use crate::partitions::{Applied, Error, Removed};
use crate::value::EdgeValue;

/// One tract, which reads go to the graph of, and changes, and to the one
/// written afresh as well, as far as that got ([`afresh`]).
#[derive(Debug, Clone)]
pub(super) struct TractGraph<M: Memory> {
    now: Named<M>,
    afresh: Option<Arc<Afresh<M>>>,
}

impl<M: Memory + PartialEq> PartialEq for TractGraph<M> {
    fn eq(&self, other: &Self) -> bool {
        self.tract() == other.tract() && self.now == other.now && self.afresh == other.afresh
    }
}

#[cfg(feature = "replica")]
impl TractGraph<SharedMemory> {
    /// The bytes that its graphs take in memory.
    pub(super) fn resident(&self) -> u64 {
        let each = self.layers().map(|(_, memory)| memory.resident());
        each.fold(0, u64::saturating_add)
    }

    /// Lets go from memory of up to `most` pages of its graphs, as
    /// [`SharedMemory::shed`]: how many.
    pub(super) fn shed(&mut self, swap: &Arc<Swap>, most: usize) -> io::Result<usize> {
        let shed = self.now.moved(|memory| memory.shed(swap, most))?;
        let (left @ 1.., Some(afresh)) = (most.saturating_sub(shed), &mut self.afresh) else {
            return Ok(shed);
        };
        let fresh = Arc::make_mut(afresh).fresh_mut();
        let more = fresh.moved(|memory| memory.shed(swap, left))?;
        Ok(shed.saturating_add(more))
    }

    /// Has `change` move the pages of each of its graphs, told which it is.
    ///
    /// # Errors
    ///
    /// When `change` fails: the pages of that graph stay where they were then.
    pub(super) fn moved(
        &mut self,
        mut change: impl FnMut(Layer, &mut SharedMemory) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(afresh) = self.afresh.as_mut() else {
            return self.now.moved(|memory| change(Layer::Own, memory));
        };
        self.now.moved(|memory| change(Layer::Whole, memory))?;
        let fresh = Arc::make_mut(afresh).fresh_mut();
        fresh.moved(|memory| change(Layer::Own, memory))
    }
}

impl<M: Memory> TractGraph<M> {
    /// `tract`, whose graph is `graph`.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when a node's vertex cannot be read back, or a vertex
    /// is of another tract.
    pub(super) fn new(tract: Tract, graph: Graph<M>) -> Result<Self, Error> {
        let now = Named::new(tract, graph)?;
        if now.names().is_apart() {
            return Err(Error::Graph {
                vgp: tract.first(),
                source: lara_graph::Error::Corrupt,
            });
        }
        Ok(Self { now, afresh: None })
    }

    /// `tract`, from the memories it was kept as, each checked as `checking`
    /// says.
    ///
    /// # Errors
    ///
    /// Why one does not open, and [`OpenError::Corrupt`] when they are not
    /// those of one tract.
    pub(super) fn open(
        tract: Tract,
        mut layers: Layers<M>,
        checking: Checking,
    ) -> Result<Self, OpenError> {
        let graph = |memory: Option<M>| {
            let memory = memory.ok_or(OpenError::Corrupt)?;
            match checking {
                Checking::Whole => Graph::open_checked(memory),
                Checking::Header => Graph::open(memory),
            }
        };
        let corrupt = |_: Error| OpenError::Corrupt;
        let own = Self::new(tract, graph(layers.take(Layer::Own))?).map_err(corrupt)?;
        let (whole, reached) = (layers.take(Layer::Whole), layers.take(Layer::Reached));
        if whole.is_none() && reached.is_none() {
            return Ok(own);
        }
        let reached = reached.and_then(Reached::open).ok_or(OpenError::Corrupt)?;
        let whole = Named::new(tract, graph(whole)?).map_err(corrupt)?;
        if numbered(whole.graph()) < reached.count() {
            return Err(OpenError::Corrupt);
        }
        Ok(Self {
            now: whole,
            afresh: Some(Arc::new(Afresh::new(own.now, reached))),
        })
    }

    /// The memory it keeps as `layer`, if it has that.
    pub(super) fn layer(&self, layer: Layer) -> Option<&M> {
        let afresh = self.afresh.as_ref();
        match layer {
            Layer::Reached => afresh.and_then(|afresh| afresh.reached().layer(layer)),
            Layer::Whole => afresh.map(|_| self.now.memory()),
            Layer::Own => {
                let own = afresh.map_or(&self.now, |afresh| afresh.fresh());
                Some(own.memory())
            }
        }
    }

    /// The memories it is kept as, in order.
    pub(super) fn layers(&self) -> impl Iterator<Item = (Layer, &M)> {
        let all = Layer::ALL.into_iter();
        all.filter_map(|layer| Some((layer, self.layer(layer)?)))
    }

    /// Its partitions.
    pub(super) const fn tract(&self) -> Tract {
        self.names().tract()
    }

    /// Its graph.
    pub(super) const fn graph(&self) -> &Graph<M> {
        self.now.graph()
    }

    /// Which vertices the nodes of its graph are.
    pub(super) const fn names(&self) -> &Names {
        self.now.names()
    }

    /// Its graph, to read, with its names.
    pub(super) const fn view(&self) -> View<'_, M> {
        self.now.view()
    }

    /// What each edge `ends` carries, the least first.
    pub(super) fn values(&self, ends: Ends) -> Vec<Option<EdgeValue>> {
        self.now.values(ends)
    }

    /// Checks that `vertex` lives here, and that an edge may carry what
    /// `intent` adds one with.
    pub(super) fn takes(&self, vertex: GlobalVertexId, intent: &EdgeIntent) -> Result<(), Error> {
        self.now.takes(vertex, intent)
    }

    /// Checks that an edge may carry what `intent` adds one with.
    pub(super) fn takes_value(&self, intent: &EdgeIntent) -> Result<(), lara_graph::Error> {
        self.now.takes_value(intent)
    }

    /// Whether its graph is written afresh.
    pub(super) const fn is_writing(&self) -> bool {
        self.afresh.is_some()
    }
}

/// How many nodes `graph` numbered: what it numbers the next with.
fn numbered<M: Memory>(graph: &Graph<M>) -> u32 {
    u32::try_from(graph.node_count()).unwrap_or(u32::MAX)
}

impl<M: Memory + Clone> TractGraph<M> {
    /// The graph written afresh, if one is and has all of `nodes`.
    fn reaching(&mut self, nodes: &[NodeId]) -> Option<&mut Named<M>> {
        Arc::make_mut(self.afresh.as_mut()?).reaching(nodes)
    }

    /// Adds a vertex with `labels` to `vgp`.
    pub(super) fn add(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<GlobalVertexId, Error> {
        let vertex = self.now.add(vgp, labels)?;
        let Some(fresh) = self.reaching(&[]) else {
            return Ok(vertex);
        };
        let added = fresh
            .receive(vertex, labels)
            .and_then(|()| fresh.mark_past(vertex));
        if added.is_err() {
            fresh.take_back(vertex);
            self.now.take_back(vertex);
        }
        added.map(|()| vertex)
    }

    /// Keeps the number of the vertex that `vgp` adds next.
    pub(super) fn reserve(&mut self, vgp: Vgp) -> Result<(), Error> {
        let vertex = self.now.numbered(vgp);
        self.now.reserve(vertex)?;
        self.reaching(&[])
            .map_or(Ok(()), |fresh| fresh.reserve(vertex))
    }

    /// The graph written afresh, if one is and has the node of `vertex`.
    fn having(&mut self, vertex: GlobalVertexId) -> Option<&mut Named<M>> {
        let node = self.names().node(vertex)?;
        self.reaching(&[node])
    }

    /// Makes `vertex`, whose number was kept, one with nothing of its own yet.
    pub(super) fn fill(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        self.now.fill(vertex)?;
        self.having(vertex)
            .map_or(Ok(()), |fresh| fresh.fill(vertex))
    }

    /// Gives up the number kept for `vertex`.
    pub(super) fn give_up(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        // While its node still tells whether it was reached.
        let kept = self.names().is_kept(vertex);
        let fresh = self.having(vertex).filter(|_| kept);
        fresh.map_or(Ok(()), |fresh| fresh.give_up(vertex))?;
        self.now.give_up(vertex)
    }

    /// Makes `change` to `vertex`, which lives here.
    pub(super) fn change(&mut self, vertex: GlobalVertexId, change: Own) -> Result<Applied, Error> {
        let applied = self.now.change(vertex, change)?;
        let fresh = self.having(vertex);
        let copied = fresh.map_or(Ok(()), |fresh| fresh.change(vertex, change).map(drop));
        if copied.is_err()
            && let Some(back) = change.back(applied)
        {
            let _back = self.now.change(vertex, back)?;
        }
        copied.map(|()| applied)
    }

    /// Adds an edge `ends` that carries `value`, with the ghost of an end
    /// that lives elsewhere; when it fails, a ghost it made is taken back.
    pub(super) fn link(&mut self, ends: Ends, value: Option<&EdgeValue>) -> Result<(), Error> {
        self.now.link(ends, value)?;
        let linked = self
            .joining(ends)
            .map_or(Ok(()), |fresh| fresh.link(ends, value));
        if linked.is_err() {
            let _: Removed = self.now.unlink(ends, &[value.copied()]);
        }
        linked
    }

    /// The graph written afresh, if one is and has both ends of `ends`.
    fn joining(&mut self, ends: Ends) -> Option<&mut Named<M>> {
        let nodes = self.now.nodes(ends)?;
        self.reaching(&nodes)
    }

    /// Adds the edge of each of `links`, with their places, as
    /// [`Self::link`] does one: those that failed.
    pub(super) fn link_all<'a>(
        &mut self,
        links: &[(usize, &'a EdgeIntent)],
    ) -> Vec<(usize, &'a EdgeIntent)> {
        let mut failed = self.now.link_all(links);
        if self.afresh.is_none() {
            return failed;
        }
        let mut linked = links.to_vec();
        linked.retain(|(place, link)| {
            failed.iter().all(|(other, _)| other != place) && self.joining(link.ends()).is_some()
        });
        let Some(fresh) = self.reaching(&[]) else {
            return failed;
        };
        for (place, link) in fresh.link_all(&linked) {
            if let Act::Link(value, _) = link.act() {
                let _: Removed = self.now.unlink(link.ends(), &[value]);
            }
            failed.push((place, link));
        }
        failed
    }

    /// Removes one edge `ends` for each of `values`, that carries it, and the
    /// ghost of an end elsewhere with its last edge: whether each was there.
    pub(super) fn unlink(&mut self, ends: Ends, values: &[Option<EdgeValue>]) -> Removed {
        // Before a ghost among them goes.
        if let Some(fresh) = self.joining(ends) {
            let _: Removed = fresh.unlink(ends, values);
        }
        self.now.unlink(ends, values)
    }

    /// Removes the node that is or stands for `vertex`, if one does, with
    /// every edge at it, and the ghosts that leaves with none: what the
    /// vertices here lost.
    pub(super) fn remove(
        &mut self,
        vertex: GlobalVertexId,
    ) -> Result<Option<Vec<(GlobalVertexId, Lost)>>, Error> {
        let Some(node) = self.names().node(vertex) else {
            return Ok(None);
        };
        let lost = self.now.remove(vertex, node)?;
        if let Some(fresh) = self.reaching(&[])
            && let Some(copy) = fresh.names().node(vertex)
        {
            let _same = fresh.remove(vertex, copy)?;
        }
        Ok(Some(lost))
    }

    /// Goes on with `tract`, a part of what it was, that has all its vertices.
    fn narrowed(mut self, tract: Tract) -> Self {
        self.now.narrow(tract);
        if let Some(afresh) = &mut self.afresh {
            Arc::make_mut(afresh).fresh_mut().narrow(tract);
        }
        self
    }

    /// Those of its partitions that are of each of `sides`, the two that they
    /// were cut in ([`Tract::cut`]). Where both had vertices, each goes on
    /// with its graph, and writes its own afresh; else the one has it, and the
    /// other is none.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when there is no room for an empty graph.
    pub(super) fn cut(self, sides: [Tract; 2]) -> Result<[Option<Self>; 2], Error>
    where
        M: Default,
    {
        let [before, from] = sides;
        match sides.map(|side| self.names().has_any(&side.vgps())) {
            [true, true] => {}
            [_, false] => return Ok([Some(self.narrowed(before)), None]),
            [false, true] => return Ok([None, Some(self.narrowed(from))]),
        }
        let count = numbered(self.graph());
        let begin = |mut now: Named<M>, side| {
            now.narrow(side);
            let afresh = Some(Arc::new(Afresh::begin(side, count)?));
            Ok(Some(Self { now, afresh }))
        };
        Ok([begin(self.now.clone(), before)?, begin(self.now, from)?])
    }

    /// Writes the graph afresh a little further, if it is, and goes by that
    /// alone once it is whole: see [`Afresh::write`].
    pub(super) fn write(&mut self, most: u32) -> Result<Writing, Error> {
        let Some(afresh) = &mut self.afresh else {
            return Ok(Writing::Done);
        };
        let writing = Arc::make_mut(afresh).write(&self.now, most)?;
        if writing == Writing::Done
            && let Some(whole) = self.afresh.take()
        {
            self.now = Arc::unwrap_or_clone(whole).into_fresh();
        }
        Ok(writing)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::EdgeLabel;

    use super::*;
    use crate::partitions::memory::SharedMemory;
    use crate::partitions::tract::afresh::empty;

    #[test]
    fn an_edge_that_fails_keeps_no_other_from_the_fresh_graph() {
        let tract = Tract::of(Vgp::new(0));
        let now = Named::<SharedMemory>::new(tract, empty(tract).unwrap()).unwrap();
        // All that comes from now on comes to both.
        let afresh = Some(Arc::new(Afresh::begin(tract, 0).unwrap()));
        let mut graph = TractGraph { now, afresh };
        let [from, to] = [0; 2].map(|_| graph.add(tract.first(), &[]).unwrap());
        let ends = Ends::new(from, EdgeLabel::new(1), to);
        let (link, unlink) = (EdgeIntent::link(ends), EdgeIntent::unlink(ends));
        let failed = graph.link_all(&[(0, &link), (1, &unlink)]);
        assert_eq!(failed, [(1, &unlink)], "what adds none");
        assert_eq!(graph.now.values(ends), [None]);
        let fresh = graph.afresh.as_ref().unwrap().fresh();
        assert_eq!(fresh.values(ends), [None]);
    }

    #[cfg(feature = "replica")]
    #[test]
    fn the_fresh_graph_leaves_memory_too_once_the_other_did() {
        let dir = tempfile::tempdir().unwrap();
        let swap = Arc::new(Swap::new(dir.path()).unwrap());
        let tract = Tract::of(Vgp::new(0));
        let now = Named::<SharedMemory>::new(tract, empty(tract).unwrap()).unwrap();
        let afresh = Some(Arc::new(Afresh::begin(tract, 0).unwrap()));
        let mut graph = TractGraph { now, afresh };
        for _ in 0..1_000 {
            let _added = graph.add(tract.first(), &[]).unwrap();
        }
        let held = |of: &TractGraph<SharedMemory>| {
            // What tells how far it got is small, and stays.
            let layers = of.layers().filter(|(layer, _)| *layer != Layer::Reached);
            layers
                .map(|(_, memory)| memory.resident())
                .collect::<Vec<_>>()
        };
        let whole = held(&graph);
        // Those looked at of late stay the first time, and those that a graph
        // opens with always.
        let shed = [1, usize::MAX].map(|most| {
            let _none = graph.shed(&swap, most).unwrap();
            graph.shed(&swap, most).unwrap()
        });
        assert_eq!(shed[0], 1, "no more than asked");
        let left = held(&graph);
        assert_eq!(left.len(), 2, "both graphs");
        assert!(
            left.iter().zip(&whole).all(|(left, whole)| left < whole),
            "{left:?} of {whole:?}"
        );
    }
}
