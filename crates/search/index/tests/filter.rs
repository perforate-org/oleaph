//! Searches that keep to a filter.

use std::collections::BTreeSet;
use std::error::Error;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_index::{
    BadFilter, Encoder, Filter, Index, MAX_FACT_BYTES, MAX_FILTER_BYTES, Misread, Query,
    read_filter,
};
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
    let hits = index.find(&Query::new("ship", 1000).among(filter.clone()), None)?;
    let keys = hits.hits().iter().map(|hit| hit.key().try_into());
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

//= docs/search-engine.md#what-a-search-can-ask
//# A condition as after `WHERE` in SQL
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
    let hits = index
        .find(&Query::new("ship", 4).among(filter), None)
        .unwrap();
    assert_eq!(
        hits.hits().len(),
        4,
        "though 1,996 others rank higher or as high"
    );
}

#[test]
fn a_filter_is_read_as_sql_writes_it() {
    let index = six().unwrap();
    let cases: [(&str, &[u32]); 24] = [
        ("price = 100", &[0]),
        ("price<>100", &[1, 4]),
        ("price != 1e2", &[1, 4]),
        ("price < 99.5", &[4]),
        ("price<=99.5", &[1, 4]),
        ("price > -7", &[0, 1]),
        ("price >= -7", &[0, 1, 4]),
        ("price = '100'", &[2]),
        ("on = true", &[0]),
        ("on = FALSE", &[1]),
        ("price = null", &[]),
        ("price is null", &[3]),
        ("price IS NOT NULL", &[0, 1, 2, 4]),
        ("brand in ('foo', 'bar')", &[0, 1]),
        ("brand NOT IN ('foo','bar')", &[2]),
        ("price BETWEEN -7 AND 99.5 AND on = false", &[1]),
        ("price NOT BETWEEN 0 AND 99.5", &[0, 4]),
        ("brand LIKE 'foo%'", &[0, 2]),
        ("brand NOT LIKE 'foo%'", &[1]),
        ("brand LIKE '%'", &[0, 1, 2]),
        ("size.w = 3 OR \"size\".\"w\" = 4", &[2]),
        ("on = true OR on = false AND price > 99.5", &[0]),
        ("(on = true OR on = false) AND price > 99.5", &[0]),
        ("NOT (tags = 'a' OR on = false)", &[]),
    ];
    for (filter, expected) in cases {
        let read = read_filter(filter).unwrap();
        let expected = expected.iter().copied().collect();
        assert_eq!(found(&index, &read).unwrap(), expected, "{filter}");
    }
}

#[test]
fn names_and_texts_are_quoted_as_in_sql() {
    let index = Index::new(Encoder::Lexical);
    let documents = [
        json!({"t": "ship", "a \"b\"": "it's", "在庫": 1, "_x1": "100%"}),
        json!({"t": "ship", "a \"b\"": "its", "在庫": 2, "_x1": "1000"}),
    ];
    let documents: Vec<_> = (0..).zip(documents).collect();
    put(&index, 1, &documents).unwrap();
    for (filter, expected) in [
        ("\"a \"\"b\"\"\" = 'it''s'", 0),
        ("在庫 = 2", 1),
        ("_x1 LIKE '100\\%%'", 0),
        ("_x1 = '1000'", 1),
    ] {
        let filter = read_filter(filter).unwrap();
        let expected = BTreeSet::from([expected]);
        assert_eq!(found(&index, &filter).unwrap(), expected, "{filter:?}");
    }
}

#[test]
fn what_is_no_filter_says_where_and_why() {
    let bad = |text: &str| -> BadFilter { read_filter(text).unwrap_err() };
    let told = |text: &str| bad(text).to_string();
    for (text, expected) in [
        ("", "at character 1: a field is expected here"),
        (
            "price",
            "at character 6: a comparison, IN, BETWEEN, LIKE or IS is expected here",
        ),
        ("price <", "at character 8: a value is expected here"),
        ("price < brand", "at character 9: a value is expected here"),
        (
            "price < 1 2",
            "at character 11: AND, OR or the end is expected here",
        ),
        ("price < 1.2.3", "at character 9: a number is expected here"),
        ("size. = 1", "at character 7: a field is expected here"),
        (
            "在庫 = 1 AND ; 2",
            "at character 12: a field, a value or an operator is expected here",
        ),
        (
            "a ! 2",
            "at character 3: a field, a value or an operator is expected here",
        ),
        ("a = 'b", "at character 5: this quote does not close"),
        (
            "(a = 1",
            "at character 7: a closing parenthesis is expected here",
        ),
        (
            "a IN 1",
            "at character 6: an opening parenthesis is expected here",
        ),
        (
            "a IN (1 2)",
            "at character 9: a comma or a closing parenthesis is expected here",
        ),
        ("a IS 1", "at character 6: NULL is expected here"),
        ("a BETWEEN 1 OR 2", "at character 13: AND is expected here"),
        (
            "a LIKE 1",
            "at character 8: a pattern in quotes is expected here",
        ),
        ("a < true", "at character 5: this value has no order"),
    ] {
        assert_eq!(told(text), expected, "{text}");
    }
    for pattern in ["foo", "%foo%", "f_o%", "foo\\%"] {
        let bad = bad(&format!("a LIKE '{pattern}'"));
        assert_eq!((bad.at(), bad.why()), (8, &Misread::Pattern), "{pattern}");
    }
}

#[test]
fn a_filter_is_as_long_and_as_deep_as_it_may_be_and_no_more() {
    let deep = |depth: usize| format!("{}a = 1{}", "(".repeat(depth), ")".repeat(depth));
    assert!(read_filter(&deep(63)).is_ok());
    let deeper = read_filter(&deep(64)).unwrap_err();
    assert_eq!((deeper.at(), deeper.why()), (64, &Misread::Deep));
    let nots = format!("{}a = 1", "NOT ".repeat(1000));
    assert_eq!(*read_filter(&nots).unwrap_err().why(), Misread::Deep);

    let long = |bytes: usize| format!("a = 1{}", " ".repeat(bytes - 5));
    assert!(read_filter(&long(MAX_FILTER_BYTES)).is_ok());
    let longer = read_filter(&long(MAX_FILTER_BYTES + 1)).unwrap_err();
    assert_eq!((longer.at(), longer.why()), (1, &Misread::Long));

    // As many values as there is room for do not stand in each other.
    let index = six().unwrap();
    let many = format!("price IN (100{})", ",1".repeat(30_000));
    let many = read_filter(&many).unwrap();
    assert_eq!(found(&index, &many).unwrap(), BTreeSet::from([0]));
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

    //= docs/search-engine.md#what-a-search-can-ask
    //# A condition as after `WHERE` in SQL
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
