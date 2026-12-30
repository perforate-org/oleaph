//! A read of a vertex, from its partition's graph: what a replica runs on
//! its own pages, and a client on those it is shown.

use std::ops::ControlFlow;

use lara_graph::low_level::{LowLevel, NodeState};
use lara_graph::memory::{Memory, PAGE_SIZE};
use lara_graph::{Direction, EdgeLabel, Graph, NodeId, NodeLabel};

use super::contents::Columns;
use super::edges::Joined;
use super::ghosts::View;
use super::removal::Side;
use super::{Error, GHOST, Partition, contents, edges, is_vertex, neighbors_in};
use crate::found::Fans;
use crate::found::{Finding, Found};
use crate::id::{Ends, GlobalVertexId, Vgp, number};
use crate::read::Roster;
use crate::read::{Common, GraphRead, Neighbors};
use crate::refusal::Refusal;
use crate::value::EdgeValue;

/// The ghost of the vertex of another partition that a read of the edges
/// between two names. Which node it is, only the partition that made it
/// knows at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ghost {
    /// It is this node, unless whoever says so is wrong.
    Node(NodeId),
    /// There is none, or the read names no such vertex.
    Absent,
    /// Whether there is one is not known: the edges themselves tell.
    Unknown,
}

/// Why a read read nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// The graph refused it.
    Refused(Error),
    /// The node said to be a ghost is not the one of the vertex read.
    NotGhost(NodeId),
}

impl From<Error> for Unread {
    fn from(error: Error) -> Self {
        Self::Refused(error)
    }
}

/// Runs `read` in `view`, that of its vertex's partition, where `ghost` is
/// that of the vertex it names in another.
pub(crate) fn read_in<M: Memory>(
    view: View<'_, M>,
    read: &GraphRead,
    ghost: Ghost,
) -> Result<Found, Unread> {
    let graph = view.graph();
    Ok(match read {
        GraphRead::Neighbors(of) => {
            let (vertex, label) = (of.vertex(), of.label());
            Found::Neighbors(neighbors_in(view, vertex, label, of.direction())?)
        }
        GraphRead::Edges(of) => Found::Edges(edges_in(view, of)?),
        GraphRead::Degree(of) => Found::Degree(degree_in(graph, of)?),
        GraphRead::Between(ends) => Found::Between(between(view, *ends, ghost)?),
        GraphRead::Property(vertex, property) => {
            Found::Property(contents::property_of(graph, *vertex, *property)?)
        }
        GraphRead::Properties(vertex) => {
            Found::Properties(Columns::of(graph).values(graph, *vertex)?)
        }
        GraphRead::Incident(vertex, most) => {
            let most = usize::try_from(*most).unwrap_or(usize::MAX);
            Found::Incident(incident(view, *vertex, most)?)
        }
        GraphRead::Labels(vertex) => Found::Labels(contents::node_labels(graph, *vertex)?),
        GraphRead::Room(_) => Found::Room {
            next: numbered(graph),
            bytes: grown(graph),
        },
    })
}

/// How many vertices' neighbors are listed at once: enough for lara-graph to
/// have the waits of many overlap, few enough for what it listed to be near
/// still when it is read back.
const AT_ONCE: usize = 64;

/// Adds to `found` what each of `run` finds in `view`, that of their
/// vertices' partition: all of them [go with](GraphRead::goes_with) `first`,
/// the first of them.
pub(super) fn neighbors_each<M: Memory>(
    view: View<'_, M>,
    first: Neighbors,
    run: &[GraphRead],
    found: &mut Vec<Finding>,
) {
    let vgp = first.vertex().vgp();
    let graph = LowLevel::new(view.graph());
    let (mut nodes, mut ends) = (Vec::with_capacity(AT_ONCE), Vec::new());
    let mut listed = lara_graph::Neighbors::new();
    for some in run.chunks(AT_ONCE) {
        let vertices = || some.iter().filter_map(GraphRead::vertex);
        nodes.clear();
        nodes.extend(vertices().map(GlobalVertexId::node));
        graph.neighbors_each(
            &nodes,
            first.label(),
            first.direction(),
            &mut listed,
            &mut ends,
        );
        let mut start = 0_usize;
        for (vertex, end) in vertices().zip(&ends) {
            let near = (start..*end).filter_map(|at| listed.get(at));
            let near = view.vertices(vgp, end.saturating_sub(start), near);
            start = *end;
            // Checked last, as its record is near by now.
            let near = is_vertex(view.graph(), vertex).and(near);
            found.push(near.map(Found::Neighbors).map_err(Refusal::from));
        }
    }
}

