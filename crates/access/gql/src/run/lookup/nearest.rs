//! The vertices that an index tells are nearest to something: of those that rows
//! have, or of all with a label of which some conditions are true.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;
use oleaph_data::PropertyId;
use oleaph_graph::GlobalVertexId;

use self::question::Question;
use super::{scored, vertices};
use crate::catalog::index::scoring::{Among, Population, Scoring, shortlist};
use crate::catalog::permit::criterion::Criterion;
use crate::plan::access::compared_alone;
use crate::plan::looking::{Alike, Asked, Candidates, Labeled, Nearest, Nearness};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::facts::changed::is_new;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::group::places;

mod question;

/// How many times as many are asked for when some of those told of were none.
const MORE: u32 = 4;

/// Which vertices an index is to tell of.
enum Told {
    /// These, each of which a row has or conditions are true of.
    These(Population),
    /// Those of which it says itself that conditions are true of them: whether
    /// they are is still to be seen.
    Whose(Population),
}

/// A question that has not all its vertices yet.
struct Open<'q> {
    /// Its place among all of them.
    at: usize,
    question: &'q Question,
    told: Told,
    /// How many are to be asked for.
    most: u32,
}

/// The vertices that a question comes to, each with how near it is.
type Found = BTreeMap<GlobalVertexId, f64>;

/// The values that `alike` stands for, for `row`, but for NULL, which nothing is
/// equal to.
fn values(sight: &Sight<'_>, alike: &Alike, row: &Row) -> Result<Vec<Value>, Fault> {
    let mut all = match alike {
        Alike::This(one) => vec![sight.eval(one, row)?],
        Alike::Any(each) => {
            let each = each.iter().map(|one| sight.eval(one, row));
            each.collect::<Result<_, _>>()?
        }
        Alike::In(list) => {
            let list = sight.eval(list, row)?;
            if let Value::List(each) = list {
                each
            } else if matches!(list, Value::Null) {
                Vec::new()
            } else {
                return Err(Fault::NotAList);
            }
        }
    };
    all.retain(|value| !matches!(value, Value::Null));
    Ok(all)
}

/// What is so of the vertices that go with `asked` for `row`, if an index says it
/// that has the properties `beside`.
fn criterion(
    sight: &Sight<'_>,
    (asked, beside): (&[Asked], &[PropertyId]),
    row: &Row,
) -> Result<Option<Criterion>, Fault> {
    let mut all = Vec::with_capacity(asked.len());
    for (property, op, alike) in asked {
        let values = values(sight, alike, row)?;
        let one = if values.is_empty() {
            Some(Criterion::Any(Vec::new()))
        } else {
            Criterion::asked((*property, (*op).into()), &values, beside)
        };
        let Some(one) = one else {
            return Ok(None);
        };
        all.push(one);
    }
    Ok(Some(Criterion::All(all)))
}

/// `row` with `vertex`, as `nearest` has it.
fn with(nearest: &Nearest, row: &Row, vertex: GlobalVertexId) -> Row {
    row.with([(nearest.vertex, Element::Node(vertex))])
}

/// Those of `vertices` that there are, have the label of `labeled` and of which its
/// conditions are true, for `row`.
async fn holding<G: Graph>(
    known: &mut Known<'_, G>,
    (nearest, labeled): (&Nearest, &Labeled),
    row: &Row,
    vertices: impl Iterator<Item = GlobalVertexId>,
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    let vertices: Vec<_> = vertices.collect();
    let are_there = known.settle(|sight| {
        let are_there = vertices.iter().map(|vertex| {
            let is_there = sight.has(*vertex);
            let labels = sight.labels(*vertex)?;
            Ok(is_there && labels.contains(&labeled.label))
        });
        are_there.collect::<Result<Vec<bool>, Fault>>()
    });
    let are_there = are_there.await?;
    let vertices = vertices.into_iter().zip(are_there);
    let vertices: Vec<_> = vertices
        .filter_map(|(vertex, is_there)| is_there.then_some(vertex))
        .collect();
    let mut rows = known.facts().gather();
    rows.add(vertices.iter().map(|vertex| with(nearest, row, *vertex)))?;
    let are_so = known.each_is(&labeled.whose, &rows.done()).await?;
    let vertices = vertices.into_iter().zip(are_so);
    Ok(vertices
        .filter_map(|(vertex, is_so)| is_so.then_some(vertex))
        .collect())
}

