//! Walks of several edges from the vertices of rows.
//!
//! They are found one length after another, those of all rows together, so that
//! what they read next is read at once. Rows that set out from one vertex and
//! ask the same take the same walks, which are found once.
//!
//! A search takes a few walks to each vertex, the shortest. Where a walk may come
//! to anything again, one that is not taken to where it comes to by then leads to
//! none that is taken further on: each of those that were taken instead goes on the
//! same way, and is no longer. So it is dropped, and there are never more at once
//! than are wanted to every vertex.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::plan::{Asked, Chosen, Hop, Landing, Once, Told, Walks};
use crate::row::element::{Edge, Element, Walk};
use crate::row::{Held, Row};
use crate::run::eval::known::Known;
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
    /// The only vertices that they want to come to, if those are known, to which
    /// not all walks are found yet.
    aims: Option<BTreeSet<GlobalVertexId>>,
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
    let mut origins = origins(hop, many, starts);
    let mut search = Search::new(hop, many, known.facts().gather());
    let mut ahead = known.facts().gather();
    for (of, origin) in origins.iter().enumerate() {
        let walk = Walk::at(origin.start);
        ahead.add(search.met(origin, Going { of, walk })?)?;
    }
    let mut ahead = ahead.done();
    let mut length = 0;
    while !ahead.is_empty() && many.most.is_none_or(|most| length < most) {
        search.leave(&mut origins);
        ahead.retain(|going| origins.get(going.of).is_some_and(Origin::goes_on));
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
        let aim = match hop.to {
            // Nothing comes to what is not there.
            Landing::Meet(slot) => match row.held(slot).vertex() {
                Some(aim) => Some(aim),
                None => continue,
            },
            Landing::Fill(_) => None,
        };
        let next = origins.len();
        let at = if read.is_empty() {
            *known.entry(start).or_insert(next)
        } else {
            next
        };
        if let Some(origin) = origins.get_mut(at) {
            origin.rows.push(row);
            if let Some(aims) = &mut origin.aims {
                aims.extend(aim);
            }
        } else {
            origins.push(Origin {
                start,
                read: (!read.is_empty()).then(|| {
                    let read = read.iter().map(|slot| (*slot, row.held(*slot).clone()));
                    Row::of(read)
                }),
                rows: vec![row],
                aims: aim.map(|aim| BTreeSet::from([aim])),
            });
        }
    }
    origins
}

impl Origin<'_> {
    /// Whether there is anything that it may still come to.
    fn goes_on(&self) -> bool {
        self.aims.as_ref().is_none_or(|aims| !aims.is_empty())
    }

    /// `edge` from `near`, as this, the origin at `of`, asks for it: all of which
    /// nothing is read ask the same of it.
    const fn onward(&self, of: usize, edge: Edge, near: GlobalVertexId) -> Onward {
        let of = if self.read.is_some() { Some(of) } else { None };
        (of, edge, near)
    }

    /// The row that `asked` read to tell of `edge` from `near`.
    fn asks(&self, asked: &[Asked], edge: Edge, near: GlobalVertexId) -> Row {
        let mut row = self.read.clone().unwrap_or_default();
        for one in asked {
            let ends = [
                (one.near, near),
                (one.far, Walk::at(near).along(edge).end()),
            ]
            .into_iter();
            for (slot, vertex) in ends.filter_map(|(slot, vertex)| Some((slot?, vertex))) {
                row.put(slot, Element::Node(vertex));
            }
            row.put(one.edge, Element::Edge(edge));
        }
        row
    }
}

/// The walks that are taken to a vertex from an origin.
#[derive(Default)]
struct Taken {
    paths: usize,
    lengths: usize,
    /// The length of the last.
    last: Option<usize>,
}

impl Taken {
    /// Whether another, of `length` edges, is one of those that `many` takes; if
    /// so, it is taken. Of those that are too short, it goes by those of its
    /// length: they lead to walks of one length again.
    fn takes(&mut self, many: &Walks, length: usize) -> bool {
        let is_new = self.last != Some(length);
        if is_new && self.last.is_some_and(|last| last < many.least) {
            *self = Self::default();
        }
        let is_taken = match many.chosen {
            Chosen::All => true,
            Chosen::Paths(most) => self.paths < most,
            Chosen::Lengths(most) => !is_new || self.lengths < most,
        };
        if is_taken {
            self.paths = self.paths.saturating_add(1);
            self.lengths = self.lengths.saturating_add(usize::from(is_new));
            self.last = Some(length);
        }
        is_taken
    }

    /// Whether `many` takes no longer one.
    fn is_over(&self, many: &Walks) -> bool {
        let is_enough = match many.chosen {
            Chosen::All => false,
            Chosen::Paths(most) => self.paths >= most,
            Chosen::Lengths(most) => self.lengths >= most,
        };
        is_enough && self.last.is_some_and(|last| last >= many.least)
    }
}

/// What was found so far of the walks that a hop takes.
struct Search<'h> {
    hop: &'h Hop,
    many: &'h Walks,
    /// Whether each edge met so far is one that a walk may take.
    open: BTreeMap<Onward, bool>,
    taken: BTreeMap<(usize, GlobalVertexId), Taken>,
    found: Gathered<Row>,
}

impl<'h> Search<'h> {
    const fn new(hop: &'h Hop, many: &'h Walks, found: Gathered<Row>) -> Self {
        Self {
            hop,
            many,
            open: BTreeMap::new(),
            taken: BTreeMap::new(),
            found,
        }
    }