/// Adds to `fans` where the edges of `label` lead in `direction` from each of
/// `run`, vertices of `view`'s partition.
pub(super) fn fans_in<M: Memory>(
    view: View<'_, M>,
    run: &[GlobalVertexId],
    (label, direction): (EdgeLabel, Direction),
    fans: &mut Fans,
) -> Result<(), Error> {
    let Some(vgp) = run.first().map(|vertex| vertex.vgp()) else {
        return Ok(());
    };
    let graph = LowLevel::new(view.graph());
    let (mut nodes, mut ends) = (Vec::with_capacity(AT_ONCE), Vec::new());
    let mut listed = lara_graph::Neighbors::new();
    for some in run.chunks(AT_ONCE) {
        nodes.clear();
        nodes.extend(some.iter().map(|vertex| vertex.node()));
        graph.neighbors_each(&nodes, label, direction, &mut listed, &mut ends);
        let mut start = 0_usize;
        for (vertex, end) in some.iter().zip(&ends) {
            // Checked last, as its record is near by now.
            is_vertex(view.graph(), *vertex)?;
            let near = (start..*end).filter_map(|at| listed.get(at));
            fans.try_push(near.map(|node| view.vertex(vgp, node)))?;
            start = *end;
        }
    }
    Ok(())
}

/// Adds to `found` what each of `run` has of properties in `graph`, that of
/// the partition of all of them.
pub(super) fn properties_each<M: Memory>(
    graph: &Graph<M>,
    run: &[GraphRead],
    found: &mut Vec<Finding>,
) {
    let columns = Columns::of(graph);
    let vertices = run.iter().filter_map(GraphRead::vertex);
    found.extend(vertices.map(|vertex| {
        let values = columns.values(graph, vertex);
        values.map(Found::Properties).map_err(Refusal::from)
    }));
}

/// As [`neighbors_each`], for the edges of each of `run`, with what they
/// carry.
pub(super) fn edges_each<M: Memory>(
    view: View<'_, M>,
    first: Neighbors,
    run: &[GraphRead],
    found: &mut Vec<Finding>,
) {
    let vgp = first.vertex().vgp();
    let vertices = run.iter().filter_map(GraphRead::vertex);
    let nodes: Vec<_> = vertices.map(GlobalVertexId::node).collect();
    let (label, direction) = (first.label(), first.direction());
    let graph = LowLevel::new(view.graph());
    let kind = graph.kind(label);
    // One list for all to gather in: how long each is shows at its end.
    let mut listed = Vec::new();
    graph.edges_each(&nodes, label, direction, |node, mut edges| {
        let mut list = || {
            is_vertex(view.graph(), GlobalVertexId::new(vgp, node))?;
            listed.clear();
            while let Some((other, value)) = edges.next_edge() {
                listed.push((view.vertex(vgp, other)?, EdgeValue::carried(kind, value)));
            }
            Ok(Found::Edges(listed.clone()))
        };
        found.push(list().map_err(|error: Error| error.into()));
    });
}

