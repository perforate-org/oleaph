//! The edges that a query reads of the graph, which count as long as it holds
//! them.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use lara_graph::{Direction, EdgeLabel};
use oleaph_graph::{
    EdgeValue, EdgesBetween, EdgesDirected, Ends, GlobalVertexId, Incident, Neighbors, Refusal,
};
use oleaph_shares::{Full, Lease};

use crate::catalog::layout::Bond;
use crate::catalog::numbers::Form;
use crate::plan::{Along, Taken};
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::graph::Graph;

/// One way to take an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::run) enum Way {
    Out,
    In,
    /// In, but for a loop: it is taken the other way already.
    Back,
}

impl Way {
    /// It, as the graph says it.
    pub(in crate::run) const fn direction(self) -> Direction {
        match self {
            Self::Out => Direction::Outgoing,
            Self::In | Self::Back => Direction::Incoming,
        }
    }

    /// Whether it takes `edge` from `vertex`, or the other way does that it
    /// goes with.
    fn takes(self, edge: Edge, vertex: GlobalVertexId) -> bool {
        match self {
            Self::Out => edge.from() == vertex,
            Self::In | Self::Back => edge.to() == vertex,
        }
    }

    /// The edge it takes from `vertex` to `other`, of `label`.
    fn edge(self, vertex: GlobalVertexId, label: EdgeLabel, other: GlobalVertexId) -> Option<Ends> {
        match self {
            Self::Out => Some(Ends::new(vertex, label, other)),
            Self::In => Some(Ends::new(other, label, vertex)),
            Self::Back => (other != vertex).then(|| Ends::new(other, label, vertex)),
        }
    }
}

/// The ways that a hop `along` takes edges.
pub(in crate::run) const fn ways(along: Along) -> &'static [Way] {
    match along {
        Along::Out => &[Way::Out],
        Along::In => &[Way::In],
        Along::Either => &[Way::Out, Way::Back],
        Along::Neither => &[],
    }
}

/// The edges a hop takes from each vertex.
pub(in crate::run) type Edges = EdgesBy<GlobalVertexId>;

/// Edges by what they were looked for by, which count as long as they are held.
#[derive(Debug)]
pub(in crate::run) struct EdgesBy<K> {
    each: BTreeMap<K, Vec<Edge>>,
    lease: Lease,
}

impl<K: Ord> EdgesBy<K> {
    /// None yet, which `lease` is to count.
    pub(super) const fn none(lease: Lease) -> Self {
        Self {
            each: BTreeMap::new(),
            lease,
        }
    }

    /// Those of `key`.
    pub(in crate::run) fn get(&self, key: &K) -> &[Edge] {
        self.each.get(key).map_or(&[], Vec::as_slice)
    }

    /// Those of each that they were looked for by.
    pub(in crate::run) fn iter(&self) -> impl Iterator<Item = (&K, &[Edge])> {
        self.each.iter().map(|(key, edges)| (key, edges.as_slice()))
    }

    /// Those of each that they were looked for by, for whoever goes on with them,
    /// and what counts them as long as that is held.
    pub(in crate::run) fn by_each(self) -> (impl Iterator<Item = (K, Vec<Edge>)>, Lease) {
        (self.each.into_iter(), self.lease)
    }

    /// All of them, for whoever goes on with them, and what counts them as long
    /// as that is held.
    pub(in crate::run) fn all(self) -> (impl Iterator<Item = Edge>, Lease) {
        (self.each.into_values().flatten(), self.lease)
    }

    /// Takes away those that are not to `stay`, and adds what there is `more` of
    /// each of `keys`, as long as there is room.
    pub(super) fn change<'k, M: Iterator<Item = Edge>>(
        mut self,
        stay: impl Fn(Edge) -> bool,
        keys: impl IntoIterator<Item = &'k K>,
        more: impl Fn(&K) -> M,
    ) -> Result<Self, Full>
    where
        K: Copy + 'k,
    {
        for found in self.each.values_mut() {
            found.retain(|edge| stay(*edge));
        }
        for key in keys {
            let found = self.each.entry(*key).or_default();
            let many = found.len();
            found.extend(more(key));
            let new = found.len().saturating_sub(many);
            self.lease.add(new.saturating_mul(size_of::<Edge>()))?;
        }
        self.settled()
    }

    /// Them, once what counts them counts no more than there are.
    fn settled(mut self) -> Result<Self, Full> {
        let edges = self.each.values().map(Vec::len);
        let edges = edges.fold(0, usize::saturating_add);
        let edges = edges.saturating_mul(size_of::<Edge>());
        let keys = self.each.len().saturating_mul(size_of::<(K, Vec<Edge>)>());
        self.lease.hold(edges.saturating_add(keys))?;
        Ok(self)
    }
}