    /// Has a row of `origin` for each that takes the walk of `going`, if that is one
    /// to take; it, if others may go on from there.
    fn met(&mut self, origin: &Origin<'_>, going: Going) -> Result<Option<Going>, Excess> {
        let many = self.many;
        let length = going.walk.len();
        let is_long = length >= many.least;
        // What may not come again may stand in the way of one that is no longer.
        let is_free = many.once == Once::Nothing;
        let is_taken = many.chosen == Chosen::All || {
            let taken = self.taken.entry((going.of, going.walk.end())).or_default();
            (is_long || is_free) && taken.takes(many, length)
        };
        if is_long && is_taken {
            let rows = origin.rows.iter();
            let rows = rows.filter_map(|row| walked(self.hop, many, row, &going.walk));
            self.found.add(rows)?;
        }
        Ok((is_taken || !is_free).then_some(going))
    }

    /// Has each of `origins` want no more of what no other walk is taken to.
    fn leave(&self, origins: &mut [Origin<'_>]) {
        for (of, origin) in origins.iter_mut().enumerate() {
            let is_open = |aim: &GlobalVertexId| {
                let taken = self.taken.get(&(of, *aim));
                !taken.is_some_and(|taken| taken.is_over(self.many))
            };
            if let Some(aims) = &mut origin.aims {
                aims.retain(is_open);
            }
        }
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
            for edge in edges.get(&walk.end()).into_iter().flatten() {
                let onward = origin.onward(of, *edge, walk.end());
                let is_open = self.open.get(&onward).copied().unwrap_or(true);
                let next = is_open.then(|| further(self.many.once, &walk, *edge));
                let next = next.flatten().map(|taken| Going { of, walk: taken });
                let met = next.map(|going| self.met(origin, going)).transpose()?;
                longer.add(met.flatten())?;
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
        (walks, edges): (&[Going], &BTreeMap<GlobalVertexId, Vec<Edge>>),
    ) -> Result<(), Broken<G::Error>> {
        let asked = &self.many.asked;
        if asked.is_empty() {
            return Ok(());
        }
        let mut unknown = BTreeMap::new();
        for Going { of, walk } in walks {
            let Some(origin) = origins.get(*of) else {
                continue;
            };
            let near = walk.end();
            let edges = edges.get(&near).into_iter().flatten();
            let onwards = edges.map(|edge| (origin.onward(*of, *edge, near), *edge));
            for (onward, edge) in onwards.filter(|(onward, _)| !self.open.contains_key(onward)) {
                let _row = unknown
                    .entry(onward)
                    .or_insert_with(|| origin.asks(asked, edge, near));
            }
        }
        let (onward, rows): (Vec<_>, Vec<_>) = unknown.into_iter().unzip();
        let conditions = asked.iter().flat_map(|one| &one.conditions);
        let conditions: Vec<_> = conditions.cloned().collect();
        let are_so = known.each_is(&conditions, &rows).await?;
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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use lara_graph::NodeId;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{Origin, Search, Taken};
    use crate::plan::{Along, Chosen, Hop, Landing, Once, Reach, Slot, Told, Walks};
    use crate::plan::{Asked, Taken as Edges};
    use crate::run::facts::gathered::Gathered;
    use oleaph_shares::Room;

    fn walks(least: usize, chosen: Chosen) -> Walks {
        Walks {
            least,
            most: None,
            once: Once::Nothing,
            chosen,
            asked: Vec::new(),
            told: Told::Each,
            near: None,
            far: None,
            walk: None,
        }
    }

    #[test]
    fn the_shortest_alone_are_looked_for_from_both_ends() {
        for (least, chosen, are_shortest) in [
            (0, Chosen::Paths(1), true),
            (1, Chosen::Lengths(1), true),
            (2, Chosen::Paths(1), false),
            (1, Chosen::Paths(2), false),
            (1, Chosen::All, false),
        ] {
            let of = walks(least, chosen);
            assert_eq!(of.are_shortest(), are_shortest, "{of:?}");
        }
        let mut asking = walks(1, Chosen::Paths(1));
        asking.asked.push(Asked {
            near: None,
            edge: Slot::FIRST,
            far: None,
            conditions: Vec::new(),
        });
        assert!(!asking.are_shortest());
    }

    #[test]
    fn a_search_ends_once_it_came_to_all_that_it_is_for() {
        let many = walks(1, Chosen::Paths(1));
        let hop = Hop {
            from: Slot::FIRST,
            to: Landing::Meet(Slot::FIRST.next()),
            edge: None,
            along: Along::Out,
            taken: Edges::None,
            reach: Reach::Many(Box::new(many.clone())),
            closing: Vec::new(),
            toward: None,
        };
        let vertex = |local| GlobalVertexId::new(Vgp::new(0), NodeId::new(local));
        let [near, far] = [vertex(1), vertex(2)];
        let origin = |aims| Origin {
            start: near,
            read: None,
            rows: Vec::new(),
            aims,
        };
        let mut search = Search::new(&hop, &many, Gathered::of(Room::default().keep()));
        let mut origins = [origin(Some(BTreeSet::from([near, far]))), origin(None)];
        search.leave(&mut origins);
        assert!(origins.iter().all(Origin::goes_on));
        let mut taken = Taken::default();
        assert!(!taken.is_over(&many));
        assert!(taken.takes(&many, 1));
        assert!(taken.is_over(&many));
        search.taken = BTreeMap::from([((0, near), taken)]);
        search.leave(&mut origins);
        assert_eq!(origins[0].aims, Some(BTreeSet::from([far])));
        let mut further = Taken::default();
        assert!(further.takes(&many, 1));
        let _none = search.taken.insert((0, far), further);
        search.leave(&mut origins);
        assert_eq!(origins.each_ref().map(Origin::goes_on), [false, true]);
    }
}
