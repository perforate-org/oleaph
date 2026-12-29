//! The graph a call reads and changes beside its keys.
//!
//! The keys do not hold the graph: the shard's state holds both, and gives
//! the call the graph as it runs. What the call changes there applies with
//! its writes, or not at all.

use std::ops::Bound;

use lara_graph::NodeLabel;
use oleaph_graph::{
    Answer, Change, EdgeIntents, Finding, Found, GlobalVertexId, GraphRead, Place, Touched,
};

use super::holding::Unread;
use crate::command::body::Access;
use crate::outcome::Abort;
use crate::span::{Spans, Window};

/// The most vertices a call lists at once.
pub const MOST_LISTED: usize = 1 << 16;

/// The graph of the shard a call runs on, as the call's own changes left it.
///
/// Each method stops the call with why it cannot go on, which is not what
/// the graph itself answers: that the call is told.
pub trait Graphing {
    /// Runs `read`: what the graph finds, or why it does not.
    ///
    /// # Errors
    ///
    /// Why the call cannot go on, [`Abort::Ungraphed`] when the vertex is of
    /// a partition not held here.
    fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort>;

    /// Runs each of `reads`, as [`Graphing::read`] does: what each finds, in
    /// their order. A call that names them at once waits once for those of
    /// other shards.
    ///
    /// # Errors
    ///
    /// As [`Graphing::read`].
    fn read_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Abort> {
        reads.iter().map(|read| self.read(read)).collect()
    }

    /// What `read`, of how many edges a vertex has, finds, where that is
    /// known here: `None` where another shard would have to be asked.
    ///
    /// # Errors
    ///
    /// As [`Graphing::read`].
    fn degree(&mut self, read: &GraphRead) -> Result<Option<Finding>, Abort> {
        self.read(read).map(Some)
    }

    /// Runs each of `reads`, as [`Graphing::read_each`] does: `None` when
    /// they find more than `most` edges between them. Where a vertex has
    /// more, its edges are not read, unless they are another shard's: to ask
    /// that for their number first would be one wait more.
    ///
    /// # Errors
    ///
    /// As [`Graphing::read`].
    fn read_within(
        &mut self,
        reads: &[GraphRead],
        most: usize,
    ) -> Result<Option<Vec<Finding>>, Abort> {
        let mut left = most;
        for degree in reads.iter().filter_map(GraphRead::degree) {
            if let Some(Ok(Found::Degree(edges))) = self.degree(&degree)? {
                let edges = usize::try_from(edges).unwrap_or(usize::MAX);
                match left.checked_sub(edges) {
                    Some(rest) => left = rest,
                    None => return Ok(None),
                }
            }
        }
        let found = self.read_each(reads)?;
        let edges = found.iter().flatten().map(Found::edges);
        let is_within = edges.fold(0, usize::saturating_add) <= most;
        Ok(is_within.then_some(found))
    }

    /// The vertices of the space, ascending: those that carry `label`,
    /// or all of them without one. `None` when they are more than
    /// [`MOST_LISTED`].
    ///
    /// # Errors
    ///
    /// As [`Graphing::read`]: a shard that holds not every partition finds
    /// none.
    fn list(&mut self, label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort>;

    /// Makes `change`: what the graph answers.
    ///
    /// # Errors
    ///
    /// As [`Graphing::read`].
    fn make(&mut self, change: Change) -> Result<Answer, Abort>;

    /// Where a vertex goes whose edges will lead to or from `near`.
    ///
    /// # Errors
    ///
    /// As [`Graphing::read`].
    fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Abort>;

    /// What was read and changed so far.
    fn touched(&self) -> &Touched;

    /// The keys of the shard the call runs on, as far as is known here:
    /// where no shard is, it may be any.
    fn keys(&self) -> Option<&Spans> {
        None
    }

    /// Whether the shard can prepare `part`, its part of a transaction
    /// across shards: it finds what the transaction read of its graph still,
    /// and can carry out the changes. The numbers of the vertices the part
    /// adds are kept for it from then on. No part prepared before is in its
    /// way. Where no graph is that parts are prepared on, it takes none that
    /// is of any.
    ///
    /// # Errors
    ///
    /// [`Abort::Redrawn`] when a read finds something else now, or a vertex
    /// would get another number, and [`Abort::Graph`] when the graph refuses
    /// a change.
    fn takes(&mut self, part: &EdgeIntents) -> Result<(), Abort> {
        if part.is_empty() {
            Ok(())
        } else {
            Err(Abort::Ungraphed)
        }
    }
}

/// No graph: a call that reaches for one stops.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Graphless;

impl Graphing for Graphless {
    fn read(&mut self, _read: &GraphRead) -> Result<Finding, Abort> {
        Err(Abort::Ungraphed)
    }

