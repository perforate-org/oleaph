//! A read of a vertex, from its tract's graph: what a replica runs on
//! its own pages, and a client on those it is shown.

use std::ops::{ControlFlow, RangeInclusive};

use lara_graph::low_level::LowLevel;
use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};

use super::removal::Side;
use super::tract::contents::Columns;
use super::tract::edges::Joined;
use super::tract::names::{Found as At, Here, View};
use super::{Error, GHOST, contents, edges, neighbors_in};
use crate::found::Fans;
use crate::found::{Finding, Found};
use crate::id::{Ends, GlobalVertexId};
use crate::read::Roster;
use crate::read::{Common, GraphRead, Neighbors};
use crate::refusal::Refusal;
use crate::value::EdgeValue;

/// Why a read read nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// The graph refused it.
    Refused(Error),
    /// The graph alone does not tell.
    Untold,
}

impl From<Error> for Unread {
    fn from(error: Error) -> Self {
        Self::Refused(error)
    }
}

impl From<Unread> for Refusal {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Refused(error) => error.into(),
            // Whoever holds the graph can tell all of it.
            Unread::Untold => Self::Absent,
        }
    }
}

/// How much memory the edges may take yet that are read at once. Whoever asks
/// for them counts them only once it has them.
#[derive(Debug)]
pub(crate) struct Allowance(usize);

/// 256 MiB: half of what a query may hold, as it has them twice while it makes
/// of them what it goes on with.
impl Default for Allowance {
    fn default() -> Self {
        Self(1 << 28)
    }
}

impl Allowance {
    /// Takes the memory for `many` edges, each of which is a `T`. Nothing is
    /// left when that is too much.
    pub(super) fn take<T>(&mut self, many: usize) -> Result<(), Error> {
        let left = self.0.checked_sub(many.saturating_mul(size_of::<T>()));
        self.0 = left.unwrap_or_default();
        left.map(|_| ()).ok_or(Error::TooMuch)
    }

    /// How many more edges it allows, each of which is a `T`.
    fn most<T>(&self) -> usize {
        self.0.checked_div(size_of::<T>()).unwrap_or(usize::MAX)
    }
}

/// An edge as it is found with what it carries.
type Carrying = (GlobalVertexId, Option<EdgeValue>);

/// Runs `read` in `view`, that of its vertex's tract, for no more edges than
/// `left` allows.
pub(crate) fn read_in<M: Memory>(
    view: View<'_, M>,
    read: &GraphRead,
    left: &mut Allowance,
) -> Result<Found, Unread> {
    let graph = view.graph();
    Ok(match read {
        GraphRead::Neighbors(of) => {
            let (vertex, label) = (of.vertex(), of.label());
            let step = (label, of.direction());
            Found::Neighbors(neighbors_in((view, left), vertex, step)?)
        }
        GraphRead::Edges(of) => Found::Edges(edges_in((view, left), of)?),
        GraphRead::Degree(of) => Found::Degree(degree_in(view, of)?),
        GraphRead::Between(ends) => {
            let between = between(view, *ends)?;
            left.take::<Option<EdgeValue>>(between.len())?;
            Found::Between(between)
        }
        GraphRead::Property(vertex, property) => {
            contents::check_reserved(Some(*property))?;
            Found::Property(contents::property_of(
                graph,
                view.here(*vertex)?,
                *property,
            )?)
        }
        GraphRead::Properties(vertex) => {
            Found::Properties(Columns::of(graph).values(graph, view.here(*vertex)?)?)
        }
        GraphRead::Incident(vertex, most) => {
            let most = usize::try_from(*most).unwrap_or(usize::MAX);
            // One more than it allows tells that they are too many.
            let most = most.min(left.most::<Ends>().saturating_add(1));
            let incident = incident(view, view.here(*vertex)?, most)?;
            left.take::<Ends>(incident.len())?;
            Found::Incident(incident)
        }
        GraphRead::Labels(vertex) => {
            Found::Labels(contents::node_labels(graph, view.here(*vertex)?)?)
        }
        GraphRead::Room(vgp) => {
            let names = view.names().ok_or(Unread::Untold)?;
            Found::Room {
                next: names.next(*vgp),
                bytes: names.weight(*vgp),
            }
        }
    })
}

