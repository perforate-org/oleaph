//! The shortest of the paths of several parts between the vertices of rows.
//!
//! Paths are chosen for every two vertices apart, so each row has a search of its
//! own; rows that set out from one vertex, and of which nothing else is read, have
//! one together. All searches go on at once, for what they read next to be read
//! together.

mod shown;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::slice;
use std::sync::Arc;

use futures_util::future::try_join_all;
use leaph_gql::Value;
use leaph_gql_planner::plan::PathEnds;
use oleaph_graph::GlobalVertexId;
use oleaph_paths::Held as Holds;
use oleaph_paths::Side;
use oleaph_paths::parted::{self, At, Parted, Read, Sought, Told as Apart, Way};
use oleaph_shares::{Full, Lease};

use self::shown::Shown;
use super::walk::look_for_another;
use crate::plan::searched::later::Later;
use crate::plan::searched::{Part, Search};
use crate::plan::{Along, Asked as OfEdge, Chosen, Landing, Once, Reach, Told};
use crate::row::element::{Edge, Element, Walk};
use crate::row::{Held, Row};
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::facts::gathered::{MOST_ROWS, is_within_bounds};
use crate::run::graph::Graph;

/// The search from one vertex.
type One = Parted<GlobalVertexId, Edge, Shown>;

/// Where a search asks something.
type Place = At<GlobalVertexId, Shown>;

/// Where something is asked, of which search.
type Asked = (usize, Place);

/// Edges, each with the vertex at its other end.
type Steps = Vec<(Edge, GlobalVertexId)>;

/// The steps that were found where a search asked.
type Leads = HashMap<Place, Steps>;

/// How many bytes the steps of `leads` take.
fn bytes(leads: &Leads) -> usize {
    let steps = leads.values().map(|steps| size_of_val(steps.as_slice()));
    steps.fold(0, usize::saturating_add)
}

/// How much a search may ask.
const READS: [Read; 2] = [Read::All, Read::Here];

/// Rows of which a search finds the same.
struct Origin<'r> {
    /// What the conditions read of the row.
    read: Row,
    /// The rows, each with the vertex that it wants to come to if it has one.
    rows: Vec<(&'r Row, Option<GlobalVertexId>)>,
    start: GlobalVertexId,
}

/// A row for each path that `search` takes from one of `rows`.
pub(in crate::run) async fn search<G: Graph>(
    known: &mut Known<'_, G>,
    search: &Search,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let (Some(first), Some(last)) = (search.parts().first(), search.parts().last()) else {
        return Ok(rows.to_vec());
    };
    let origins = origins(search, (first, last), rows);
    let shape = search.shape();
    let searches = origins.iter().map(|origin| {
        let sought = Sought::from(origin.start, chosen(search.chosen()));
        let aims: Option<BTreeSet<_>> = origin.rows.iter().map(|(_, aim)| *aim).collect();
        let sought = aims.into_iter().fold(sought, Sought::to);
        Parted::new(shape.iter().copied(), sought.coming(once(search.once())))
    });
    let mut searches: Vec<_> = searches.collect();
    let mut lease = known.facts().lease();
    while !searches.iter().all(Parted::is_over) {
        let wanted = asked(&searches, Parted::wanted);
        let doubted = asked(&searches, Parted::doubted);
        let (mut leads, counted) = leads(known, search, &origins, &wanted).await?;
        let mut ends = ends(known, search, &origins, &doubted).await?;
        // The searches keep them, and count them from now on.
        drop(counted);
        let mut held = searches
            .iter()
            .map(Parted::held)
            .fold(Holds::default(), Holds::and);
        let mut left = leads.values().map(bytes).fold(0, usize::saturating_add);
        for (of, one) in searches.iter_mut().enumerate() {
            let leads = leads.remove(&of).unwrap_or_default();
            left = left.saturating_sub(bytes(&leads));
            held = held.without(one.held());
            one.found(leads, ends.remove(&of).unwrap_or_default());
            held = held.and(one.held());
            if !is_within_bounds(held.vertices()) {
                return Err(Broken::TooMany);
            }
            lease.hold(held.bytes().saturating_add(left))?;
        }
    }
    let mut found = known.facts().gather();
    for (origin, paths) in origins.iter().zip(&searches) {
        for (row, aim) in &origin.rows {
            let ends = aim.map_or_else(|| paths.reached(), |aim| vec![aim]);
            for end in ends {
                let ways = paths.ways(end, MOST_ROWS.saturating_add(1)).into_iter();
                let taken = ways.map(|way| taken(search, row, (origin.start, &way)));
                found.add(taken)?;
            }
        }
    }
    let found = found.done();
    if found.is_empty() {
        let near: BTreeSet<_> = origins.iter().map(|origin| origin.start.vgp()).collect();
        for part in search.parts() {
            look_for_another(known, &part.hop, near.clone()).await?;
        }
    }
    Ok(found)
}