    fn list(&mut self, _label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        Err(Abort::Ungraphed)
    }

    fn make(&mut self, _change: Change) -> Result<Answer, Abort> {
        Err(Abort::Ungraphed)
    }

    fn place(&mut self, _near: &[GlobalVertexId]) -> Result<Place, Abort> {
        Err(Abort::Ungraphed)
    }

    fn touched(&self) -> &Touched {
        static NOTHING: Touched = Touched::NONE;
        &NOTHING
    }
}

/// The graph of a shard that holds the keys in it, and no vertex.
#[cfg(test)]
pub(crate) struct Bare(Spans);

#[cfg(test)]
impl Bare {
    pub(crate) const fn new(held: Spans) -> Self {
        Self(held)
    }
}

#[cfg(test)]
impl Graphing for Bare {
    fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
        Graphless.read(read)
    }

    fn list(&mut self, _label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        Ok(Some(Vec::new()))
    }

    fn make(&mut self, change: Change) -> Result<Answer, Abort> {
        Graphless.make(change)
    }

    fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Abort> {
        Graphless.place(near)
    }

    fn touched(&self) -> &Touched {
        static NOTHING: Touched = Touched::NONE;
        &NOTHING
    }

    fn keys(&self) -> Option<&Spans> {
        Some(&self.0)
    }
}

/// The graph as a session reaches it: as far as the call that runs on the
/// session may, and no further once something stopped it.
pub(super) struct Bounded<'held> {
    graph: &'held mut (dyn Graphing + Send + 'held),
    /// What the call may do there, if anything.
    access: Option<Access>,
    stopped: Option<Abort>,
}