/// How many vertices' neighbors are listed at once: enough for lara-graph to
/// have the waits of many overlap, few enough for what it listed to be near
/// still when it is read back.
const AT_ONCE: usize = 64;

/// Adds to `found` what each of `run` finds in `view`, that of their
/// vertices' tract: all of them [go with](GraphRead::goes_with) `first`,
/// the first of them. Those are refused that `left` does not allow.
pub(super) fn neighbors_each<M: Memory>(
    (view, left): (View<'_, M>, &mut Allowance),
    first: Neighbors,
    run: &[GraphRead],
    found: &mut Vec<Finding>,
) {
    let graph = LowLevel::new(view.graph());
    let (mut nodes, mut ends) = (Vec::with_capacity(AT_ONCE), Vec::new());
    let mut listed = lara_graph::Neighbors::new();
    for some in run.chunks(AT_ONCE) {
        let vertices = some.iter().filter_map(GraphRead::vertex);
        nodes.clear();
        nodes.extend(vertices.clone().map(|vertex| view.seek(vertex)));
        graph.neighbors_each(
            &nodes,
            first.label(),
            first.direction(),
            &mut listed,
            &mut ends,
        );
        let mut start = 0_usize;
        for ((vertex, node), end) in vertices.zip(&nodes).zip(&ends) {
            let many = end.saturating_sub(start);
            let fits = left.take::<GlobalVertexId>(many);
            let near = fits.and_then(|()| {
                let near = (start..*end).filter_map(|at| listed.get(at));
                view.vertices(many, near)
            });
            start = *end;
            // Checked last, as its record is near by now.
            let near = view.check(vertex, *node).and(near);
            found.push(near.map(Found::Neighbors).map_err(Refusal::from));
        }
    }
}

/// Adds to `fans` where the edges of `label` lead in `direction` from each of
/// `run`, vertices of `view`'s tract, as far as `left` allows.
pub(super) fn fans_in<M: Memory>(
    (view, left): (View<'_, M>, &mut Allowance),
    run: &[GlobalVertexId],
    (label, direction): (EdgeLabel, Direction),
    fans: &mut Fans,
) -> Result<(), Error> {
    let graph = LowLevel::new(view.graph());
    let (mut nodes, mut ends) = (Vec::with_capacity(AT_ONCE), Vec::new());
    let mut listed = lara_graph::Neighbors::new();
    for some in run.chunks(AT_ONCE) {
        nodes.clear();
        nodes.extend(some.iter().map(|vertex| view.seek(*vertex)));
        graph.neighbors_each(&nodes, label, direction, &mut listed, &mut ends);
        let mut start = 0_usize;
        for ((vertex, node), end) in some.iter().zip(&nodes).zip(&ends) {
            // Checked last, as its record is near by now.
            let _here = view.check(*vertex, *node)?;
            left.take::<GlobalVertexId>(end.saturating_sub(start))?;
            let near = (start..*end).filter_map(|at| listed.get(at));
            fans.try_push(near.map(|other| view.vertex(other)))?;
            start = *end;
        }
    }
    Ok(())
}

/// Adds to `found` what each of `run` has of properties in `view`, that of
/// the tract of all of them.
pub(super) fn properties_each<M: Memory>(
    view: View<'_, M>,
    run: &[GraphRead],
    found: &mut Vec<Finding>,
) {
    let graph = view.graph();
    let columns = Columns::of(graph);
    let vertices = run.iter().filter_map(GraphRead::vertex);
    found.extend(vertices.map(|vertex| {
        let values = view.here(vertex);
        let values = values.and_then(|here| columns.values(graph, here));
        values.map(Found::Properties).map_err(Refusal::from)
    }));
}

/// As [`neighbors_each`], for the edges of each of `run`, with what they
/// carry.
pub(super) fn edges_each<M: Memory>(
    (view, left): (View<'_, M>, &mut Allowance),
    first: Neighbors,
    run: &[GraphRead],
    found: &mut Vec<Finding>,
) {
    let mut vertices = run.iter().filter_map(GraphRead::vertex);
    let nodes: Vec<_> = vertices.clone().map(|vertex| view.seek(vertex)).collect();
    let (label, direction) = (first.label(), first.direction());
    let graph = LowLevel::new(view.graph());
    let kind = graph.kind(label);
    // One list for all to gather in: how long each is shows at its end.
    let mut listed = Vec::new();
    graph.edges_each(&nodes, label, direction, |node, mut edges| {
        // It tells of each in turn.
        let Some(vertex) = vertices.next() else {
            return;
        };
        let mut list = || {
            let _here = view.check(vertex, node)?;
            listed.clear();
            while let Some((other, value)) = edges.next_edge() {
                left.take::<Carrying>(1)?;
                listed.push((view.vertex(other)?, EdgeValue::carried(kind, value)));
            }
            Ok(Found::Edges(listed.clone()))
        };
        found.push(list().map_err(|error: Error| error.into()));
    });
}

/// The first vertices `roster` asks for that `keeps` holds of, ascending, of
/// those that live in the tracts of `views`, which go ascending.
pub(super) fn list_in<'a, M: Memory + 'a>(
    views: impl IntoIterator<Item = View<'a, M>>,
    roster: &Roster,
    keeps: impl Fn(GlobalVertexId) -> bool,
) -> Vec<GlobalVertexId> {
    let mut listed = Vec::new();
    for view in views {
        let left = roster.most().saturating_sub(listed.len());
        let ids = roster.vertices();
        match roster.label() {
            None => {
                let vertices = view.vertices_in(&ids).map(|(vertex, _)| vertex);
                listed.extend(vertices.filter(|vertex| keeps(*vertex)).take(left));
            }
            Some(label) => {
                if is_rare(view, roster, label) {
                    let mut few = with_label(view, label);
                    few.retain(|vertex| ids.contains(vertex) && keeps(*vertex));
                    few.sort_unstable();
                    listed.extend(few.into_iter().take(left));
                } else {
                    let vertices = carrying(view, &ids, label);
                    listed.extend(vertices.filter(|vertex| keeps(*vertex)).take(left));
                }
            }
        }
    }
    listed
}

/// The vertices of `ids` in `view` that carry `label`, ascending.
fn carrying<'a, M: Memory>(
    view: View<'a, M>,
    ids: &RangeInclusive<GlobalVertexId>,
    label: NodeLabel,
) -> impl Iterator<Item = GlobalVertexId> + use<'a, M> {
    let vertices = view.vertices_in(ids);
    let carries = move |node| view.graph().has_node_label(node, label) == Ok(true);
    vertices.filter_map(move |(vertex, node)| carries(node).then_some(vertex))
}

/// Whether so few nodes of `view` carry `label` that all of them are found and
/// sorted sooner than the first ones are among the vertices of `roster`, one
/// after another.
fn is_rare<M: Memory>(view: View<'_, M>, roster: &Roster, label: NodeLabel) -> bool {
    let few = u64::from(view.graph().node_label_count(label));
    let all = view
        .names()
        .map_or(0, |names| names.count(&roster.partitions()));
    // About `all / few` are looked at for each one found.
    let most = u64::try_from(roster.most()).unwrap_or(u64::MAX);
    few.saturating_mul(few) < all.saturating_mul(most.min(few))
}

/// Every vertex that lives in `view` and carries `label`.
pub(super) fn with_label<M: Memory>(view: View<'_, M>, label: NodeLabel) -> Vec<GlobalVertexId> {
    let mut found = Vec::new();
    if label == GHOST {
        // Those that carry it are no vertices.
        return found;
    }
    let graph = LowLevel::new(view.graph());
    let _all = graph.visit_nodes_with_label(label, None, |node| {
        let vertex = view.vertex(node).ok();
        found.extend(vertex.filter(|vertex| view.tract().contains(vertex.vgp())));
        ControlFlow::<()>::Continue(())
    });
    found
}

/// How many vertices of `view` that `roster` asks for live there, however many
/// it wants at most.
pub(super) fn count_in<M: Memory>(view: View<'_, M>, roster: &Roster) -> u64 {
    let Some(names) = view.names() else {
        return 0;
    };
    let vgps = roster.partitions();
    let Some(label) = roster.label() else {
        return names.count(&vgps);
    };
    if label == GHOST {
        // Those that carry it are no vertices.
        return 0;
    }
    let tract = view.tract();
    if vgps.contains(&tract.first()) && vgps.contains(&tract.last()) {
        let of_others = if names.is_apart() {
            let nodes = names.away();
            let carries = |node: &NodeId| view.graph().has_node_label(*node, label) == Ok(true);
            u64::try_from(nodes.filter(carries).count()).unwrap_or(u64::MAX)
        } else {
            0
        };
        let all = u64::from(view.graph().node_label_count(label));
        return all.saturating_sub(of_others);
    }
    let ids = vgps.start().first()..=GlobalVertexId::new(*vgps.end(), NodeId::new(u32::MAX));
    let count = carrying(view, &ids, label).count();
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// What [`Partitions::edges_directed`] reads.
pub(super) fn edges_in<M: Memory>(
    (view, left): (View<'_, M>, &mut Allowance),
    of: &Neighbors,
) -> Result<Vec<Carrying>, Error> {
    let here = view.here(of.vertex())?;
    let named = |node, value| Ok((view.vertex(node)?, value));
    let (label, direction) = (of.label(), of.direction());
    let many = view.graph().degree(here.node(), label, direction);
    left.take::<Carrying>(usize::try_from(many).unwrap_or(usize::MAX))?;
    edges::directed(view.graph(), here.node(), label, direction, named)
}

/// What [`Partitions::degree`] reads.
pub(super) fn degree_in<M: Memory>(view: View<'_, M>, of: &Neighbors) -> Result<u32, Error> {
    let node = view.here(of.vertex())?.node();
    Ok(view.graph().degree(node, of.label(), of.direction()))
}

/// Whether `vertex` lives in `view` and has an edge there.
pub(super) fn is_tied<M: Memory>(view: View<'_, M>, vertex: GlobalVertexId) -> bool {
    let here = view.here(vertex);
    here.is_ok_and(|here| !edges::kinds(view.graph(), here.node()).is_empty())
}

/// Some of the edges of the vertex `here` in `view`, its tract's: `most`
/// of them, or all it has, each once.
fn incident<M: Memory>(view: View<'_, M>, here: Here, most: usize) -> Result<Vec<Ends>, Error> {
    let graph = view.graph();
    let (vertex, node) = (here.vertex(), here.node());
    let mut found = Vec::new();
    for (label, direction) in edges::kinds(graph, node) {
        let mut edges = LowLevel::new(graph).iter_values(node, label, direction);
        while found.len() < most
            && let Some((other, _)) = edges.next_edge()
        {
            let side = Side::new(label, direction, view.vertex(other)?);
            // A loop is one edge, though its vertex has both ends.
            found.extend(side.is_first(vertex).then(|| side.ends(vertex)));
        }
    }
    Ok(found)
}

/// What [`Partitions::edges_between`] reads, from `view`.
fn between<M: Memory>(view: View<'_, M>, ends: Ends) -> Result<Vec<Option<EdgeValue>>, Unread> {
    let (from, to) = (view.here(ends.from())?, ends.to());
    match view.find(to) {
        At::Node(node) => {
            // A vertex has one node in a graph, so its edges are all of those
            // there are. A node that is not it says nothing of them.
            if view.vertex(node) != Ok(to) {
                return Err(Unread::Untold);
            }
            let joined = Joined::new(from.node(), ends.label(), node);
            Ok(edges::values(view.graph(), joined))
        }
        At::Nowhere => Ok(Vec::new()),
        At::Untold => {
            let leaving = Neighbors::new(ends.from(), ends.label(), Direction::Outgoing);
            let edges = edges_in((view, &mut Allowance::default()), &leaving)?.into_iter();
            let between = edges.filter(|(other, _)| *other == to);
            let mut values: Vec<_> = between.map(|(_, value)| value).collect();
            values.sort_unstable();
            Ok(values)
        }
    }
}

/// How many times as many edges one of two vertices of different graphs
/// has to have for those of the other to be looked up among them.
///
/// On a node, whose graph the processor's caches hold little of, to look one
/// up costs about as much as to list and sort eight. In `benches/common`,
/// where they hold all that is read, it is about four.
const LOOKUP_RATIO: u32 = 16;

/// How to tell what two vertices of different graphs share.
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
/// views of the tracts of its two vertices, in their order.
///
/// Two vertices of one tract are nodes of one graph, which intersects their
/// edges itself: a vertex has one node there, so the nodes shared are the
/// vertices shared. Those of two tracts have no node in common, and are told
/// by the vertices behind the nodes.
pub(super) fn shared<M: Memory>(
    held: [View<'_, M>; 2],
    common: &Common,
) -> Result<Vec<GlobalVertexId>, Error> {
    let [near, far] = held;
    if near.tract() == far.tract() {
        return shared_within(near, common);
    }
    let [first, second] = common.reads();
    let few = degree_in(near, &first)?;
    let many = degree_in(far, &second)?;
    match Way::of(few, many) {
        Way::List => Ok(Common::among(listed(near, &first)?, listed(far, &second)?)),
        Way::LookUp => looked_up(listed(near, &first)?, far, &second),
        Way::LookUpBack => looked_up(listed(far, &second)?, near, &first),
    }
}

/// What `common` finds, both of whose vertices are of `view`'s tract.
fn shared_within<M: Memory>(
    view: View<'_, M>,
    common: &Common,
) -> Result<Vec<GlobalVertexId>, Error> {
    let ([one, other], step) = (common.of(), common.step());
    let (one, other) = (view.here(one)?, view.here(other)?);
    let mut nodes = Vec::new();
    LowLevel::new(view.graph()).common_neighbors_into(
        one.node(),
        other.node(),
        step.label(),
        step.direction(),
        &mut nodes,
    );
    let mut shared = view.vertices(nodes.len(), nodes.into_iter())?;
    shared.sort_unstable();
    Ok(shared)
}

/// Those of `few` that `many`, of `view`'s tract, finds too: each once,
/// ascending.
fn looked_up<M: Memory>(
    mut few: Vec<GlobalVertexId>,
    view: View<'_, M>,
    many: &Neighbors,
) -> Result<Vec<GlobalVertexId>, Error> {
    let graph = LowLevel::new(view.graph());
    let (label, direction) = (many.label(), many.direction());
    let from = view.here(many.vertex())?.node();
    few.sort_unstable();
    few.dedup();
    let mut values = Vec::new();
    few.retain(|vertex| {
        values.clear();
        let At::Node(node) = view.find(*vertex) else {
            return false;
        };
        graph.edges_between(from, node, label, direction, &mut values) > 0
    });
    Ok(few)
}

/// The vertices that `read` finds in `view`.
fn listed<M: Memory>(view: View<'_, M>, read: &Neighbors) -> Result<Vec<GlobalVertexId>, Error> {
    let step = (read.label(), read.direction());
    neighbors_in((view, &mut Allowance::default()), read.vertex(), step)
}

#[cfg(test)]
mod tests {
    use super::{Allowance, Carrying, Way, count_in, is_rare};
    use crate::change::Change;
    use crate::found::Found;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::partitions::{Applied, Partitions};
    use crate::read::{GraphRead, Neighbors, Roster};
    use crate::refusal::Refusal;
    use crate::value::EdgeValue;
    use lara_graph::{Direction, EdgeLabel, NodeLabel};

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

    #[test]
    fn a_label_of_few_is_rare() {
        let mut held: Partitions = Partitions::default();
        let [few, many, some] = [1, 2, 3].map(NodeLabel::new);
        for at in 0..100 {
            let labels = match at {
                7 => vec![few, many],
                10..20 => vec![some, many],
                _ => vec![many],
            };
            let vgp = Vgp::new(0);
            let _added = held.apply(&Change::AddNode { vgp, labels }).unwrap();
        }
        let view = held.view(Vgp::new(0)).unwrap();
        let rare = |label, most| {
            let roster = Roster::new(Some(label), Vgp::new(0)..=Vgp::new(0), most);
            is_rare(view, &roster, label)
        };
        assert!(rare(few, 10), "one of a hundred");
        assert!(!rare(many, 10), "all of them");
        assert!(rare(some, 2), "ten, sooner than two are found");
        assert!(!rare(some, 1), "but not than one is");
    }

    #[test]
    fn those_of_some_partitions_are_counted_without_the_others() {
        let mut held: Partitions = Partitions::default();
        let label = NodeLabel::new(1);
        for (vgp, count) in [(3, 1), (4, 2), (5, 4)] {
            for _ in 0..count {
                let (vgp, labels) = (Vgp::new(vgp), vec![label]);
                let _added = held.apply(&Change::AddNode { vgp, labels }).unwrap();
            }
        }
        held.cut(Vgp::new(3)).unwrap();
        held.cut(Vgp::new(6)).unwrap();
        let view = held.view(Vgp::new(3)).unwrap();
        for (first, last, count) in [(3, 5, 7), (0, 9, 7), (3, 4, 3), (4, 5, 6), (4, 4, 2)] {
            let vgps = Vgp::new(first)..=Vgp::new(last);
            let roster = Roster::new(Some(label), vgps, 1);
            assert_eq!(count_in(view, &roster), count, "{first} to {last}");
        }
    }

    /// A graph where `one` of two vertices has four edges to the other.
    fn four_edges() -> (Partitions, [GlobalVertexId; 2]) {
        let mut held: Partitions = Partitions::default();
        let ends = [3, 3].map(|vgp| {
            let (vgp, labels) = (Vgp::new(vgp), Vec::new());
            match held.apply(&Change::AddNode { vgp, labels }) {
                Ok(Applied::Added(vertex)) => vertex,
                other => panic!("{other:?}"),
            }
        });
        for _ in 0..4 {
            let edge = Ends::new(ends[0], LABEL, ends[1]);
            let _linked = held.apply(&Change::AddEdge(edge)).unwrap();
        }
        (held, ends)
    }

    const LABEL: EdgeLabel = EdgeLabel::new(1);
    const OUT: Direction = Direction::Outgoing;

    //= docs/protection.md#memory-for-requests
    //# The edges that a query goes along count as well, and it reads at most
    //# 256 MiB of them at a time.
    #[test]
    fn no_more_edges_are_read_at_once_than_there_is_memory_for() {
        let (held, [one, other]) = four_edges();
        let of = Neighbors::new(one, LABEL, OUT);
        let reads = [
            (GraphRead::Neighbors(of), size_of::<GlobalVertexId>()),
            (GraphRead::Edges(of), size_of::<Carrying>()),
            (
                GraphRead::Between(Ends::new(one, LABEL, other)),
                size_of::<Option<EdgeValue>>(),
            ),
            (GraphRead::Incident(one, u32::MAX), size_of::<Ends>()),
        ];
        for (read, each) in reads {
            let (all, twice) = (each * 4, [read, read]);
            let found = held.read(&read);
            assert!(found.is_ok(), "{found:?}");
            let fits = held.read_within(&read, &mut Allowance(all));
            assert_eq!(fits, found, "{read:?}");
            let refused = held.read_within(&read, &mut Allowance(all - 1));
            assert_eq!(refused, Err(Refusal::TooMuch), "{read:?}");
            let fit = held.each_within(&twice, &mut Allowance(all * 2));
            assert_eq!(fit, [found.clone(), found.clone()], "{read:?}");
            let one_fits = held.each_within(&twice, &mut Allowance(all * 2 - 1));
            assert_eq!(one_fits, [found, Err(Refusal::TooMuch)], "{read:?}");
        }
        assert_eq!(Allowance::default().0, 256 << 20);
        // One that wants few is not refused for those it leaves.
        let few = GraphRead::Incident(one, 2);
        let fits = held.read_within(&few, &mut Allowance(size_of::<Ends>() * 2));
        assert!(matches!(fits, Ok(Found::Incident(two)) if two.len() == 2));
    }

    #[test]
    fn no_more_fans_are_read_at_once_than_there_is_memory_for() {
        let (held, [one, _]) = four_edges();
        let all = size_of::<GlobalVertexId>() * 8;
        let fans = |left| held.fans_within(&[one, one], (LABEL, OUT), &mut Allowance(left));
        assert_eq!(fans(all), held.fans(&[one, one], LABEL, OUT));
        assert_eq!(fans(all - 1), Err(Refusal::TooMuch));
    }
}
