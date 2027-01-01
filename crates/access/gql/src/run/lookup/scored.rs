//! How well the texts of vertices go with some words, by what the indexes of
//! these texts say.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::catalog::index::IndexId;
use crate::catalog::index::scoring::{Among, Look, Population, Scored, Scoring, Told, Topic};
use crate::plan::Score;
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::facts::changed::is_new;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// What the score of a row is asked for by.
enum Asked {
    /// Nothing: there is no vertex, or no words.
    Null,
    /// An index does not have the vertex, so that no word is found in it.
    Unread,
    /// The vertex, of an index, and the words.
    Of(IndexId, Arc<str>, GlobalVertexId),
}

/// What the score of `row` is asked for by, as `score` says.
fn asked(sight: &Sight<'_>, score: &Score, row: &Row) -> Result<Asked, Fault> {
    let of = sight.eval(&score.of, row)?;
    let Some(words) = words(sight, score, row)? else {
        return Ok(Asked::Null);
    };
    if matches!(of, Value::Null) {
        return Ok(Asked::Null);
    }
    let Some(Element::Node(vertex)) = Element::of(&of) else {
        return Err(Fault::NoText);
    };
    let vertex = *vertex;
    let labels = sight.labels(vertex)?;
    // An index has what was there before the query wrote anything.
    let index = score.index(labels).filter(|_| !is_new(vertex));
    Ok(index.map_or(Asked::Unread, |index| Asked::Of(index, words, vertex)))
}

/// The words that `score` is of for `row`; `None` where that is NULL.
pub(super) fn words(
    sight: &Sight<'_>,
    score: &Score,
    row: &Row,
) -> Result<Option<Arc<str>>, Fault> {
    let words = sight.eval(&score.words, row)?;
    if let Value::Text(words) = &words {
        return Ok(Some(words.as_str().into()));
    }
    let is_null = matches!(words, Value::Null);
    is_null.then_some(None).ok_or(Fault::NoWords)
}

/// What each look of each of `scorings` finds.
pub(super) async fn told<G: Graph>(
    known: &Known<'_, G>,
    scorings: &[Scoring],
) -> Result<Vec<Vec<Told>>, Broken<G::Error>> {
    if scorings.is_empty() {
        return Ok(Vec::new());
    }
    let (graph, _) = known.parts();
    let told = graph.scored(scorings).await.map_err(Broken::Unread)?;
    let told = told.into_iter().map(|told| match told {
        Scored::Told(found) => Ok(found),
        Scored::Unbuilt => Err(Fault::Unscored.into()),
        Scored::Never => Err(Fault::Unscorable.into()),
    });
    told.collect()
}

/// What each of `looks` finds of the vertices beside it, and of no others, by
/// itself.
pub(super) async fn each_told<G: Graph>(
    known: &Known<'_, G>,
    looks: impl Iterator<Item = (Look, Among)>,
) -> Result<Vec<Told>, Broken<G::Error>> {
    let scorings = looks.map(|(look, among)| Scoring {
        looks: vec![look],
        among,
        counted: Population::all(),
    });
    let told = told(known, &scorings.collect::<Vec<_>>()).await?;
    Ok(told.into_iter().flatten().collect())
}

/// `rows`, each with its `score`: zero for a vertex in whose text there is none
/// of the words, and NULL where there is no vertex or are no words.
pub(crate) async fn score<G: Graph>(
    known: &mut Known<'_, G>,
    score: &Score,
    rows: Cow<'_, [Row]>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let mut rows = rows.into_owned();
    let asked = known.settle(|sight| {
        let asked = rows.iter().map(|row| asked(sight, score, row));
        asked.collect::<Result<Vec<_>, _>>()
    });
    let asked = asked.await?;
    let mut together: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for each in &asked {
        if let Asked::Of(index, words, vertex) = each {
            let same = together.entry((*index, Arc::clone(words)));
            let _new = same.or_default().insert(*vertex);
        }
    }
    let looks = together.iter().map(|((index, words), vertices)| {
        let topic = Topic::Words(Arc::clone(words));
        let these = Among::These(vertices.iter().copied().collect());
        (
            Look {
                index: *index,
                topic,
            },
            these,
        )
    });
    let answers = each_told(known, looks).await?;
    let mut fits = BTreeMap::new();
    for ((index, words), found) in together.keys().zip(answers) {
        let by = (*index, &**words);
        fits.extend(found.into_iter().map(|(vertex, fit)| ((by, vertex), fit)));
    }
    for (row, of) in rows.iter_mut().zip(&asked) {
        let value = match of {
            Asked::Null => Value::Null,
            Asked::Unread => Value::Float64(0.0),
            Asked::Of(index, words, vertex) => {
                let fit = fits.get(&((*index, &**words), *vertex));
                Value::Float64(fit.copied().unwrap_or_default())
            }
        };
        row.put(score.slot, value);
    }
    Ok(rows)
}