impl<'held> Bounded<'held> {
    /// `graph`, reached as `access` says.
    pub(super) fn new(
        graph: &'held mut (dyn Graphing + Send + 'held),
        access: Option<Access>,
    ) -> Self {
        Self {
            graph,
            access,
            stopped: None,
        }
    }

    /// Runs `read`.
    pub(super) fn read(&mut self, read: &GraphRead) -> Result<Finding, Unread> {
        self.reach(Access::Read, |graph| graph.read(read))
    }

    /// Runs each of `reads`.
    pub(super) fn read_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Unread> {
        self.reach(Access::Read, |graph| graph.read_each(reads))
    }

    /// Runs each of `reads`, unless they find more than `most` edges.
    pub(super) fn read_within(
        &mut self,
        reads: &[GraphRead],
        most: usize,
    ) -> Result<Option<Vec<Finding>>, Unread> {
        self.reach(Access::Read, |graph| graph.read_within(reads, most))
    }

    /// Whether the call may read `keys`, which lie beside the graph. It
    /// stops where the shard it runs on does not hold them all, as for a
    /// vertex it does not hold.
    pub(super) fn beside(&mut self, keys: &[Vec<u8>]) -> Result<(), Unread> {
        self.reach(Access::Read, |graph| held_beside(graph, all_of(keys)))
    }

    /// Whether the call may read what `windows` ask for, as
    /// [`Bounded::beside`] says of keys one by one.
    pub(super) fn windows(&mut self, windows: &[Window]) -> Result<(), Unread> {
        self.reach(Access::Read, |graph| {
            let within = |held: &Spans| {
                let mut spans = windows.iter().map(Window::span);
                spans.all(|span| held.holds(Bound::Included(span.start()), span.end().bound()))
            };
            held_beside(graph, within)
        })
    }

    /// Whether the call may write `keys`, as [`Bounded::beside`] says of
    /// those it reads.
    pub(super) fn beside_changed(&mut self, keys: &[Vec<u8>]) -> Result<(), Unread> {
        self.reach(Access::Write, |graph| held_beside(graph, all_of(keys)))
    }

    /// Has the call come to nothing, for `why`, whatever it does yet.
    pub(super) fn stop(&mut self, why: Abort) -> Unread {
        let _first = self.stopped.get_or_insert(why);
        Unread::Ungraphed
    }

    /// The vertices that carry `label`, or all.
    pub(super) fn list(
        &mut self,
        label: Option<NodeLabel>,
    ) -> Result<Option<Vec<GlobalVertexId>>, Unread> {
        self.reach(Access::Read, |graph| graph.list(label))
    }

    /// Makes `change`.
    pub(super) fn make(&mut self, change: Change) -> Result<Answer, Unread> {
        self.reach(Access::Write, |graph| graph.make(change))
    }

    /// Where a vertex near `near` goes.
    pub(super) fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Unread> {
        self.reach(Access::Write, |graph| graph.place(near))
    }

    /// Why the call cannot go on, if something stopped it.
    pub(super) fn into_stopped(self) -> Option<Abort> {
        self.stopped
    }

    /// Runs `ask` on the graph, if the call may reach it so.
    fn reach<T>(
        &mut self,
        access: Access,
        ask: impl FnOnce(&mut (dyn Graphing + Send + 'held)) -> Result<T, Abort>,
    ) -> Result<T, Unread> {
        let may = match (self.access, access) {
            (None, _) | (Some(Access::Read), Access::Write) => Err(Abort::Ungranted),
            (Some(_), _) => self.stopped.clone().map_or(Ok(()), Err),
        };
        may.and_then(|()| ask(&mut *self.graph))
            .map_err(|abort| self.stop(abort))
    }
}

/// Whether a shard's keys are all of `keys` and more.
fn all_of(keys: &[Vec<u8>]) -> impl Fn(&Spans) -> bool {
    |held| keys.iter().all(|key| held.contains(key))
}

/// That the keys of the shard of `graph` are `enough`, as far as is known
/// there.
fn held_beside(
    graph: &(dyn Graphing + Send + '_),
    enough: impl Fn(&Spans) -> bool,
) -> Result<(), Abort> {
    if graph.keys().is_none_or(enough) {
        Ok(())
    } else {
        Err(Abort::Ungraphed)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeId};
    use oleaph_graph::{EdgeIntent, Ends, Neighbors, Vgp};

    use super::*;

    #[test]
    fn where_no_graph_is_no_part_of_one_is_taken() {
        let vertex = |node| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        let ends = Ends::new(vertex(0), EdgeLabel::new(2), vertex(1));
        assert_eq!(Graphless.takes(&EdgeIntents::NONE), Ok(()));
        let part = EdgeIntents::from(EdgeIntent::link(ends));
        assert_eq!(Graphless.takes(&part), Err(Abort::Ungraphed));
        let read = GraphRead::Labels(vertex(0));
        assert_eq!(Graphless.read_each(&[read]), Err(Abort::Ungraphed));
        assert_eq!(Graphless.list(None), Err(Abort::Ungraphed));
    }

    /// A graph each of whose vertices has three edges, and what was read of
    /// it.
    struct Counted(Vec<GraphRead>);

    impl Graphing for Counted {
        fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
            self.0.push(*read);
            Ok(Ok(Found::Degree(3)))
        }

        fn list(&mut self, label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
            Graphless.list(label)
        }

        fn make(&mut self, change: Change) -> Result<Answer, Abort> {
            Graphless.make(change)
        }

        fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Abort> {
            Graphless.place(near)
        }

        fn touched(&self) -> &Touched {
            static NOTHING: Touched = Touched::NONE;
            &NOTHING
        }
    }

    #[test]
    fn edges_past_the_most_are_counted_and_not_read() {
        let vertex = GlobalVertexId::new(Vgp::new(1), NodeId::new(0));
        let of = Neighbors::new(vertex, EdgeLabel::new(2), Direction::Outgoing);
        let reads = [GraphRead::Edges(of), GraphRead::Edges(of)];
        let mut graph = Counted(Vec::new());
        assert_eq!(graph.read_within(&reads, 5), Ok(None));
        let degree = GraphRead::Degree(of);
        assert_eq!(graph.0, [degree, degree]);
        graph.0.clear();
        let found = graph.read_within(&reads, 6);
        assert!(matches!(found, Ok(Some(_))), "{found:?}");
        let [one, other] = reads;
        assert_eq!(graph.0, [degree, degree, one, other]);
    }
}