/// Adds to `listed` the vertices of `graph`, partition `vgp`'s, that `roster`
/// asks for and `keeps` holds of, ascending, until it holds the most.
pub(super) fn list_in<M: Memory>(
    graph: &Graph<M>,
    vgp: Vgp,
    roster: &Roster,
    keeps: impl Fn(GlobalVertexId) -> bool,
    listed: &mut Vec<GlobalVertexId>,
) {
    let from = number((*roster.vertices().start()).max(vgp.first()).node());
    let mut list = |node| {
        let vertex = GlobalVertexId::new(vgp, node);
        listed.extend(keeps(vertex).then_some(vertex));
        if listed.len() >= roster.most() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let graph_in = LowLevel::new(graph);
    let _full = match roster.label() {
        // Those that carry it are no vertices.
        Some(GHOST) => None,
        Some(label) => {
            let after = from.checked_sub(1).map(NodeId::new);
            graph_in.visit_nodes_with_label(label, after, list)
        }
        None => {
            let is_live = |node: &NodeId| {
                graph_in.node_state(*node) == Ok(NodeState::Live)
                    && graph.has_node_label(*node, GHOST) == Ok(false)
            };
            let live = (from..numbered(graph)).map(NodeId::new).filter(is_live);
            { live }.try_for_each(&mut list).break_value()
        }
    };
}

/// How many vertices of `graph` carry `label`, or how many it has without one.
pub(super) fn count_in<M: Memory>(graph: &Graph<M>, label: Option<NodeLabel>) -> u64 {
    match label {
        // Those that carry it are no vertices.
        Some(GHOST) => 0,
        Some(label) => graph.node_label_count(label).into(),
        None => {
            let live = u64::try_from(graph.live_node_count()).unwrap_or(u64::MAX);
            live.saturating_sub(graph.node_label_count(GHOST).into())
        }
    }
}

/// How many nodes `graph` numbered: what it numbers the next with.
pub(super) fn numbered<M: Memory>(graph: &Graph<M>) -> u32 {
    u32::try_from(graph.node_count()).unwrap_or(u32::MAX)
}

/// The bytes `graph` takes.
pub(super) fn grown<M: Memory>(graph: &Graph<M>) -> u64 {
    let pages = LowLevel::new(graph).memory().size();
    pages.saturating_mul(PAGE_SIZE)
}

/// What [`Partitions::edges_directed`] reads.
pub(super) fn edges_in<M: Memory>(
    view: View<'_, M>,
    of: &Neighbors,
) -> Result<Vec<(GlobalVertexId, Option<EdgeValue>)>, Error> {
    let vertex = of.vertex();
    is_vertex(view.graph(), vertex)?;
    let named = |node, value| Ok((view.vertex(vertex.vgp(), node)?, value));
    let (label, direction) = (of.label(), of.direction());
    edges::directed(view.graph(), vertex.node(), label, direction, named)
}

/// What [`Partitions::degree`] reads, from the graph alone.
pub(super) fn degree_in<M: Memory>(graph: &Graph<M>, of: &Neighbors) -> Result<u32, Error> {
    is_vertex(graph, of.vertex())?;
    Ok(graph.degree(of.vertex().node(), of.label(), of.direction()))
}

/// Some of the edges of `vertex` in `view`, its partition's: `most` of
/// them, or all it has, each once.
fn incident<M: Memory>(
    view: View<'_, M>,
    vertex: GlobalVertexId,
    most: usize,
) -> Result<Vec<Ends>, Error> {
    let graph = view.graph();
    is_vertex(graph, vertex)?;
    let node = vertex.node();
    let mut found = Vec::new();
    for (label, direction) in edges::kinds(graph, node) {
        let mut edges = LowLevel::new(graph).iter_values(node, label, direction);
        while found.len() < most
            && let Some((other, _)) = edges.next_edge()
        {
            let side = Side::new(label, direction, view.vertex(vertex.vgp(), other)?);
            // A loop is one edge, though its vertex has both ends.
            found.extend(side.is_first(vertex).then(|| side.ends(vertex)));
        }
    }
    Ok(found)
}

/// What [`Partitions::edges_between`] reads, from `view` and `ghost`, that
/// of the vertex the edges enter if it is of another partition.
fn between<M: Memory>(
    view: View<'_, M>,
    ends: Ends,
    ghost: Ghost,
) -> Result<Vec<Option<EdgeValue>>, Unread> {
    let graph = view.graph();
    let (from, to) = (ends.from(), ends.to());
    is_vertex(graph, from)?;
    let node = match ghost {
        // The edges to a ghost are of the vertex it stands for.
        _ if to.vgp() == from.vgp() && is_vertex(graph, to) == Err(Error::Ghost(to)) => {
            return Ok(Vec::new());
        }
        _ if to.vgp() == from.vgp() => to.node(),
        Ghost::Node(node) => {
            // A vertex has one ghost in a partition, so its edges are all of
            // those there are. A node that is not there is not it either:
            // that says nothing of the edges.
            if view.vertex(from.vgp(), node) != Ok(to) {
                return Err(Unread::NotGhost(node));
            }
            node
        }
        Ghost::Absent => return Ok(Vec::new()),
        Ghost::Unknown => {
            let leaving = Neighbors::new(from, ends.label(), Direction::Outgoing);
            let edges = edges_in(view, &leaving)?.into_iter();
            let between = edges.filter(|(other, _)| *other == to);
            let mut values: Vec<_> = between.map(|(_, value)| value).collect();
            values.sort_unstable();
            return Ok(values);
        }
    };
    let joined = Joined::new(from.node(), ends.label(), node);
    Ok(edges::values(graph, joined))
}

/// How many times as many edges one of two vertices of different partitions
/// has to have for those of the other to be looked up among them.
///
/// On a node, whose graph the processor's caches hold little of, to look one
/// up costs about as much as to list and sort eight. In `benches/common`,
/// where they hold all that is read, it is about four.
const LOOKUP_RATIO: u32 = 16;

/// How to tell what two vertices of different partitions share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// List the edges of both.
    List,
    /// Look the edges of the first up among those of the second.
    LookUp,
    /// Look the edges of the second up among those of the first.
    LookUpBack,
}