/// Which of all vertices of `labeled` the index is to tell of for each of
/// `questions`.
async fn labeled<G: Graph>(
    known: &mut Known<'_, G>,
    (nearest, labeled): (&Nearest, &Labeled),
    questions: &[Option<Question>],
) -> Result<Vec<Told>, Broken<G::Error>> {
    let asked = compared_alone(labeled, nearest.vertex);
    let criteria = known.settle(|sight| {
        let criteria = questions.iter().map(|question| {
            let Some((of, asked)) = question.as_ref().zip(asked.as_ref()) else {
                return Ok(None);
            };
            criterion(sight, (asked, &labeled.beside), &of.row)
        });
        criteria.collect::<Result<Vec<_>, _>>()
    });
    let criteria = criteria.await?;
    let mut all = None;
    let mut told = Vec::with_capacity(questions.len());
    for (question, criterion) in questions.iter().zip(criteria) {
        told.push(match (question, criterion) {
            (None, _) => Told::These(Population::only([])),
            (Some(_), Some(Criterion::All(none))) if none.is_empty() => {
                Told::Whose(Population::all())
            }
            (Some(_), Some(criterion)) => Told::Whose(Population::whose(criterion)),
            (Some(question), None) => {
                let all = match &all {
                    Some(all) => all,
                    None => all.insert(vertices(known, Some(labeled.label)).await?),
                };
                let of = (nearest, labeled);
                let those = holding(known, of, &question.row, all.iter().copied());
                Told::These(Population::only(those.await?))
            }
        });
    }
    Ok(told)
}

/// Which of the vertices of `rows`, each of the question at its one of `places`,
/// the index is to tell of for each of `questions`.
fn of_rows(
    nearest: &Nearest,
    (rows, places): (&[Row], &[usize]),
    questions: &[Option<Question>],
) -> Vec<Told> {
    let mut each = vec![Vec::new(); questions.len()];
    for (row, place) in rows.iter().zip(places) {
        // An index has what was there before the query wrote anything.
        let vertex = row.held(nearest.vertex).vertex();
        let vertex = vertex.filter(|vertex| !is_new(*vertex));
        if let (Some(vertex), Some(those)) = (vertex, each.get_mut(*place)) {
            those.push(vertex);
        }
    }
    let each = each.into_iter();
    each.map(|those| Told::These(Population::only(those)))
        .collect()
}

/// The vertices that each of `questions` comes to, of those that the index is
/// `told` to choose from.
async fn found<G: Graph>(
    known: &mut Known<'_, G>,
    nearest: &Nearest,
    (questions, whom): (&[Option<Question>], Vec<Told>),
) -> Result<Vec<Found>, Broken<G::Error>> {
    let mut found = vec![Vec::new(); questions.len()];
    let open = questions.iter().zip(whom).enumerate();
    let open = open.filter_map(|(at, (question, told))| {
        let question = question.as_ref()?;
        let is_none = matches!(&told, Told::These(these) if these.vertices() == Some(&[]));
        (!is_none).then(|| Open {
            at,
            question,
            told,
            most: question.window(),
        })
    });
    let mut open: Vec<_> = open.collect();
    while !open.is_empty() {
        let scorings = open.iter().map(|open| Scoring {
            looks: open.question.looks.clone(),
            among: Among::Best(open.most),
            counted: match &open.told {
                Told::These(those) | Told::Whose(those) => those.clone(),
            },
        });
        let scorings: Vec<_> = scorings.collect();
        let answers = scored::told(known, &scorings).await?;
        let mut again = Vec::new();
        for (one, mut told) in open.into_iter().zip(answers) {
            if let (Told::Whose(_), Candidates::Labeled(labeled)) = (&one.told, &nearest.among) {
                let of = (nearest, labeled);
                let vertices: BTreeSet<_> =
                    told.iter().flatten().map(|(vertex, _)| *vertex).collect();
                let those = holding(known, of, &one.question.row, vertices.into_iter()).await?;
                let those: BTreeSet<_> = those.into_iter().collect();
                let window = one.question.window();
                let is_enough = told
                    .iter()
                    .all(|best| is_enough(best, one.most, (&those, window)));
                if !is_enough && one.most < u32::MAX {
                    again.push(Open {
                        most: one.most.saturating_mul(MORE),
                        ..one
                    });
                    continue;
                }
                for best in &mut told {
                    best.retain(|(vertex, _)| those.contains(vertex));
                }
            }
            shortlist(&mut told, one.question.window());
            if let Some(found) = found.get_mut(one.at) {
                *found = one.question.ranked(told);
            }
        }
        open = again;
    }
    look_again(known, questions, &mut found).await?;
    let questions = questions.iter().zip(found);
    let found = questions.map(|(question, mut found)| {
        found.truncate(question.as_ref().map_or(0, |question| question.most));
        found.into_iter().collect()
    });
    Ok(found.collect())
}

