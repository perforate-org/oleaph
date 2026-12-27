//! Searches for documents, in an order and counted, against a model.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::sync::Arc;

use oleaph_index::{
    Embedded, Encoder, Facet, Found, Index, MAX_FACT_BYTES, Order, Piece, Query, read_filter,
};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_storage::Version;
use proptest::prelude::*;
use serde_json::{Value as Json, json};

type Tried<T = ()> = Result<T, Box<dyn Error>>;

/// Words that are no forms of each other, nor mistyped ones.
const WORDS: [&str; 5] = ["apple", "river", "stone", "music", "window"];

/// Puts `documents` in at `at`, each at its number; `None` deletes it.
fn put(index: &Index, at: u64, documents: &[(u32, Option<Json>)]) -> Tried {
    let documents = documents.iter().map(|(key, json)| {
        let json = json.as_ref().map(|json| json.to_string().into_bytes());
        (key.to_be_bytes().to_vec(), json)
    });
    let _applied = index.apply(Version::new(at), documents)?;
    Ok(())
}

/// An index of `documents`, by number, in parts of three.
fn index_of(encoder: Encoder, documents: &[Json]) -> Tried<Index> {
    let index = Index::new(encoder);
    let numbered: Vec<_> = (0..).zip(documents.iter().cloned().map(Some)).collect();
    for (at, some) in (1..).zip(numbered.chunks(3)) {
        put(&index, at, some)?;
    }
    while index.embed()? == Embedded::Some {}
    Ok(index)
}

/// The numbers of the documents found, in order.
fn numbers(found: &Found) -> Vec<u32> {
    let keys = found.hits().iter();
    let keys = keys.flat_map(|hit| <[u8; 4]>::try_from(hit.key()));
    keys.map(u32::from_be_bytes).collect()
}

fn values(facet: &Facet) -> Vec<(String, u64)> {
    let values = facet.values().iter();
    values
        .map(|(value, has)| (value.to_string(), *has))
        .collect()
}

