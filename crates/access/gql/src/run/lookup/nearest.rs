//! The vertices that an index tells are nearest to something: of those that rows
//! have, or of all with a label of which some conditions are true.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use self::question::Question;
use super::{MORE, scored, vertices};
use crate::catalog::index::farness::distance;
use crate::catalog::index::scoring::{Among, Population, Scoring, Told as Ranking, shortlist};
use crate::catalog::permit::criterion::Criterion;
use crate::plan::access::compared_alone;
use crate::plan::looking::{Candidates, Labeled, Nearest, Nearness};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::facts::changed::is_new;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::group::places;

mod onward;
pub(super) mod question;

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

/// `row` with `vertex`, as `nearest` has it.
fn with(nearest: &Nearest, row: &Row, vertex: GlobalVertexId) -> Row {
    row.with([(nearest.vertex, Element::Node(vertex))])
}

/// Those of `vertices` that there are, have the label of `labeled` and of which its
/// conditions are true, for `question`.
async fn holding<G: Graph>(
    known: &mut Known<'_, G>,
    (nearest, labeled): (&Nearest, &Labeled),
    question: &Question,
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
    rows.add(question.rows(nearest, &vertices))?;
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
            of.criterion(sight, (asked, &labeled.beside))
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
                let those = holding(known, of, question, all.iter().copied());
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

/// What each look of `open` `told` of, without the vertices of which the conditions are
/// not true; `None` where too few are left and more are to be asked for.
async fn held<G: Graph>(
    known: &mut Known<'_, G>,
    nearest: &Nearest,
    open: &Open<'_>,
    mut told: Vec<Ranking>,
) -> Result<Option<Vec<Ranking>>, Broken<G::Error>> {
    let (Told::Whose(_), Candidates::Labeled(labeled)) = (&open.told, &nearest.among) else {
        return Ok(Some(told));
    };
    let vertices = told.iter().flatten().map(|(vertex, _)| *vertex);
    let vertices: BTreeSet<_> = vertices.collect();
    let of = (nearest, labeled);
    let those = holding(known, of, open.question, vertices.into_iter()).await?;
    let those: BTreeSet<_> = those.into_iter().collect();
    let wanted = (&those, open.question.window());
    let mut each = told.iter();
    if !each.all(|best| is_enough(best, open.most, wanted)) {
        return Ok(None);
    }
    for best in &mut told {
        best.retain(|(vertex, _)| those.contains(vertex));
    }
    Ok(Some(told))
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
            looks: open.question.looks().to_vec(),
            among: Among::Best(open.most),
            counted: match &open.told {
                Told::These(those) | Told::Whose(those) => those.clone(),
            },
        });
        let scorings: Vec<_> = scorings.collect();
        let answers = scored::told(known, &scorings).await?;
        let mut again = Vec::new();
        for (one, answer) in open.into_iter().zip(answers) {
            let Some(mut told) = held(known, nearest, &one, answer).await? else {
                again.push(Open {
                    most: one.most.saturating_mul(MORE),
                    ..one
                });
                continue;
            };
            shortlist(&mut told, one.question.window());
            if let Some(found) = found.get_mut(one.at) {
                *found = one.question.ranked(told);
            }
        }
        open = again;
    }
    look_again(known, questions, &mut found).await?;
    for (question, best) in questions.iter().zip(&mut found) {
        best.truncate(question.as_ref().map_or(0, Question::most));
    }
    if let Some(onward) = &nearest.onward {
        found = onward::linked(known, onward, (questions, found)).await?;
    }
    let each = found.into_iter().map(Found::from_iter);
    Ok(each.collect())
}

/// Whether `best`, of which no more than `most` were asked for, tells of as many of
/// `those` as are wanted, or of all, as it does where as many were asked for as can be.
fn is_enough(
    best: &[(GlobalVertexId, f64)],
    most: u32,
    (those, wanted): (&BTreeSet<GlobalVertexId>, u32),
) -> bool {
    let many = |some: u32| usize::try_from(some).unwrap_or(usize::MAX);
    if most == u32::MAX || best.len() < many(most) {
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
    if !some.clone().any(|question| question.again().is_some()) {
        return Ok(());
    }
    let mut ranked: Vec<_> = questions
        .iter()
        .zip(found)
        .filter_map(|(question, best)| {
            let again = question.as_ref()?.again()?;
            (!best.is_empty()).then_some((again, best))
        })
        .collect();
    let looks = ranked.iter().map(|(again, best)| {
        let these = best.iter().map(|(vertex, _)| *vertex);
        (again.look().clone(), Among::These(these.collect()))
    });
    let answers = scored::each_told(known, looks).await?;
    for ((again, best), answer) in ranked.iter_mut().zip(answers) {
        again.rank(best, answer);
    }
    Ok(())
}

/// What a row has that says how near something is that an index gave `score`.
fn told(nearness: Nearness, score: f64) -> Value {
    Value::Float64(match nearness {
        Nearness::Score => score,
        Nearness::Distance(likeness) => distance(likeness, score),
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
                let mut beside = row.with([(nearest.found(), Element::Node(*vertex))]);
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

#[cfg(test)]
mod tests {
    use super::{BTreeSet, GlobalVertexId, is_enough};

    #[test]
    fn more_are_asked_for_while_too_few_of_the_best_are_wanted() {
        let vertex = |bits| GlobalVertexId::from_bits(bits).unwrap();
        let best = [1, 2, 3].map(|bits| (vertex(bits), 0.0));
        let those: BTreeSet<_> = [1, 3].map(vertex).into();
        for (most, wanted, enough) in [
            (4, 3, true), // These are all.
            (3, 2, true),
            (3, 3, false),
            (2, 1, true),
            (2, 2, false), // The third was told for another look.
        ] {
            assert_eq!(
                is_enough(&best, most, (&those, wanted)),
                enough,
                "{most} {wanted}"
            );
        }
    }
}