const fn chosen(chosen: Chosen) -> parted::Chosen {
    match chosen {
        Chosen::All => parted::Chosen::Lengths(usize::MAX),
        Chosen::Paths(most) => parted::Chosen::Ways(most),
        Chosen::Lengths(most) => parted::Chosen::Lengths(most),
    }
}

const fn once(once: Once) -> parted::Once {
    match once {
        Once::Nothing => parted::Once::Nothing,
        Once::Edges => parted::Once::Edges,
        Once::Vertices(PathEnds::MayMeet) => parted::Once::Inner,
        Once::Vertices(PathEnds::Apart) => parted::Once::Vertices,
    }
}

/// Those of `rows` that find the same together.
fn origins<'r>(search: &Search, (first, last): (&Part, &Part), rows: &'r [Row]) -> Vec<Origin<'r>> {
    let read = search.reads();
    let mut origins: Vec<Origin<'r>> = Vec::new();
    let mut known = HashMap::new();
    for row in rows {
        // Nothing leads from what is not there, or there.
        let Some(start) = row.held(first.hop.from).vertex() else {
            continue;
        };
        let aim = last.hop.to.met().map(|slot| row.held(slot).vertex());
        if aim == Some(None) {
            continue;
        }
        let next = origins.len();
        let at = if read.is_empty() {
            *known.entry(start).or_insert(next)
        } else {
            next
        };
        if origins.len() == at {
            let read = read.iter().map(|slot| (*slot, row.held(*slot).clone()));
            origins.push(Origin {
                read: Row::of(read),
                rows: Vec::new(),
                start,
            });
        }
        if let Some(origin) = origins.get_mut(at) {
            origin.rows.push((row, aim.flatten()));
        }
    }
    origins
}

impl Origin<'_> {
    /// The row that a condition reads of a path that is where `at` says, but for
    /// what it has there.
    fn row(&self, search: &Search, at: &Place) -> Row {
        let kept = at.kept().iter().filter_map(|(part, shown)| {
            let slot = search.parts().get(*part)?.hop.to.filled()?;
            Some((slot, Element::Node(shown.vertex())))
        });
        self.read.with(kept)
    }
}

/// What each of `searches` asks by `asks`, by the part that it is about.
fn asked(searches: &[One], asks: impl Fn(&One) -> &BTreeSet<Place>) -> BTreeMap<usize, Vec<Asked>> {
    let mut asked: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (of, search) in searches.iter().enumerate() {
        for at in asks(search) {
            asked.entry(at.part()).or_default().push((of, at.clone()));
        }
    }
    asked
}

