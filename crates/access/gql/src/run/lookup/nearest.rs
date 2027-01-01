//! The vertices that an index tells are nearest to something: of those that rows
//! have, or of all with a label of which some conditions are true.

use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_data::{PropertyId, Reading};
use oleaph_graph::GlobalVertexId;

use super::{scored, vertices};
use crate::catalog::index::scoring::{Among, Population, Scoring, Topic, Vector};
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

/// How many times as many are asked for when some of those told of were none.
const MORE: u32 = 4;

/// What is asked for once for some of the rows.
struct Question {
    /// The first of these, which has in every place that this reads what they all
    /// have.
    row: Row,
    /// What the vertices are to be near to.
    topic: Topic,
    /// How many there are to be at most.
    most: usize,
}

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

/// What `nearest` looks for where its `value` is that; `None` where it is NULL.
fn topic(nearest: &Nearest, value: &Value) -> Result<Option<Topic>, Fault> {
    if matches!(value, Value::Null) {
        return Ok(None);
    }
    match nearest.reading {
        Reading::Vector(shape) => {
            let vector = Vector::of(value).and_then(|vector| shape.fit(vector.numbers()));
            let vector = vector.ok_or_else(|| Fault::Unlike(shape.length()))?;
            Ok(Some(Topic::Vector(vector.into())))
        }
        Reading::Meaning | Reading::Words => {
            let Value::Text(text) = value else {
                return Err(Fault::Meaningless);
            };
            Ok(Some(Topic::Meaning(text.as_str().into())))
        }
    }
}

/// What `row` asks for, if that is anything.
fn question(sight: &Sight<'_>, nearest: &Nearest, row: &Row) -> Result<Option<Question>, Fault> {
    let topic = topic(nearest, &sight.eval(&nearest.to, row)?)?;
    let most = sight.eval(&nearest.most, row)?.as_i128();
    let most = most.and_then(|most| usize::try_from(most).ok());
    let most = most.ok_or(Fault::NotACount)?;
    Ok(topic.filter(|_| most > 0).map(|topic| Question {
        row: row.clone(),
        topic,
        most,
    }))
}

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
    let mut found = vec![Found::new(); questions.len()];
    let open = questions.iter().zip(whom).enumerate();
    let open = open.filter_map(|(at, (question, told))| {
        let question = question.as_ref()?;
        let is_none = matches!(&told, Told::These(these) if these.vertices() == Some(&[]));
        (!is_none).then(|| Open {
            at,
            question,
            told,
            most: u32::try_from(question.most).unwrap_or(u32::MAX),
        })
    });
    let mut open: Vec<_> = open.collect();
    while !open.is_empty() {
        let scorings = open.iter().map(|open| Scoring {
            index: nearest.index,
            topic: open.question.topic.clone(),
            among: Among::Best(open.most),
            counted: match &open.told {
                Told::These(those) | Told::Whose(those) => those.clone(),
            },
        });
        let scorings: Vec<_> = scorings.collect();
        let answers = scored::told(known, &scorings).await?;
        let mut again = Vec::new();
        for (one, mut best) in open.into_iter().zip(answers) {
            best.sort_by(|(this, near), (that, far)| far.total_cmp(near).then(this.cmp(that)));
            let is_full = u32::try_from(best.len()).is_ok_and(|all| all >= one.most);
            if let (Told::Whose(_), Candidates::Labeled(labeled)) = (&one.told, &nearest.among) {
                let of = (nearest, labeled);
                let vertices = best.iter().map(|(vertex, _)| *vertex);
                let those = holding(known, of, &one.question.row, vertices).await?;
                best.retain(|(vertex, _)| those.contains(vertex));
            }
            best.truncate(one.question.most);
            let is_met = best.len() >= one.question.most || one.most == u32::MAX;
            if let Some(found) = found.get_mut(one.at) {
                *found = best.into_iter().collect();
            }
            if is_full && !is_met {
                again.push(Open {
                    most: one.most.saturating_mul(MORE),
                    ..one
                });
            }
        }
        open = again;
    }
    Ok(found)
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
        let questions = firsts.iter().map(|row| question(sight, nearest, row));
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
