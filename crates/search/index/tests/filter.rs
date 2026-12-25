//! Searches that keep to a filter.

use std::collections::BTreeSet;
use std::error::Error;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_index::{Encoder, Filter, Index, MAX_FACT_BYTES};
use oleaph_storage::Version;
use proptest::prelude::*;
use serde_json::{Value as Json, json};

type Tried<T = ()> = Result<T, Box<dyn Error>>;

/// Puts `documents` in at `at`, each at its number.
fn put(index: &Index, at: u64, documents: &[(u32, Json)]) -> Tried {
    let documents = documents.iter().map(|(key, json)| {
        (
            key.to_be_bytes().to_vec(),
            Some(json.to_string().into_bytes()),
        )
    });
    let _applied = index.apply(Version::new(at), documents)?;
    Ok(())
}

/// The numbers of the documents with the word `ship` that `filter` holds of.
fn found(index: &Index, filter: &Filter) -> Tried<BTreeSet<u32>> {
    let hits = index.search_where("ship", filter, 1000)?;
    let keys = hits.iter().map(|hit| hit.key().try_into());
    Ok(keys
        .map(|key| key.map(u32::from_be_bytes))
        .collect::<Result<_, _>>()?)
}

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

/// Holds an index of six documents, in as many parts.
fn six() -> Tried<Index> {
    let index = Index::new(Encoder::Lexical);
    let long = "ship ".repeat(MAX_FACT_BYTES);
    let documents = [
        json!({"t": "ship", "price": 100, "brand": "foo", "tags": ["a", "b"], "on": true}),
        json!({"t": "ship", "price": 99.5, "brand": "bar", "tags": [], "on": false}),
        json!({"t": "ship", "price": "100", "brand": "foobar", "size": {"w": 3}}),
        json!({"t": "ship", "price": null, "brand": long}),
        json!({"t": "ship", "price": -7, "tags": "b"}),
        json!({"t": "boat", "price": 100, "brand": "foo"}),
    ];
    for (n, document) in (0..).zip(documents) {
        put(&index, u64::from(n) + 1, &[(n, document)])?;
    }
    Ok(index)
}

#[test]
fn a_filter_is_true_false_or_unknown_as_in_sql() {
    let index = six().unwrap();
    let compare = |field, op, value| Filter::compare(field, op, &value).unwrap();
    let cases: [(Filter, &[u32]); 18] = [
        (compare("price", CmpOp::Eq, Value::Float64(100.0)), &[0]),
        (compare("price", CmpOp::Ne, Value::Int64(100)), &[1, 4]),
        (!compare("price", CmpOp::Ne, Value::Int64(100)), &[0]),
        (compare("price", CmpOp::Lt, Value::Int64(100)), &[1, 4]),
        (!compare("price", CmpOp::Lt, Value::Int64(100)), &[0]),
        (compare("price", CmpOp::Ge, text("0")), &[2]),
        (compare("price", CmpOp::Eq, Value::Null), &[]),
        (compare("price", CmpOp::Lt, Value::Null), &[]),
        (!compare("price", CmpOp::Eq, Value::Null), &[]),
        (compare("on", CmpOp::Ne, Value::Bool(true)), &[1]),
        (compare("tags", CmpOp::Eq, text("b")), &[0, 4]),
        (compare("tags", CmpOp::Ne, text("a")), &[4]),
        (compare("size.w", CmpOp::Gt, Value::Int64(2)), &[2]),
        (Filter::starts_with("brand", "foo"), &[0, 2]),
        (!Filter::starts_with("brand", "foo"), &[1]),
        (Filter::exists("brand"), &[0, 1, 2, 3]),
        (!Filter::exists("brand"), &[4]),
        (compare("none", CmpOp::Eq, Value::Int64(1)), &[]),
    ];
    let has = |filter: &Filter, expected: &[u32]| {
        let expected: BTreeSet<u32> = expected.iter().copied().collect();
        assert_eq!(found(&index, filter).unwrap(), expected, "{filter:?}");
    };
    for (filter, expected) in &cases {
        has(filter, expected);
    }
    let cheap = || compare("price", CmpOp::Lt, Value::Int64(100));
    let foo = || Filter::starts_with("brand", "foo");
    has(&cheap().and(!foo()), &[1]);
    has(&cheap().or(foo()), &[0, 1, 2, 4]);
    has(&foo().or(Filter::exists("brand")), &[0, 1, 2, 3]);
    has(&!cheap().or(foo()), &[]);
    has(&!cheap().and(foo()), &[0, 1]);
}