impl Way {
    /// The one that costs the least for vertices with `one` edge and
    /// `other`.
    const fn of(one: u32, other: u32) -> Self {
        if one.saturating_mul(LOOKUP_RATIO) <= other {
            Self::LookUp
        } else if other.saturating_mul(LOOKUP_RATIO) <= one {
            Self::LookUpBack
        } else {
            Self::List
        }
    }
}

/// What `common` finds, each vertex once, ascending: `held` are the
/// partitions of its two vertices, in their order.
///
/// Two vertices of one partition are nodes of one graph, which intersects
/// their edges itself: a vertex of another partition has one ghost there, so
/// the nodes shared are the vertices shared. Those of two partitions have no
/// node in common, and are told by the vertices behind the nodes.
pub(super) fn shared<M: Memory>(
    held: [&Partition<M>; 2],
    common: &Common,
) -> Result<Vec<GlobalVertexId>, Error> {
    let [one, other] = common.of();
    let [near, far] = held;
    if one.vgp() == other.vgp() {
        return shared_within(near, common);
    }
    let [first, second] = common.reads();
    let few = degree_in(&near.graph, &first)?;
    let many = degree_in(&far.graph, &second)?;
    match Way::of(few, many) {
        Way::List => Ok(Common::among(listed(near, &first)?, listed(far, &second)?)),
        Way::LookUp => Ok(looked_up(listed(near, &first)?, far, &second)),
        Way::LookUpBack => Ok(looked_up(listed(far, &second)?, near, &first)),
    }
}

/// What `common` finds, both of whose vertices are of `partition`.
fn shared_within<M: Memory>(
    partition: &Partition<M>,
    common: &Common,
) -> Result<Vec<GlobalVertexId>, Error> {
    let ([one, other], step) = (common.of(), common.step());
    partition.vertex(one)?;
    partition.vertex(other)?;
    let mut nodes = Vec::new();
    LowLevel::new(&partition.graph).common_neighbors_into(
        one.node(),
        other.node(),
        step.label(),
        step.direction(),
        &mut nodes,
    );
    let view = partition.view();
    let mut shared = view.vertices(one.vgp(), nodes.len(), nodes.into_iter())?;
    shared.sort_unstable();
    Ok(shared)
}

/// Those of `few` that `many`, of `partition`, finds too: each once,
/// ascending.
fn looked_up<M: Memory>(
    mut few: Vec<GlobalVertexId>,
    partition: &Partition<M>,
    many: &Neighbors,
) -> Vec<GlobalVertexId> {
    let graph = LowLevel::new(&partition.graph);
    let (from, label, direction) = (many.vertex(), many.label(), many.direction());
    few.sort_unstable();
    few.dedup();
    let mut values = Vec::new();
    few.retain(|vertex| {
        values.clear();
        let node = partition.node(from.vgp(), *vertex);
        node.is_some_and(|node| {
            graph.edges_between(from.node(), node, label, direction, &mut values) > 0
        })
    });
    few
}

/// The vertices that `read` finds in `partition`.
fn listed<M: Memory>(
    partition: &Partition<M>,
    read: &Neighbors,
) -> Result<Vec<GlobalVertexId>, Error> {
    neighbors_in(
        partition.view(),
        read.vertex(),
        read.label(),
        read.direction(),
    )
}

#[cfg(test)]
mod tests {
    use super::Way;

    #[test]
    fn the_edges_of_a_vertex_with_far_fewer_are_looked_up() {
        for (one, other, way) in [
            (5, 79, Way::List),
            (5, 80, Way::LookUp),
            (79, 5, Way::List),
            (80, 5, Way::LookUpBack),
            (0, 0, Way::LookUp),
            (u32::MAX, u32::MAX, Way::LookUp),
        ] {
            assert_eq!(Way::of(one, other), way, "{one} and {other}");
        }
    }
}
