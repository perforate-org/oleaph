//! The vertices of a label, those first whose vectors an index has nearest to
//! something, and after them all others.

use oleaph_graph::GlobalVertexId;

use super::nearest::question::criterion;
use super::worded::{Left, Rest};
use super::{MORE, vertices};
use crate::catalog::index::farness::from_there_on;
use crate::catalog::index::scoring::{
    Among, Look, Population, Scored, Scoring, Told, Topic, Vector,
};
use crate::plan::access::compared_alone;
use crate::plan::looking::{Asked, Closest};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// What a row is to have next.
#[derive(Debug, Clone)]
struct Turn {
    /// The row, no more than itself.
    row: Row,
    /// What the index is to be asked for; `None` where it has nothing in such an
    /// order, or has told of all that it has.
    look: Option<(Vector, Population)>,
    /// What comes next, and after the vertices that it was given.
    rest: Rest,
}

/// What a row is given: the vertices, and what comes after them, if anything may.
type Given = (Vec<GlobalVertexId>, Option<Rest>);

impl Turn {
    /// The first of `row`, or the next, where the index itself tells what is `asked`.
    fn of(
        sight: &Sight<'_>,
        (closest, asked): (&Closest, &[Asked]),
        row: &Row,
    ) -> Result<Self, Fault> {
        let rest = Rest::of(&row.held(closest.rest).value());
        let rest = rest.unwrap_or_else(|| Rest::new(f64::NEG_INFINITY, Left::Best(closest.first)));
        let to = sight.eval(&closest.to, row)?;
        // What is no such vector is for whoever works out how far it is to refuse.
        let to = Vector::of(&to).and_then(|to| closest.shape.fit(to.numbers()));
        let look = match (to, rest.left()) {
            (None, _) | (_, Left::Others) => None,
            (Some(to), Left::Best(_)) => {
                let criterion = criterion(sight, row, (asked, &closest.among.beside))?;
                let counted = criterion.filter(|_| !asked.is_empty());
                let counted = counted.map_or_else(Population::all, Population::whose);
                Some((to.into(), counted))
            }
        };
        Ok(Self {
            row: row.with([(closest.rest, leaph_gql::Value::Null)]),
            look,
            rest,
        })
    }

    /// What the index of `closest` is to be asked for it.
    fn scoring(&self, closest: &Closest) -> Option<Scoring> {
        let (to, counted) = self.look.as_ref()?;
        let Left::Best(most) = self.rest.left() else {
            return None;
        };
        Some(Scoring {
            looks: vec![Look {
                index: closest.index,
                topic: Topic::Vector(to.clone(), closest.shape.likeness()),
            }],
            among: Among::Best(most),
            counted: counted.clone(),
        })
    }
}

/// Those of `found` that there are and that have the label of `closest`, and those with
/// it that the query wrote.
async fn there<G: Graph>(
    known: &mut Known<'_, G>,
    closest: &Closest,
    found: &Told,
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    let label = closest.among.label;
    let are_there = known.settle(|sight| {
        let are_there = found.iter().map(|(vertex, _)| {
            let is_there = sight.has(*vertex);
            Ok(is_there && sight.labels(*vertex)?.contains(&label))
        });
        are_there.collect::<Result<Vec<bool>, Fault>>()
    });
    let found = found.iter().zip(are_there.await?);
    let found = found.filter_map(|((vertex, _), is_there)| is_there.then_some(*vertex));
    Ok(known.facts().told(label, found))
}

/// What the index of `closest` tells for each of `turns` that asks it; `None` for those
/// that do not, or where it cannot tell.
async fn told<G: Graph>(
    known: &Known<'_, G>,
    closest: &Closest,
    turns: &[Turn],
) -> Result<Vec<Option<Told>>, Broken<G::Error>> {
    let scorings: Vec<_> = turns.iter().map(|turn| turn.scoring(closest)).collect();
    let asked: Vec<_> = scorings.iter().flatten().cloned().collect();
    let answers = if asked.is_empty() {
        Vec::new()
    } else {
        let (graph, _) = known.parts();
        graph.scored(&asked).await.map_err(Broken::Unread)?
    };
    let mut answers = answers.into_iter();
    let told = scorings.iter().map(|scoring| {
        let Scored::Told(looks) = scoring.as_ref().and_then(|_| answers.next())? else {
            return None;
        };
        looks.into_iter().next()
    });
    Ok(told.collect())
}

/// Whether an index that was `asked` for so many of the best `told` of as many, so that
/// it may have more.
fn is_full(told: &Told, asked: u32) -> bool {
    usize::try_from(asked).is_ok_and(|asked| told.len() >= asked)
}

/// What `turn` is given next, where the index `told` of these, if of any.
async fn next<G: Graph>(
    known: &mut Known<'_, G>,
    closest: &Closest,
    (turn, told): (&Turn, Option<Told>),
) -> Result<Given, Broken<G::Error>> {
    let (mut vertices, fit) = match &told {
        None => (vertices(known, Some(closest.among.label)).await?, None),
        Some(found) => {
            let (fit, left) = match (turn.rest.left(), found.last()) {
                (Left::Best(asked), Some((_, score))) if is_full(found, asked) => {
                    // Once no more can be asked for, all vertices of the label are looked at.
                    let more = asked.checked_mul(MORE).map_or(Left::Others, Left::Best);
                    (from_there_on(closest.shape.likeness(), *score), more)
                }
                _ => (f64::INFINITY, Left::Others),
            };
            (there(known, closest, found).await?, Some((fit, left)))
        }
    };
    vertices.retain(|vertex| !turn.rest.has(*vertex));
    let rest = fit.map(|(fit, left)| turn.rest.after(fit, left, &vertices));
    Ok((vertices, rest))
}

/// A row for each of the first few vertices that `closest` finds for one of `rows`, or of
/// those that come after the ones before. The last says what comes after it, if anything
/// may.
pub(in crate::run) async fn closest<G: Graph>(
    known: &mut Known<'_, G>,
    closest: &Closest,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let asked = compared_alone(&closest.among, closest.vertex).unwrap_or_default();
    let of = (closest, asked.as_slice());
    let turns = known.settle(|sight| {
        let turns = rows.iter().map(|row| Turn::of(sight, of, row));
        turns.collect::<Result<Vec<_>, _>>()
    });
    let mut turns = turns.await?;
    let mut out = known.facts().gather();
    while !turns.is_empty() {
        let answers = told(known, closest, &turns).await?;
        let mut again = Vec::new();
        for (turn, told) in turns.into_iter().zip(answers) {
            let (vertices, rest) = next(known, closest, (&turn, told)).await?;
            if vertices.is_empty() {
                let Turn { row, look, .. } = turn;
                again.extend(rest.map(|rest| Turn {
                    row,
                    look: look.filter(|_| matches!(rest.left(), Left::Best(_))),
                    rest,
                }));
                continue;
            }
            out.add(vertices.into_iter().map(|vertex| {
                let vertex = Element::Node(vertex).into_value();
                turn.row.with([(closest.vertex, vertex)])
            }))?;
            if let (Some(rest), Some(last)) = (rest, out.last_mut()) {
                last.put(closest.rest, rest.into_value());
            }
        }
        turns = again;
    }
    Ok(out.done())
}