/// Those of `doubted` where the parts that they are listed by may end, each with what
/// later parts read of the vertex.
async fn ends<G: Graph>(
    known: &mut Known<'_, G>,
    search: &Search,
    origins: &[Origin<'_>],
    doubted: &BTreeMap<usize, Vec<Asked>>,
) -> Result<HashMap<usize, HashMap<Place, Shown>>, Broken<G::Error>> {
    let mut ends: HashMap<_, HashMap<_, _>> = HashMap::new();
    for (nth, asked) in doubted {
        let Some(part) = search.parts().get(*nth) else {
            continue;
        };
        for read in READS {
            let asks = search.ending(*nth, read);
            let rows = asked.iter().filter(|(_, at)| at.read() == read);
            let rows = rows.filter_map(|(of, at)| {
                let row = origins.get(*of)?.row(search, at);
                let here = Element::Node(at.vertex());
                let is_same = |slot| *row.held(slot) == Held::from(here.clone());
                let is_there = asks.same.is_none_or(is_same);
                let own = part.hop.to.filled().map(|slot| (slot, here.clone()));
                is_there.then(|| ((*of, at.clone()), row.with(own)))
            });
            let (there, rows): (Vec<_>, Vec<_>) = rows.unzip();
            let mut are_so = known.each_is(&asks.conditions, &rows).await?.into_iter();
            let may_end = there.into_iter().zip(rows);
            let may_end = may_end.filter(|_| are_so.next().unwrap_or_default());
            for ((of, at), shown) in shown(known, asks.later, may_end.collect()).await? {
                let _none = ends.entry(of).or_default().insert(at, shown);
            }
        }
    }
    Ok(ends)
}

/// Each of `ended`, the places where parts end and the rows that conditions read there,
/// with what `later` says of the vertex.
async fn shown<G: Graph>(
    known: &mut Known<'_, G>,
    later: Later,
    ended: Vec<(Asked, Row)>,
) -> Result<Vec<(Asked, Shown)>, Broken<G::Error>> {
    let (places, rows): (Vec<_>, Vec<_>) = ended.into_iter().unzip();
    let read = match later {
        Later::All => {
            let shown = places.into_iter().map(|(of, at)| {
                let itself = Shown::itself(at.vertex());
                ((of, at), itself)
            });
            return Ok(shown.collect());
        }
        Later::Some(read) => read,
    };
    let (exprs, better): (Vec<_>, Vec<_>) = read.into_iter().unzip();
    let values = known.values(&exprs, &rows).await?;
    let shown = places.into_iter().zip(values).map(|((of, at), values)| {
        let values = values.into_iter().zip(better.iter().copied());
        let shown = Shown::of(at.vertex(), values);
        ((of, at), shown)
    });
    Ok(shown.collect())
}

/// The edges that are taken where `wanted` says, by the search that wants them,
/// and what counts them.
async fn leads<G: Graph>(
    known: &mut Known<'_, G>,
    search: &Search,
    origins: &[Origin<'_>],
    wanted: &BTreeMap<usize, Vec<Asked>>,
) -> Result<(HashMap<usize, Leads>, Vec<Lease>), Broken<G::Error>> {
    let (mut leads, mut leases) = (HashMap::<_, Leads>::new(), Vec::new());
    let each = {
        let (graph, facts) = known.parts();
        let each = wanted.iter().flat_map(|(nth, asked)| {
            let part = search.parts().get(*nth);
            [Side::Begin, Side::End]
                .into_iter()
                .filter_map(move |side| {
                    let here = asked.iter().filter(|(_, at)| at.side() == side);
                    let here: Vec<_> = here.collect();
                    (!here.is_empty()).then_some((*nth, part?, side, here))
                })
        });
        let each = each.map(|(nth, part, side, asked)| async move {
            let along = match side {
                Side::Begin => part.hop.along,
                Side::End => part.hop.along.back(),
            };
            let vertices = asked.iter().map(|(_, at)| at.vertex()).collect();
            let edges = facts
                .edges(graph, &vertices, along, &part.hop.taken)
                .await?;
            let mut lease = facts.lease();
            let steps = asked.into_iter().map(|(of, at)| {
                let edges = edges.get(&at.vertex());
                let bytes = size_of::<(Edge, GlobalVertexId)>();
                let bytes = edges.len().saturating_mul(bytes);
                lease.add(bytes.saturating_add(size_of::<(Place, Steps)>()))?;
                Ok((*of, at, leading(at.vertex(), along, edges)))
            });
            let steps = steps.collect::<Result<Vec<_>, Full>>()?;
            Ok::<_, Broken<G::Error>>((nth, steps, lease))
        });
        try_join_all(each).await?
    };
    for (nth, mut all, lease) in each {
        leases.push(lease);
        allowed(known, (search, nth), origins, &mut all).await?;
        for (of, at, steps) in all {
            let _none = leads.entry(of).or_default().insert(at.clone(), steps);
        }
    }
    Ok((leads, leases))
}

/// Those of `edges` that lead on from `vertex`, when they are taken `along`, each
/// with where it leads.
fn leading(vertex: GlobalVertexId, along: Along, edges: &[Edge]) -> Steps {
    // Most have few, for which one that grows has too much room.
    let mut steps = Vec::with_capacity(edges.len());
    steps.extend(edges.iter().filter_map(|edge| {
        let (_, far) = along
            .ways((edge.from(), edge.to()))
            .find(|(near, _)| *near == vertex)?;
        Some((*edge, far))
    }));
    steps
}

/// Leaves in `all` the steps of which all is true that the part `nth` of `search`
/// asks of an edge.
async fn allowed<G: Graph>(
    known: &mut Known<'_, G>,
    (search, nth): (&Search, usize),
    origins: &[Origin<'_>],
    all: &mut [(usize, &Place, Steps)],
) -> Result<(), Broken<G::Error>> {
    for read in READS {
        for (one, condition) in search.of_edges(nth, read) {
            let some = all.iter_mut().filter(|(_, at, _)| at.read() == read);
            let mut some: Vec<_> = some.collect();
            let rows = some.iter().filter_map(|(of, at, steps)| {
                let row = origins.get(*of)?.row(search, at);
                Some(steps.iter().map(move |step| beside(&row, one, (at, *step))))
            });
            let rows: Vec<_> = rows.flatten().collect();
            let are_so = known.each_is(slice::from_ref(condition), &rows).await?;
            let mut are_so = are_so.into_iter();
            for (_, _, steps) in &mut some {
                steps.retain(|_| are_so.next().unwrap_or_default());
            }
        }
    }
    Ok(())
}

/// `row` with the edge and the vertices that what is `asked` of an edge reads, when one
/// is taken from where `at` says.
fn beside(row: &Row, asked: &OfEdge, (at, (edge, far)): (&Place, (Edge, GlobalVertexId))) -> Row {
    let (near, far) = match at.side() {
        Side::Begin => (at.vertex(), far),
        Side::End => (far, at.vertex()),
    };
    let near = asked.near.map(|slot| (slot, Element::Node(near)));
    let far = asked.far.map(|slot| (slot, Element::Node(far)));
    let edge = Some((asked.edge, Element::Edge(edge)));
    row.with([near, edge, far].into_iter().flatten())
}

/// `row` once `search` took `way` from `start`.
fn taken(search: &Search, row: &Row, (start, way): (GlobalVertexId, &Way<Edge>)) -> Row {
    let edges = way.edges();
    let walk = edges
        .iter()
        .fold(Walk::at(start), |walk, edge| walk.along(*edge));
    let vertices: Vec<_> = walk.vertices().collect();
    let mut ends = way.ends().iter().copied();
    let mut row = row.clone();
    let mut begun = 0;
    let last = search.parts().len().saturating_sub(1);
    for (nth, part) in search.parts().iter().enumerate() {
        let end = if nth == last {
            edges.len()
        } else if part.told == Apart::Apart {
            ends.next().unwrap_or(begun)
        } else {
            // Nothing of the parts beside it goes into the row.
            begun
        };
        if let Some((slot, vertex)) = part.hop.to.filled().zip(vertices.get(end)) {
            row.put(slot, Element::Node(*vertex));
        }
        put_edges(
            part,
            &mut row,
            edges.get(begun..end),
            vertices.get(begun..=end),
        );
        begun = end;
    }
    if let Some(slot) = search.walk() {
        row.put(slot, Element::Walk(Arc::new(walk)));
    }
    row
}

/// Puts what `part` wants in `row` of the `edges` that it took and the `vertices`
/// that it came to with them, the first of which is where it began.
fn put_edges(
    part: &Part,
    row: &mut Row,
    edges: Option<&[Edge]>,
    vertices: Option<&[GlobalVertexId]>,
) {
    let Reach::Many(walks) = &part.hop.reach else {
        return;
    };
    let mut edges = edges.unwrap_or_default().iter().copied().map(Element::Edge);
    let vertices = vertices.unwrap_or_default().iter().copied();
    let list = |some: &mut dyn Iterator<Item = GlobalVertexId>| {
        Value::List(some.map(|one| Element::Node(one).into_value()).collect())
    };
    let count = edges.len();
    if let Some(slot) = walks.near {
        row.put(slot, list(&mut vertices.clone().take(count)));
    }
    if let Some(slot) = walks.far {
        row.put(slot, list(&mut vertices.clone().skip(1)));
    }
    if let Some(slot) = part.hop.edge.and_then(Landing::filled) {
        match walks.told {
            Told::Each => row.put(slot, Value::List(edges.map(Element::into_value).collect())),
            Told::One => row.put(
                slot,
                edges.next().map_or_else(|| Value::Null.into(), Held::from),
            ),
        }
    }
}
