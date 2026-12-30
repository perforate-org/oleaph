//! What an index of words says of a graph held in memory: how often a text has
//! any of the words asked for. The word `*`, which each text has, tells how many
//! texts there are, as a real score does in its way.

use std::sync::atomic::Ordering;

use leaph_gql_eval::scalar::eval_compare_expr;
use oleaph_data::{NodeId, Record, Value as _, Worded, WordedAs};
use oleaph_gql::{
    Among, Carriers, Criterion, Finds, IndexId, Population, RecordOf, Scored, Scoring, Value,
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

/// What the graph says of each of `scorings`.
pub(super) fn scored(held: &Held, scorings: &[Scoring]) -> Vec<Scored> {
    let scored = scorings.iter().map(|scoring| {
        if held.unbuilt.contains(&scoring.index) {
            return Scored::Unbuilt;
        }
        let index = held.catalog.indexes().get(scoring.index).unwrap();
        assert_eq!(index.finds(), Finds::Words, "one of values has no words");
        let property = index.plain().unwrap().alone().unwrap();
        let Carriers::Nodes(label) = index.carriers() else {
            panic!("only texts of nodes have scores");
        };
        let these = match &scoring.among {
            Among::These(vertices) => vertices.clone(),
            Among::Best(_) => held.with_label(label),
        };
        if matches!(scoring.counted, Population::Where(_)) {
            let _before = held.told_apart.fetch_add(1, Ordering::Relaxed);
        }
        let counts = |vertex: &&GlobalVertexId| match &scoring.counted {
            Population::All => true,
            Population::Only(counted) => {
                assert!(counted.is_sorted(), "they are in their order");
                counted.binary_search(vertex).is_ok()
            }
            Population::Where(criterion) => {
                let kept = kept(held, scoring.index, **vertex);
                kept.is_some_and(|kept| is_so(criterion, &WordedAs::from_bytes(kept).unwrap()))
            }
        };
        let text_of = |vertex: &GlobalVertexId| {
            let record = held.records.get(&RecordOf::vertex(*vertex))?;
            let record = Record::from_bytes(record.clone()).unwrap();
            let value = Value::from_binary_bytes(record.get(property)?).unwrap();
            let Value::Text(text) = value else {
                return None;
            };
            Some(text)
        };
        let labelled = held.with_label(label);
        let texts = labelled.iter().filter(counts).filter_map(text_of);
        let texts = texts.count();
        let scores = these.iter().filter(counts).filter_map(|vertex| {
            let text = text_of(vertex)?;
            let words: Vec<_> = scoring.words.split_whitespace().collect();
            let found = text.split_whitespace().filter(|word| words.contains(word));
            let every = if words.contains(&"*") { texts } else { 0 };
            let found = u32::try_from(found.count() + every).unwrap();
            (found > 0).then(|| (*vertex, f64::from(found)))
        });
        let mut scores: Vec<_> = scores.collect();
        if let Among::Best(most) = scoring.among {
            let _before = held.best.fetch_add(1, Ordering::Relaxed);
            scores.sort_by(|(_, one), (_, other)| other.total_cmp(one));
            scores.truncate(usize::try_from(most).unwrap());
        } else {
            let _before = held.these.fetch_add(1, Ordering::Relaxed);
        }
        Scored::Told(scores)
    });
    scored.collect()
}
