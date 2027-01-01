//! Walks of several edges from the vertices of rows.
//!
//! They are found one length after another, those of all rows together, so that
//! what they read next is read at once. Rows that set out from one vertex and
//! ask the same take the same walks, which are found once.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;
use oleaph_shares::Lease;

use crate::plan::{Asked, Hop, Landing, Once, Told, Walks};
use crate::row::element::{Edge, Element, Walk};
use crate::row::{Held, Row};
use crate::run::eval::known::Known;
use crate::run::facts::edges::Edges;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::facts::gathered::{Excess, Gathered};
use crate::run::graph::Graph;
use crate::run::{Broken, are_apart, is_met};

/// Rows that take the same walks.
struct Origin<'r> {
    start: GlobalVertexId,
    /// What the conditions of an edge read of the only one, if they do.
    read: Option<Row>,
    rows: Vec<&'r Row>,
}

/// A walk of the rows of the origin `of`.
struct Going {
    of: usize,
    walk: Walk,
}

impl Weigh for Going {
    fn weight(&self) -> usize {
        size_of::<usize>().saturating_add(self.walk.weight())
    }
}

/// An edge that a walk may take next, from the vertex it is at, and the origin of
/// the walk where not all ask the same of it.
type Onward = (Option<usize>, Edge, GlobalVertexId);

/// A row for each walk of `many` that `hop` takes from one of `starts`, a vertex
/// that the row beside it sets out from.
pub(super) async fn walks<G: Graph>(
    known: &mut Known<'_, G>,
    (hop, many): (&Hop, &Walks),
    starts: Vec<(&Row, GlobalVertexId)>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let origins = origins(hop, many, starts);
    let (found, lease) = (known.facts().gather(), known.facts().lease());
    let mut search = Search::new((hop, many), found, lease);
    let mut ahead = known.facts().gather();
    for (of, origin) in origins.iter().enumerate() {
        let walk = Walk::at(origin.start);
        ahead.add([search.met(origin, Going { of, walk })?])?;
    }
    let mut ahead = ahead.done();
    let mut length = 0;
    while !ahead.is_empty() && many.most.is_none_or(|most| length < most) {
        ahead = search.longer(known, &origins, ahead).await?;
        length = length.saturating_add(1);
    }
    Ok(search.found.done())
}

/// Those of `starts` that take the same walks together.
fn origins<'r>(hop: &Hop, many: &Walks, starts: Vec<(&'r Row, GlobalVertexId)>) -> Vec<Origin<'r>> {
    let read = many.reads();
    let mut origins: Vec<Origin<'r>> = Vec::new();
    let mut known = BTreeMap::new();
    for (row, start) in starts {
        // Nothing comes to what is not there.
        let aim = hop.to.met();
        if aim.is_some_and(|slot| row.held(slot).vertex().is_none()) {
            continue;
        }
        let next = origins.len();
        let at = if read.is_empty() {
            *known.entry(start).or_insert(next)
        } else {
            next
        };
        if let Some(origin) = origins.get_mut(at) {
            origin.rows.push(row);
        } else {
            origins.push(Origin {
                start,
                read: (!read.is_empty()).then(|| {
                    let read = read.iter().map(|slot| (*slot, row.held(*slot).clone()));
                    Row::of(read)
                }),
                rows: vec![row],
            });
        }
    }
    origins
}

impl Origin<'_> {
    /// `edge` from `near`, as this, the origin at `of`, asks for it: all of which
    /// nothing is read ask the same of it.
    const fn onward(&self, of: usize, edge: Edge, near: GlobalVertexId) -> Onward {
        let of = if self.read.is_some() { Some(of) } else { None };
        (of, edge, near)
    }

    /// The row that `asked` read to tell of `edge` from `near`.
    fn asks(&self, asked: &[Asked], edge: Edge, near: GlobalVertexId) -> Row {
        let row = self.read.clone().unwrap_or_default();
        asking(asked, row, edge, [near, Walk::at(near).along(edge).end()])
    }
}

/// `row` with what `asked` reads of `edge`, which leads from the first of `ends` to the second.
pub(super) fn asking(
    asked: &[Asked],
    mut row: Row,
    edge: Edge,
    [near, far]: [GlobalVertexId; 2],
) -> Row {
    for one in asked {
        for (slot, vertex) in [(one.near, near), (one.far, far)] {
            if let Some(slot) = slot {
                row.put(slot, Element::Node(vertex));
            }
        }
        row.put(one.edge, Element::Edge(edge));
    }
    row
}

/// What was found so far of the walks that a hop takes.
struct Search<'h> {
    hop: &'h Hop,
    many: &'h Walks,
    /// Whether each edge met so far is one that a walk may take.
    open: BTreeMap<Onward, bool>,
    /// What these take, for as long as they are held.
    lease: Lease,
    found: Gathered<Row>,
}

impl<'h> Search<'h> {
    const fn new((hop, many): (&'h Hop, &'h Walks), found: Gathered<Row>, lease: Lease) -> Self {
        Self {
            hop,
            many,
            open: BTreeMap::new(),
            lease,
            found,
        }
    }