/// Whether a hop takes `edge` from `vertex` in one of `ways`, if it takes
/// those `taken`.
pub(super) fn is_taken(edge: Edge, vertex: GlobalVertexId, ways: &[Way], taken: &Taken) -> bool {
    let fits = match taken {
        Taken::Of(label) => edge.label() == *label,
        Taken::Fitting(labels) => labels.fit_edge(edge.label()),
        Taken::None => false,
    };
    fits && ways.iter().any(|way| way.takes(edge, vertex))
}

/// An edge with the vertex that a hop takes it from.
type Step = (GlobalVertexId, Edge);

/// Edges, each with the vertex that a hop takes it from, which count as long as
/// they are held.
#[derive(Debug)]
struct Hops {
    edges: Vec<Step>,
    lease: Lease,
}

impl Hops {
    /// None yet, which `lease` is to count.
    const fn none(lease: Lease) -> Self {
        Self {
            edges: Vec::new(),
            lease,
        }
    }

    /// None yet, where there is room for as many as `found` tells of beside that.
    fn of<T>(mut lease: Lease, found: &[Result<Vec<T>, Refusal>]) -> Result<Self, Full> {
        let told = found.iter().flatten().map(Vec::len);
        let told = told.fold(0, usize::saturating_add);
        lease.hold(told.saturating_mul(size_of::<(T, Step)>()))?;
        Ok(Self {
            edges: Vec::with_capacity(told),
            lease,
        })
    }

    /// Adds `steps`, which there is room for since [`Self::of`].
    fn add(&mut self, steps: impl IntoIterator<Item = Step>) {
        self.edges.extend(steps);
    }

    /// Leaves those alone that are `kept`.
    fn retain(&mut self, kept: impl Fn(&Step) -> bool) {
        self.edges.retain(kept);
    }

    /// Where to read the numbers of those that have properties, of those that a hop
    /// takes in `ways`.
    fn unnumbered(&self, ways: &[Way]) -> BTreeSet<Side> {
        let with = self.edges.iter().filter(|(_, edge)| edge.told().is_some());
        let sides = with.flat_map(|(vertex, edge)| {
            let by = ways.iter().filter(|way| way.takes(*edge, *vertex));
            by.map(|way| (*vertex, *way, edge.ends().label()))
        });
        sides.collect()
    }

    /// Them by the vertex that each was taken from, and those alike told apart by
    /// their place among them. Those alike of one vertex come from one side of it,
    /// so one right after another of the same vertex. They are what `lease` counts.
    fn told_apart(self, mut lease: Lease) -> Result<Edges, Full> {
        lease.hold(self.edges.len().saturating_mul(size_of::<Edge>()))?;
        let mut edges = Edges::none(lease);
        let mut sorted = Vec::new();
        for side in self.edges.chunk_by(|(one, _), (other, _)| one == other) {
            let Some((vertex, _)) = side.first() else {
                continue;
            };
            let firsts = side.iter().map(|(_, first)| *first);
            let all: &mut Vec<_> = edges.each.entry(*vertex).or_default();
            // Most have few, for which one that grows has too much room.
            all.reserve_exact(side.len());
            // Few vertices have any alike, and to sort is less than to count.
            sorted.clear();
            sorted.extend(firsts.clone());
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() == side.len() {
                all.extend(firsts);
            } else {
                all.extend(numbered_alike(firsts));
            }
        }
        edges.settled()
    }

    /// Adds them to `edges`, each told apart already.
    fn add_to(self, mut edges: Edges) -> Result<Edges, Full> {
        let bytes = self.edges.len().saturating_mul(size_of::<Edge>());
        edges.lease.add(bytes)?;
        for (vertex, edge) in self.edges {
            edges.each.entry(vertex).or_default().push(edge);
        }
        edges.settled()
    }

    /// Them, once nothing is left of what told of them.
    fn done(mut self) -> Result<Self, Full> {
        let bytes = self.edges.len().saturating_mul(size_of::<Step>());
        self.lease.hold(bytes)?;
        Ok(self)
    }
}

/// A vertex, and the edges of one number that a hop takes from it one way.
pub(super) type Side = (GlobalVertexId, Way, EdgeLabel);