/// Whether `best`, of which no more than `most` were asked for, tells of as many of
/// `those` as are wanted, or of all.
fn is_enough(
    best: &[(GlobalVertexId, f64)],
    most: u32,
    (those, wanted): (&BTreeSet<GlobalVertexId>, u32),
) -> bool {
    let many = |some: u32| usize::try_from(some).unwrap_or(usize::MAX);
    if best.len() < many(most) {
        return true;
    }
    // What comes after was told for another look: there may be better than that.
    let best = best.iter().take(many(most));
    let so = best.filter(|(vertex, _)| those.contains(vertex));
    so.count() >= many(wanted)
}

/// Ranks again what each of `questions` `found` that asks for it.
async fn look_again<G: Graph>(
    known: &Known<'_, G>,
    questions: &[Option<Question>],
    found: &mut [Vec<(GlobalVertexId, f64)>],
) -> Result<(), Broken<G::Error>> {
    let some = questions.iter().flatten();
    if !some.clone().any(|question| question.again.is_some()) {
        return Ok(());
    }
    let mut ranked: Vec<_> = questions
        .iter()
        .zip(found)
        .filter_map(|(question, found)| {
            let again = question.as_ref()?.again.as_ref()?;
            (!found.is_empty()).then_some((again, found))
        })
        .collect();
    let looks = ranked.iter().map(|(again, found)| {
        let these = found.iter().map(|(vertex, _)| *vertex);
        (again.look.clone(), Among::These(these.collect()))
    });
    let told = scored::each_told(known, looks).await?;
    for ((again, found), told) in ranked.iter_mut().zip(told) {
        again.rank(found, told);
    }
    Ok(())
}

/// What a row has that says how near something is that an index gave `score`.
#[expect(
    clippy::float_arithmetic,
    reason = "how near something is, is a fraction"
)]
fn told(nearness: Nearness, score: f64) -> Value {
    Value::Float64(match nearness {
        Nearness::Score => score,
        Nearness::Distance => 1.0 - score,
    })
}

/// Those of `rows` whose vertex is one of the nearest, or a row for each of these
/// for each of `rows`, with how near it is.
pub(in crate::run) async fn nearest<G: Graph>(
    known: &mut Known<'_, G>,
    nearest: &Nearest,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let keys = rows.iter().map(|row| {
        let held = nearest
            .by
            .iter()
            .map(|slot| row.held(*slot).value().into_owned());
        held.collect()
    });
    let places = places(keys.collect());
    let mut firsts: Vec<&Row> = Vec::new();
    for (row, place) in rows.iter().zip(&places) {
        if *place == firsts.len() {
            firsts.push(row);
        }
    }
    let questions = known.settle(|sight| {
        let questions = firsts.iter().map(|row| Question::of(sight, nearest, row));
        questions.collect::<Result<Vec<_>, _>>()
    });
    let questions = questions.await?;
    let told_of = match &nearest.among {
        Candidates::Rows => of_rows(nearest, (rows, &places), &questions),
        Candidates::Labeled(all) => labeled(known, (nearest, all), &questions).await?,
    };
    let found = found(known, nearest, (&questions, told_of)).await?;
    let (put, nearness) = nearest.put;
    let mut out = known.facts().gather();
    for (row, place) in rows.iter().zip(places) {
        let Some(found) = found.get(place) else {
            continue;
        };
        if let Candidates::Labeled(_) = nearest.among {
            out.add(found.iter().map(|(vertex, score)| {
                let mut beside = with(nearest, row, *vertex);
                beside.put(put, told(nearness, *score));
                beside
            }))?;
        } else if let Some(vertex) = row.held(nearest.vertex).vertex()
            && let Some(score) = found.get(&vertex)
        {
            let mut beside = row.clone();
            beside.put(put, told(nearness, *score));
            out.add([beside])?;
        }
    }
    Ok(out.done())
}