    /// `going`, once a row of `origin` for each that takes its walk is found, if that
    /// is long enough.
    fn met(&mut self, origin: &Origin<'_>, going: Going) -> Result<Going, Excess> {
        if going.walk.len() >= self.many.least {
            let rows = origin.rows.iter();
            let rows = rows.filter_map(|row| walked(self.hop, self.many, row, &going.walk));
            self.found.add(rows)?;
        }
        Ok(going)
    }

    /// `walks` of rows of `origins`, each longer by every edge from its end that it
    /// may take.
    async fn longer<G: Graph>(
        &mut self,
        known: &mut Known<'_, G>,
        origins: &[Origin<'_>],
        walks: Vec<Going>,
    ) -> Result<Vec<Going>, Broken<G::Error>> {
        let ends: BTreeSet<_> = walks.iter().map(|going| going.walk.end()).collect();
        let edges = {
            let (graph, facts) = known.parts();
            let (along, taken) = (self.hop.along, &self.hop.taken);
            facts.edges(graph, &ends, along, taken).await?
        };
        self.learn(known, origins, (&walks, &edges)).await?;
        let mut longer = known.facts().gather();
        for Going { of, walk } in walks {
            let Some(origin) = origins.get(of) else {
                continue;
            };
            for edge in edges.get(&walk.end()) {
                let onward = origin.onward(of, *edge, walk.end());
                let is_open = self.open.get(&onward).copied().unwrap_or(true);
                let next = is_open.then(|| further(self.many.once, &walk, *edge));
                let next = next.flatten().map(|taken| Going { of, walk: taken });
                let met = next.map(|going| self.met(origin, going)).transpose()?;
                longer.add(met)?;
            }
        }
        Ok(longer.done())
    }

    /// Learns which of `edges`, by the vertices that they are at, any of `walks` of
    /// rows of `origins` may take next.
    async fn learn<G: Graph>(
        &mut self,
        known: &mut Known<'_, G>,
        origins: &[Origin<'_>],
        (walks, edges): (&[Going], &Edges),
    ) -> Result<(), Broken<G::Error>> {
        let asked = &self.many.asked;
        if asked.is_empty() {
            return Ok(());
        }
        let (mut unknown, mut lease) = (BTreeMap::new(), known.facts().lease());
        let steps = walks.iter().filter_map(|Going { of, walk }| {
            let (origin, near) = (origins.get(*of)?, walk.end());
            let edges = edges.get(&near).iter();
            Some(edges.map(move |edge| (origin, origin.onward(*of, *edge, near))))
        });
        for (origin, onward) in steps.flatten() {
            if self.open.contains_key(&onward) {
                continue;
            }
            if let Entry::Vacant(entry) = unknown.entry(onward) {
                let row = entry.insert(origin.asks(asked, onward.1, onward.2));
                lease.add(row.weight().saturating_add(size_of::<Onward>()))?;
            }
        }
        let (onward, rows): (Vec<_>, Vec<_>) = unknown.into_iter().unzip();
        let conditions = asked.iter().flat_map(|one| &one.conditions);
        let conditions: Vec<_> = conditions.cloned().collect();
        let are_so = known.each_is(&conditions, &rows).await?;
        let bytes = onward.len().saturating_mul(size_of::<(Onward, bool)>());
        self.lease.add(bytes)?;
        self.open.extend(onward.into_iter().zip(are_so));
        Ok(())
    }
}

/// `walk` and then `edge`, unless it comes to what it may come to `once` again.
fn further(once: Once, walk: &Walk, edge: Edge) -> Option<Walk> {
    let further = || walk.along(edge);
    match once {
        Once::Nothing => Some(further()),
        Once::Edges => walk.edges().all(|taken| taken != edge).then(further),
        Once::Vertices(ends) => Some(further()).filter(|longer| are_apart(longer, ends)),
    }
}

/// `row` once `hop` took `walk`, one of `many`, from it; `None` when that is
/// not what the row wants.
pub(super) fn walked(hop: &Hop, many: &Walks, row: &Row, walk: &Walk) -> Option<Row> {
    let node = || Held::from(Element::Node(walk.end()));
    let edges = || {
        let mut edges = walk.edges().map(Element::Edge);
        match many.told {
            Told::Each => Value::List(edges.map(Element::into_value).collect()).into(),
            Told::One => edges.next().map_or_else(|| Value::Null.into(), Held::from),
        }
    };
    let is_there = is_met(row, hop.to, node) && hop.edge.is_none_or(|to| is_met(row, to, edges));
    if !is_there {
        return None;
    }
    let nodes = || {
        let vertices = walk.vertices();
        vertices.map(|vertex| Element::Node(vertex).into_value())
    };
    let near = || Value::List(nodes().take(walk.len()).collect());
    let far = || Value::List(nodes().skip(1).collect());
    let to = hop.to.filled().map(|slot| (slot, node()));
    let taken = hop.edge.and_then(Landing::filled);
    let values = [
        to,
        taken.map(|slot| (slot, edges())),
        many.near.map(|slot| (slot, near().into())),
        many.far.map(|slot| (slot, far().into())),
        many.walk
            .map(|slot| (slot, Element::Walk(Arc::new(walk.clone())).into())),
    ];
    Some(row.with(values.into_iter().flatten()))
}