/// What to read for the edges that lead from `side`, or to it.
pub(super) const fn neighbors((vertex, way, label): &Side) -> Neighbors {
    Neighbors::new(*vertex, *label, way.direction())
}

/// The edges of one `number` at each of `vertices` in `ways`: one way after the
/// other, as a graph reads many vertices one way faster together.
pub(super) fn sides(vertices: &[GlobalVertexId], ways: &[Way], number: EdgeLabel) -> Vec<Side> {
    let sides = ways
        .iter()
        .flat_map(|way| vertices.iter().map(move |vertex| (*vertex, *way, number)));
    sides.collect()
}

/// The numbers of the edges of `label` that carry something.
pub(in crate::run) fn carrying(label: EdgeLabel) -> impl Iterator<Item = EdgeLabel> {
    let forms = [Form::Numbered, Form::Packed].into_iter();
    forms.filter_map(move |form| form.label(label))
}

/// The edges of `graph` that a hop takes from each of `vertices` in `ways`,
/// of those `taken`, which `lease` counts.
pub(super) async fn read<G: Graph>(
    (graph, lease): (&G, Lease),
    vertices: &[GlobalVertexId],
    ways: &[Way],
    taken: &Taken,
) -> Result<Edges, Broken<G::Error>> {
    let (bare, with) = match taken {
        Taken::None => (Hops::none(lease.beside()), Hops::none(lease.beside())),
        Taken::Of(label) => {
            let all = |number| sides(vertices, ways, number);
            let with = carrying(*label).flat_map(all).collect();
            let bare = bare((graph, lease.beside()), all(*label));
            try_join(bare, numbered((graph, lease.beside()), with)).await?
        }
        Taken::Fitting(_) => {
            let mut bare = incident((graph, lease.beside()), vertices).await?;
            bare.retain(|(vertex, edge)| is_taken(*edge, *vertex, ways, taken));
            let sides = bare.unnumbered(ways);
            bare.retain(|(_, edge)| edge.told().is_none());
            let sides = sides.into_iter().collect();
            let with = numbered((graph, lease.beside()), sides);
            (bare.done()?, with.await?)
        }
    };
    Ok(with.add_to(bare.told_apart(lease)?)?)
}

/// The edges of `label` without properties that a hop takes from each of
/// `vertices` in `ways`, which `lease` counts.
pub(super) async fn plain<G: Graph>(
    (graph, lease): (&G, Lease),
    vertices: &[GlobalVertexId],
    (ways, label): (&[Way], EdgeLabel),
) -> Result<Edges, Broken<G::Error>> {
    let sides = sides(vertices, ways, label);
    let bare = bare((graph, lease.beside()), sides).await?;
    Ok(bare.told_apart(lease)?)
}

/// All the edges of each of `vertices` in `graph`: each the first of those
/// alike, whatever it carries.
async fn incident<G: Graph>(
    (graph, lease): (&G, Lease),
    vertices: &[GlobalVertexId],
) -> Result<Hops, Broken<G::Error>> {
    let asks: Vec<_> = vertices
        .iter()
        .map(|vertex| Incident::new(*vertex, u32::MAX))
        .collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut hops = Hops::of(lease, &found)?;
    for (vertex, all) in vertices.iter().zip(found) {
        let all = all?.into_iter();
        let all = all.map(|ends| (*vertex, Edge::new(ends, 0)));
        hops.add(all);
    }
    Ok(hops.done()?)
}

/// The edges of `graph` at `sides`, whose numbers are of edges that carry
/// nothing: each the first of those alike.
async fn bare<G: Graph>(
    (graph, lease): (&G, Lease),
    sides: Vec<Side>,
) -> Result<Hops, Broken<G::Error>> {
    let asks: Vec<_> = sides.iter().map(neighbors).collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut hops = Hops::of(lease, &found)?;
    for ((vertex, way, label), others) in sides.into_iter().zip(found) {
        let ends = others?.into_iter();
        let ends = ends.filter_map(|other| way.edge(vertex, label, other));
        let edges = ends.map(|ends| (vertex, Edge::new(ends, 0)));
        hops.add(edges);
    }
    Ok(hops.done()?)
}