#[test]
fn documents_come_in_the_order_of_their_fields() {
    let long = "x".repeat(MAX_FACT_BYTES + 1);
    let documents = [
        json!({"t": "ship", "price": 30, "name": "b"}),
        json!({"t": "ship", "price": [5, 40], "name": "a"}),
        json!({"t": "ship", "price": "free", "name": long}),
        json!({"t": "ship", "name": "c"}),
        json!({"t": "ship", "price": 30.0, "name": "a"}),
        json!({"t": "boat", "price": 1}),
    ];
    let index = index_of(Encoder::Lexical, &documents).unwrap();
    let by = |text: &str, orders: Vec<Order>| {
        numbers(
            &index
                .find(&Query::new(text, 10).ordered(orders), None)
                .unwrap(),
        )
    };
    let (up, down) = (Order::ascending("price"), Order::descending("price"));
    assert_eq!(by("ship", vec![up.clone()]), [1, 0, 4, 2, 3], "none last");
    assert_eq!(by("ship", vec![down.clone()]), [2, 1, 0, 4, 3], "none last");
    let named = Order::ascending("name");
    assert_eq!(by("ship", vec![up, named.clone()]), [1, 4, 0, 2, 3]);
    assert_eq!(
        by("ship", vec![down, Order::descending("name")]),
        [2, 1, 0, 4, 3]
    );
    assert_eq!(
        by("ship", vec![named]),
        [1, 4, 0, 3, 2],
        "a text too long to compare is as none"
    );
    let unnamed = Order::ascending("f".repeat(70_000));
    assert_eq!(by("", vec![unnamed]), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn no_words_find_every_document_by_its_key() {
    let documents: Vec<Json> = (0..7).map(|n| json!({"t": "ship", "n": n % 2})).collect();
    let index = index_of(Encoder::Lexical, &documents).unwrap();
    let all = index.find(&Query::new(" ", 3).after(2), None).unwrap();
    assert_eq!((numbers(&all), all.total()), (vec![2, 3, 4], 7));
    assert_eq!(all.hits()[0].text(), "ship");
    assert_eq!(all.hits()[0].score(), 0);
    let odd = Query::new("", 10).among(read_filter("n = 1").unwrap());
    let odd = index.find(&odd, None).unwrap();
    assert_eq!((numbers(&odd), odd.total()), (vec![1, 3, 5], 3));
}

#[test]
fn a_document_shows_the_passage_with_the_words_in_any_order() {
    let long = format!("{} apple", "river stone. ".repeat(60));
    let index = index_of(Encoder::Lexical, &[json!({"t": long, "n": 1})]).unwrap();
    let query = Query::new("apple", 1).ordered(vec![Order::ascending("n")]);
    let found = index.find(&query, None).unwrap();
    let [hit] = found.hits() else {
        panic!("one is found: {found:?}");
    };
    assert!(hit.text().contains("apple"), "{hit:?}");
    assert!(hit.passage() > 0);
}

#[test]
fn the_commonest_values_are_told_and_how_many_there_are() {
    let long = "x".repeat(MAX_FACT_BYTES + 1);
    let documents = [
        json!({"t": "ship", "brand": "foo", "price": 10}),
        json!({"t": "ship", "brand": "bar", "price": 2.5}),
        json!({"t": "ship", "brand": "foo", "price": -3}),
        json!({"t": "ship", "brand": ["baz", "bar", "bar"], "price": "ask"}),
        json!({"t": "ship", "brand": long, "price": true}),
        json!({"t": "boat", "brand": "boat", "price": 99}),
    ];
    let index = index_of(Encoder::Lexical, &documents).unwrap();
    let fields = ["brand", "price", "none"].map(str::to_owned).to_vec();
    let query = Query::new("ship", 0).counting(fields.clone(), 2);
    let found = index.find(&query, None).unwrap();
    assert_eq!((found.hits().len(), found.total()), (0, 5));
    let [brand, price, none] = found.facets() else {
        panic!("a count for each field: {found:?}");
    };
    assert_eq!([brand, price, none].map(Facet::field), fields[..]);
    let told = |value: &str, has| (json!(value).to_string(), has);
    assert_eq!(values(brand), [told("bar", 2), told("foo", 2)]);
    assert_eq!((brand.distinct(), brand.numbers()), (3, None));
    assert_eq!(price.distinct(), 5);
    assert_eq!(price.numbers(), Some(&(json!(-3), json!(10))));
    assert_eq!((none.values(), none.distinct()), (&[][..], 0));

    let untold = index.find(&Query::new("ship", 0).counting(fields, 0), None);
    let untold = untold.unwrap();
    assert_eq!(values(&untold.facets()[0]), []);
    assert_eq!(untold.facets()[0].distinct(), 3);
}

#[test]
fn several_indexes_are_searched_as_one() {
    let documents: Vec<Json> = (0..40)
        .map(|n| json!({"t": WORDS[..=n % 5].join(" "), "n": n % 7}))
        .collect();
    let whole = index_of(Encoder::Lexical, &documents).unwrap();
    let shares = [0..9, 9..30, 30..40].map(|share| {
        let index = Index::new(Encoder::Lexical);
        let numbered = (0..).zip(documents.iter().cloned().map(Some));
        let some: Vec<_> = numbered.filter(|(n, _)| share.contains(n)).collect();
        put(&index, 1, &some).unwrap();
        index
    });
    let fields = vec!["n".to_owned()];
    let ranked = Query::new("stone apple", 15).counting(fields, 3).after(5);
    let ordered = ranked.clone().ordered(vec![Order::ascending("n")]);
    for query in [ranked, ordered] {
        let found = Index::find_in(&shares, &query, None).unwrap();
        assert_eq!(found.hits().len(), 15);
        assert_eq!(found, whole.find(&query, None).unwrap());
    }
    let none = Index::find_in([], &Query::new("", 1), None).unwrap();
    assert_eq!(none, Found::default());
}

#[test]
fn most_of_the_words_are_enough() {
    let documents = [
        json!({"t": "apple river stone music"}),
        json!({"t": "apple river stone"}),
        json!({"t": "apple river"}),
        json!({"t": "window"}),
    ];
    let index = index_of(Encoder::Lexical, &documents).unwrap();
    let total = |text: &str| index.find(&Query::new(text, 0), None).unwrap().total();
    assert_eq!(total("apple river stone music"), 2);
    assert_eq!(
        total("apple river window"),
        3,
        "none has the third with them"
    );
    assert_eq!(total("apples rivr"), 3, "in other forms, or mistyped");
    assert_eq!(total("apple riv"), 3, "not all typed yet");
    assert_eq!(total("nothing"), 0);
}

#[test]
fn the_words_looked_for_are_told_when_asked() {
    let texts = [
        "teapot of a cat",
        "refrigerator",
        "teapot",
        "猫背",
        "of",
        "of",
        "of",
        "傘立",
        "傘立",
        "傘立",
    ];
    let documents: Vec<Json> = texts.iter().map(|text| json!({ "t": text })).collect();
    let index = index_of(Encoder::Lexical, &documents).unwrap();
    let told = |query: &str| {
        let query = Query::new(query, 0).telling_words();
        index.find(&query, None).unwrap()
    };
    let marked = |query: &str, text: &str| {
        let marked = told(query).words().mark(text);
        let pieces = marked.pieces().map(|piece| match piece {
            Piece::Plain(plain) => plain.to_owned(),
            Piece::Match(word) => format!("[{word}]"),
        });
        pieces.collect::<String>()
    };
    for (query, text, expected) in [
        ("cats", "Cat, cats", "[Cat], [cats]"),
        ("tea", "tea teapots team", "[tea] [teapots] team"),
        ("tea ", "tea teapots team", "[tea] teapots team"),
        ("refrigeratorr ", "a refrigerator", "a [refrigerator]"),
        ("猫", "子猫の猫背", "子[猫]の[猫]背"),
        ("猫背", "子猫の猫背", "子猫の[猫背]"),
        ("unknown", "unknown", "[unknown]"),
        ("", "cat", "cat"),
    ] {
        assert_eq!(marked(query, text), expected, "{query}");
    }
    let excerpt = told("of teapot ").words().excerpt("of of. A teapot.", 9);
    assert_eq!(excerpt.text(), "…A teapot.", "the rarer word");
    for query in ["傘 猫", "猫 傘"] {
        for text in ["傘。 猫。", "猫。 傘。"] {
            let rarer = told(query).words().excerpt(text, 2);
            assert!(rarer.text().contains('猫'), "{query}, {rarer:?}");
        }
    }
    let found = index.find(&Query::new("cat", 9), None).unwrap();
    assert_eq!(found.words(), Found::default().words(), "not asked for");
}

#[test]
fn what_is_found_by_meaning_counts_once_it_is_reached() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tiny.glevemb1");
    let tiny = include_bytes!("../../infer/tests/tiny.glevemb1");
    std::fs::write(&path, tiny).unwrap();
    let model = ModelFile::new(path, Digest::of(tiny));
    let encoder = Encoder::Embedded(Arc::new(Embedder::open(&model).unwrap()));
    let documents: Vec<Json> = (0..150)
        .map(|n| json!({"t": if n < 2 { "apple" } else { "river" }, "n": n}))
        .collect();
    let index = index_of(encoder, &documents).unwrap();
    let find = |query: Query| index.find(&query, None).unwrap();
    assert_eq!(find(Query::new("apple", 0)).total(), 2);
    let found = find(Query::new("apple", 5));
    assert_eq!((found.hits().len(), found.total()), (5, 5));
    let far = find(Query::new("apple", 20).after(120));
    assert_eq!((far.hits().len(), far.total()), (20, 140));
    let ordered = Query::new("apple", 5).ordered(vec![Order::descending("n")]);
    let ordered = find(ordered);
    assert_eq!((numbers(&ordered), ordered.total()), (vec![1, 0], 2));

    // With none that has a word, what comes nearest is all there is.
    let near = Query::new("window", 5).ordered(vec![Order::descending("n")]);
    let near = find(near);
    assert_eq!(near.hits().len(), 5);
    // Not all there is: no more is ranked than is asked for.
    assert!((100..150).contains(&near.total()), "{}", near.total());
    assert_eq!(find(Query::new("window", 0)).total(), near.total());
    assert_eq!(find(Query::new("window", 5)).total(), near.total());
}

/// A document as the model has it: which words, a number, and tags.
#[derive(Debug, Clone)]
struct Stated {
    words: BTreeSet<usize>,
    n: Option<i64>,
    tags: Vec<String>,
}

impl Stated {
    fn json(&self) -> Json {
        let words = self.words.iter().map(|&word| WORDS.get(word).copied());
        let text = words.flatten().collect::<Vec<_>>().join(" ");
        json!({"t": text, "n": self.n, "tags": self.tags})
    }
}

fn stated() -> impl Strategy<Value = Stated> {
    let words = prop::collection::btree_set(0..WORDS.len(), 1..5);
    let tags = prop::collection::vec("[ab]", 0..3);
    (words, prop::option::of(-3_i64..3), tags).prop_map(|(words, n, tags)| Stated {
        words,
        n,
        tags,
    })
}

/// `a` and `b` in order, but one that is not there last.
fn none_last<T: Ord>(a: Option<T>, b: Option<T>, order: fn(Ordering) -> Ordering) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => order(a.cmp(&b)),
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// However the documents were written over and merged, those found, their
    /// order, their number and the counts of their values are as a look at
    /// each has them.
    #[test]
    fn a_search_finds_orders_and_counts_as_a_look_at_each_does(
        batches in prop::collection::vec(
            prop::collection::vec((0_u32..60, prop::option::of(stated())), 1..40), 1..10),
        words in prop::collection::btree_set(0..WORDS.len(), 0..5),
        bound in prop::option::of(-3_i64..3),
        (skip, most, told) in (0_usize..8, 0_usize..12, 0_usize..4),
    ) {
        let index = Index::new(Encoder::Lexical);
        let mut model = BTreeMap::new();
        for (at, batch) in (1..).zip(&batches) {
            let documents: Vec<_> = batch
                .iter()
                .map(|(key, stated)| (*key, stated.as_ref().map(Stated::json)))
                .collect();
            put(&index, at, &documents).unwrap();
            for (key, stated) in batch {
                let _before = match stated {
                    Some(stated) => model.insert(*key, stated.clone()),
                    None => model.remove(key),
                };
            }
            if at % 3 == 0 {
                index.tidy().unwrap();
            }
        }
        model.retain(|_, stated| bound.is_none_or(|bound| stated.n.is_some_and(|n| n >= bound)));
        let has = |stated: &Stated| stated.words.intersection(&words).count();
        let best = model.values().map(has).max().unwrap_or(0);
        let enough = best.saturating_mul(3).div_ceil(4).max(usize::from(!words.is_empty()));
        let those: Vec<(u32, &Stated)> = model
            .iter()
            .filter(|(_, stated)| has(stated) >= enough)
            .map(|(key, stated)| (*key, stated))
            .collect();

        let text = words.iter().map(|&word| WORDS[word]).collect::<Vec<_>>().join(" ");
        let query = |past, wanted| {
            let query = Query::new(&text, wanted).after(past);
            match bound {
                Some(bound) => query.among(read_filter(&format!("n >= {bound}")).unwrap()),
                None => query,
            }
        };
        let fields = vec!["tags".to_owned(), "n".to_owned()];

        // In an order: by the greatest tag, then by the number, then by key.
        let mut ordered = those.clone();
        ordered.sort_by(|(_, a), (_, b)| {
            none_last(a.tags.iter().max(), b.tags.iter().max(), Ordering::reverse)
                .then_with(|| none_last(a.n, b.n, |order| order))
        });
        let orders = vec![Order::descending("tags"), Order::ascending("n")];
        let found = index
            .find(&query(skip, most).ordered(orders).counting(fields, told), None)
            .unwrap();
        let page: Vec<u32> = ordered.iter().map(|(key, _)| *key).skip(skip).take(most).collect();
        prop_assert_eq!(numbers(&found), page);
        prop_assert_eq!(usize::try_from(found.total()), Ok(those.len()));

        // The counts.
        let mut tags: BTreeMap<String, u64> = BTreeMap::new();
        for (_, stated) in &those {
            let own: BTreeSet<&String> = stated.tags.iter().collect();
            for tag in own {
                let count = tags.entry(json!(tag).to_string()).or_default();
                *count = count.saturating_add(1);
            }
        }
        prop_assert_eq!(usize::try_from(found.facets()[0].distinct()), Ok(tags.len()));
        let mut commonest: Vec<(String, u64)> = tags.into_iter().collect();
        commonest.sort_by_key(|(_, documents)| std::cmp::Reverse(*documents));
        commonest.truncate(told);
        prop_assert_eq!(values(&found.facets()[0]), commonest);
        let numbered = those.iter().filter_map(|(_, stated)| stated.n);
        let ends = numbered.clone().min().zip(numbered.max());
        let ends = ends.map(|(least, greatest)| (json!(least), json!(greatest)));
        prop_assert_eq!(found.facets()[1].numbers(), ends.as_ref());

        // In the order of how well they match: each once, those with the words
        // counted whether they are reached or not.
        let all = numbers(&index.find(&query(0, 1000), None).unwrap());
        let ranked = index.find(&query(skip, most), None).unwrap();
        let shown: Vec<u32> = all.iter().copied().skip(skip).take(most).collect();
        prop_assert_eq!(numbers(&ranked), shown);
        let any = |stated: &&Stated| words.is_empty() || has(stated) > 0;
        prop_assert_eq!(all.len(), model.values().filter(any).count());
        let reached = if most == 0 { 0 } else { skip.saturating_add(most) };
        let mut counted: BTreeSet<u32> = those.iter().map(|(key, _)| *key).collect();
        counted.extend(all.iter().take(reached));
        prop_assert_eq!(usize::try_from(ranked.total()), Ok(counted.len()));
    }
}