#[test]
fn what_has_no_order_is_not_compared_with() {
    let list = Value::List(vec![Value::Int64(1)]);
    assert!(Filter::compare("a", CmpOp::Eq, &list).is_err());
    assert!(Filter::compare("a", CmpOp::Lt, &Value::Bool(true)).is_err());
    assert!(Filter::compare("a", CmpOp::Eq, &Value::Float64(f64::NAN)).is_err());
}

#[test]
fn as_many_are_found_as_asked_however_few_the_filter_leaves() {
    let index = Index::new(Encoder::Lexical);
    let documents: Vec<(u32, Json)> = (0..2000)
        .map(|n| {
            (
                n,
                json!({"t": "ship ".repeat(if n % 500 == 0 { 1 } else { 3 }), "n": n % 500}),
            )
        })
        .collect();
    put(&index, 1, &documents).unwrap();
    let filter = Filter::compare("n", CmpOp::Eq, &Value::Int64(0)).unwrap();
    let hits = index.search_where("ship", &filter, 4).unwrap();
    assert_eq!(hits.len(), 4, "though 1,996 others rank higher or as high");
}

/// A document as the model has it: a number, a text, or neither.
type Stated = (Option<i64>, Option<String>);

fn stated() -> impl Strategy<Value = Stated> {
    (
        prop::option::of(-5_i64..5),
        prop::option::of("[ab\u{0}]{0,2}"),
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// However the documents were written over, merged and saved, a filter
    /// finds those that a look at each finds.
    #[test]
    fn a_filter_finds_what_a_look_at_each_document_finds(
        batches in prop::collection::vec(
            prop::collection::vec((0_u32..90, prop::option::of(stated())), 1..80), 1..12),
        number in -6_i64..6,
        bound in "[ab\u{0}]{0,2}",
    ) {
        let dir = tempfile::tempdir().unwrap();
        let index = Index::open(Encoder::Lexical, dir.path()).unwrap();
        let mut model = std::collections::BTreeMap::new();
        for (at, batch) in (1..).zip(&batches) {
            let changes = batch.iter().map(|(key, stated)| {
                let value = stated.as_ref().map(|(n, s)| {
                    json!({"t": "ship", "n": n, "s": s}).to_string().into_bytes()
                });
                (key.to_be_bytes().to_vec(), value)
            });
            let _applied = index.apply(Version::new(at), changes).unwrap();
            for (key, stated) in batch {
                let _before = match stated {
                    Some(stated) => model.insert(*key, stated.clone()),
                    None => model.remove(key),
                };
            }
            if at % 3 == 0 {
                index.tidy().unwrap();
            }
            if at % 5 == 0 {
                index.save().unwrap();
            }
        }
        let ops = [CmpOp::Eq, CmpOp::Ne, CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge];
        for op in ops {
            let holds = |order: std::cmp::Ordering| match op {
                CmpOp::Eq => order.is_eq(),
                CmpOp::Ne => order.is_ne(),
                CmpOp::Lt => order.is_lt(),
                CmpOp::Le => order.is_le(),
                CmpOp::Gt => order.is_gt(),
                CmpOp::Ge => order.is_ge(),
            };
            let those = |is: &dyn Fn(&Stated) -> bool| -> BTreeSet<u32> {
                model.iter().filter(|(_, stated)| is(stated)).map(|(key, _)| *key).collect()
            };
            let filter = Filter::compare("n", op, &Value::Int64(number)).unwrap();
            let is = |(n, _): &Stated| n.is_some_and(|n| holds(n.cmp(&number)));
            prop_assert_eq!(found(&index, &filter).unwrap(), those(&is), "{:?}", op);
            let by_text = Filter::compare("s", op, &text(&bound)).unwrap();
            let is_text = |(_, s): &Stated| s.as_ref().is_some_and(|s| holds(s.cmp(&bound)));
            prop_assert_eq!(found(&index, &by_text).unwrap(), those(&is_text), "{:?}", op);
        }
    }
}