/// The edges of `graph` at `sides`, whose numbers are of edges with
/// properties.
async fn numbered<G: Graph>(
    (graph, lease): (&G, Lease),
    sides: Vec<Side>,
) -> Result<Hops, Broken<G::Error>> {
    let asks: Vec<_> = sides
        .iter()
        .map(|side| EdgesDirected::new(neighbors(side)))
        .collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut hops = Hops::of(lease, &found)?;
    for ((vertex, way, label), others) in sides.into_iter().zip(found) {
        for (other, carried) in others? {
            let number = carried.and_then(|value| number(label, &value));
            let number = number.ok_or(Broken::Unnumbered)?;
            let ends = way.edge(vertex, label, other);
            let edge = ends.map(|ends| (vertex, Edge::new(ends, number)));
            hops.add(edge);
        }
    }
    Ok(hops.done()?)
}

/// The number that an edge under `label`, one of those with properties, carries
/// as `value`.
pub(crate) fn number(label: EdgeLabel, value: &EdgeValue) -> Option<u64> {
    match Form::of(label)? {
        Form::Bare => None,
        Form::Numbered => value.read(),
        Form::Packed => Bond::carried(value),
    }
}

/// The edges of `graph` between each two that `all` say, by their label, as
/// what they have for properties. None leave a vertex that is not there,
/// which only an id may have named. They are what `lease` counts.
pub(super) async fn between<G: Graph>(
    (graph, lease): (&G, Lease),
    all: impl Iterator<Item = Ends>,
) -> Result<EdgesBy<Ends>, Broken<G::Error>> {
    let asked = all.flat_map(|ends| {
        let given = Form::ALL.map(|form| form.label(ends.label()));
        let of_program = Form::of(ends.label()).is_none().then_some(ends.label());
        let labels = given.into_iter().chain([of_program]).flatten();
        labels.map(move |label| (ends, Ends::new(ends.from(), label, ends.to())))
    });
    let asked: Vec<_> = asked.collect();
    let asks: Vec<_> = asked
        .iter()
        .map(|(_, held)| EdgesBetween::new(*held))
        .collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut edges = EdgesBy::none(lease);
    let told = found.iter().flatten().map(Vec::len);
    let told = told.fold(0, usize::saturating_add);
    let each = size_of::<(Option<EdgeValue>, Edge)>();
    edges.lease.hold(told.saturating_mul(each))?;
    for ((ends, held), carried) in asked.into_iter().zip(found) {
        let carried = match carried {
            Err(refusal) if refusal.is_no_vertex() => Vec::new(),
            carried => carried?,
        };
        // Those without properties are told apart by their place, and so are
        // those of a program, whatever they carry.
        let number_of = |(nth, value): (u64, Option<EdgeValue>)| match value {
            Some(value) if Form::of(held.label()).is_some() => number(held.label(), &value),
            _ => (held == ends).then_some(nth),
        };
        let numbers = (0..).zip(carried).map(number_of);
        let between = numbers.map(|number| Some(Edge::new(held, number?)));
        let between: Option<Vec<_>> = between.collect();
        let between = between.ok_or(Broken::Unnumbered)?;
        edges.each.entry(ends).or_default().extend(between);
    }
    Ok(edges.settled()?)
}

/// `edges`, each the first of those alike, by their place among those.
fn numbered_alike(edges: impl Iterator<Item = Edge>) -> impl Iterator<Item = Edge> {
    let mut alike = BTreeMap::new();
    edges.map(move |first| {
        let nth = alike.entry(first).or_insert(0_u64);
        let edge = Edge::new(first.ends(), *nth);
        *nth = nth.saturating_add(1);
        edge
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};
    use oleaph_shares::Room;

    use super::{Edge, Hops};

    #[test]
    fn edges_alike_are_told_apart_by_their_place_and_stay_in_order() {
        let vertex = |number| GlobalVertexId::new(Vgp::new(3), NodeId::new(number));
        let label = EdgeLabel::new(0x8000);
        let edge = |from, to, nth| Edge::new(Ends::new(vertex(from), label, vertex(to)), nth);
        let found = [(1, 9), (1, 8), (1, 9), (1, 9), (2, 9), (2, 7)];
        let found = found.map(|(from, to)| (vertex(from), edge(from, to, 0)));
        let alike = vec![edge(1, 9, 0), edge(1, 8, 0), edge(1, 9, 1), edge(1, 9, 2)];
        let others = vec![edge(2, 9, 0), edge(2, 7, 0)];
        let wanted = BTreeMap::from([(vertex(1), alike), (vertex(2), others)]);
        let room = Room::default();
        let edges = found.to_vec();
        let lease = room.keep();
        let apart = Hops { edges, lease }.told_apart(room.keep());
        assert_eq!(apart.unwrap().each, wanted);
    }
}
