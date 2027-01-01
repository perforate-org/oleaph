//! What an index of texts or vectors says of a graph held in memory. One of words
//! says how often a text has any of the words asked for. The word `*`, which each text has, tells how many
//! texts there are, as a real score does in its way. What a text means is taken
//! to be which share of its words the question has, less a half.

use std::sync::atomic::Ordering;

use lara_graph::NodeLabel;
use leaph_gql_eval::scalar::eval_compare_expr;
use oleaph_data::{Likeness, NodeId, PropertyId, Reading, Record, Value as _, Worded, WordedAs};
use oleaph_gql::{
    Among, Carriers, Criterion, Finds, IndexId, Look, Population, RecordOf, Scored, Scoring, Topic,
    Value, Vector, score_of, shortlist,
};
use oleaph_graph::GlobalVertexId;

use super::Held;

/// What index `id` has beside the text of `vertex`.
fn kept(held: &Held, index: IndexId, vertex: GlobalVertexId) -> Option<&[u8]> {
    let number = u32::try_from(vertex.node().index()).unwrap();
    let node = NodeId::new(vertex.vgp().get(), number);
    let index = index.get();
    let entry = held.entries.get(&Worded { index, node }.key())?;
    Some(entry.as_slice())
}

/// Whether `criterion` is so by what is `kept`.
fn is_so(criterion: &Criterion, kept: &WordedAs) -> bool {
    match criterion {
        Criterion::Label(label) => kept.labels.contains(&label.id()),
        Criterion::All(all) => all.iter().all(|one| is_so(one, kept)),
        Criterion::Any(any) => any.iter().any(|one| is_so(one, kept)),
        Criterion::Fact(fact) => {
            let mut beside = kept.beside.iter();
            let there = beside.find(|(property, _)| *property == fact.property());
            there.is_some_and(|(_, there)| {
                let there = Value::from_binary_bytes(there).unwrap();
                fact.values().any(|value| {
                    let op = fact.comparison().op();
                    eval_compare_expr(there.clone(), op, value) == Ok(Value::Bool(true))
                })
            })
        }
    }
}

/// How many of the words of `text` are among `words`.
fn shared(words: &str, text: &str) -> usize {
    let words: Vec<_> = words.split_whitespace().collect();
    let found = text.split_whitespace();
    found.filter(|word| words.contains(word)).count()
}

/// How well those of `these` that are `counted` go with the topic of `look`; `None`
/// where that is not to be told yet.
#[expect(clippy::float_arithmetic, reason = "scores are fractions")]
fn told(
    held: &Held,
    look: &Look,
    (these, counted): (&[GlobalVertexId], &Population),
) -> Option<Vec<(GlobalVertexId, f64)>> {
    if held.unbuilt.contains(&look.index) {
        return None;
    }
    let (property, reading) = of(held, look.index);
    let counts = |vertex: &&GlobalVertexId| {
        let is_counted = counted.vertices().is_none_or(|counted| {
            assert!(counted.is_sorted(), "they are in their order");
            counted.binary_search(vertex).is_ok()
        });
        is_counted
            && counted.criterion().is_none_or(|criterion| {
                let kept = kept(held, look.index, **vertex);
                kept.is_some_and(|kept| is_so(criterion, &WordedAs::from_bytes(kept).unwrap()))
            })
    };
    let value_of = |vertex: &GlobalVertexId| {
        let record = held.records.get(&RecordOf::vertex(*vertex))?;
        let record = Record::from_bytes(record.clone()).unwrap();
        Some(Value::from_binary_bytes(record.get(property)?).unwrap())
    };
    let text_of = |vertex: &GlobalVertexId| {
        let Value::Text(text) = value_of(vertex)? else {
            return None;
        };
        Some(text)
    };
    let labelled = held.with_label(label(held, look.index));
    let texts = labelled.iter().filter(counts).filter_map(text_of);
    let texts = texts.count();
    let score = |vertex: &GlobalVertexId| match (&look.topic, reading) {
        (Topic::Words(words), Reading::Words) => {
            let found = shared(words, &text_of(vertex)?);
            let every = if words.split_whitespace().any(|word| word == "*") {
                texts
            } else {
                0
            };
            let found = u32::try_from(found + every).unwrap();
            (found > 0).then(|| f64::from(found))
        }
        (Topic::Meaning(about), Reading::Meaning) => {
            let text = text_of(vertex)?;
            let [found, all] = [shared(about, &text), text.split_whitespace().count()]
                .map(|count| f64::from(u32::try_from(count).unwrap()));
            Some(found / all - 0.5)
        }
        (Topic::Answer(about), Reading::Meaning) => {
            let found = shared(about, &text_of(vertex)?);
            Some(f64::from(u32::try_from(found).unwrap()))
        }
        (Topic::Vector(near, by), Reading::Vector(shape)) => {
            assert_eq!(*by, shape.likeness(), "it is asked as the index is");
            let own = shape.fit(Vector::of(&value_of(vertex)?)?.numbers())?;
            let near = near.numbers();
            assert_eq!(near.len(), own.len(), "no other is asked for");
            let each = own.iter().zip(&near);
            let pairs = each.map(|(a, b)| (f64::from(*a), f64::from(*b)));
            Some(match by {
                Likeness::Cosine | Likeness::Dot => pairs.map(|(a, b)| a * b).sum(),
                Likeness::Euclidean => {
                    score_of(*by, -pairs.map(|(a, b)| (a - b).powi(2)).sum::<f64>())
                }
            })
        }
        (topic, reading) => panic!("{topic:?} is asked of an index of {reading:?}"),
    };
    let scores = these.iter().filter(counts);
    let scores = scores.filter_map(|vertex| Some((*vertex, score(vertex)?)));
    Some(scores.collect())
}

/// The label of the vertices that index `id` is of.
fn label(held: &Held, id: IndexId) -> NodeLabel {
    let Carriers::Nodes(label) = held.catalog.indexes().get(id).unwrap().carriers() else {
        panic!("only texts of nodes have scores");
    };
    label
}

/// What index `id` is of, and how it reads that.
fn of(held: &Held, id: IndexId) -> (PropertyId, Reading) {
    let index = held.catalog.indexes().get(id).unwrap();
    let Finds::Read(reading) = index.finds() else {
        panic!("one of values has no scores");
    };
    (index.plain().unwrap().alone().unwrap(), reading)
}

/// What the graph says of each of `scorings`.
pub(super) fn scored(held: &Held, scorings: &[Scoring]) -> Vec<Scored> {
    let scored = scorings.iter().map(|scoring| {
        let index = scoring.looks.first().unwrap().index;
        let these = match &scoring.among {
            Among::These(vertices) => vertices.clone(),
            Among::Best(_) => held.with_label(label(held, index)),
        };
        if scoring.counted.criterion().is_some() {
            let _before = held.told_apart.fetch_add(1, Ordering::Relaxed);
        }
        let looks = scoring.looks.iter();
        let told = looks.map(|look| told(held, look, (&these, &scoring.counted)));
        let Some(mut told) = told.collect::<Option<Vec<_>>>() else {
            return Scored::Unbuilt;
        };
        if let Among::Best(most) = scoring.among {
            let _before = held.best.fetch_add(1, Ordering::Relaxed);
            shortlist(&mut told, most);
        } else {
            let _before = held.these.fetch_add(1, Ordering::Relaxed);
        }
        Scored::Told(told)
    });
    scored.collect()
}
