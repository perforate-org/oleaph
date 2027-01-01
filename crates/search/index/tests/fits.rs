//! How well documents go with words, as a number.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_index::{Among, Counting, Document, Encoder, Filter, Index};
use oleaph_storage::Version;
use proptest::prelude::*;
use serde_json::Value as Json;

type Tried<T = ()> = Result<T, Box<dyn Error>>;

/// Puts `texts` in `index` at `at`, each at its key; `None` deletes it. Those at
/// `seen` are stated to be.
fn put_seen(index: &Index, at: u64, texts: &[(&str, &str)], seen: &BTreeSet<&[u8]>) -> Tried {
    let texts = texts.iter().map(|(key, text)| {
        let is_seen = seen.contains(key.as_bytes());
        let stated = ["seen", "a"].map(|field| (field.to_owned(), Value::Bool(is_seen)));
        let document = Document::told((*text).to_owned(), stated.into());
        (key.as_bytes().to_vec(), Some(document))
    });
    let _applied = index.apply(Version::new(at), texts)?;
    Ok(())
}

/// Puts `texts` in `index` at `at`, each at its key; `None` deletes it.
fn put(index: &Index, at: u64, texts: &[(&str, Option<&str>)]) -> Tried {
    let _applied = index.apply(Version::new(at), documents(texts))?;
    Ok(())
}

/// `texts`, each at its key, as values that hold them.
fn documents(texts: &[(&str, Option<&str>)]) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
    let texts = texts.iter().map(|(key, text)| {
        let json = text.map(|text| Json::from(text).to_string().into_bytes());
        (key.as_bytes().to_vec(), json)
    });
    texts.collect()
}

/// What `index` tells of the documents `among` for `words`, by key.
fn fits(index: &Index, words: &str, among: Among<'_>) -> Tried<Vec<(String, f64)>> {
    told(index, words, among, Counting::All)
}

/// The same, where there are no documents but those `counted`.
fn told(
    index: &Index,
    words: &str,
    among: Among<'_>,
    counted: Counting<'_>,
) -> Tried<Vec<(String, f64)>> {
    let fits = index.glimpse().fits(words, among, counted)?.into_iter();
    fits.map(|(key, fit)| Ok((String::from_utf8(key)?, fit)))
        .collect()
}

/// The keys of the best `most` for `words`.
fn best(index: &Index, words: &str, most: usize) -> Tried<Vec<String>> {
    let fits = fits(index, words, Among::Best(most))?;
    Ok(fits.into_iter().map(|(key, _)| key).collect())
}

#[test]
fn texts_with_some_of_the_words_fit_the_better_the_more_they_have() {
    let index = Index::new(Encoder::Lexical);
    let texts = [
        ("a", Some("a red boat")),
        ("b", Some("boats, and a boathouse")),
        ("c", Some("a red house")),
        ("d", Some("42")),
        ("e", Some("")),
        ("f", Some("赤い舟")),
    ];
    put(&index, 1, &texts).unwrap();
    assert_eq!(best(&index, "red boat", 9).unwrap(), ["a", "c", "b"]);
    assert_eq!(
        best(&index, "Boats", 1).unwrap(),
        ["a"],
        "a form of the word"
    );
    assert_eq!(best(&index, "boa", 9).unwrap(), [""; 0], "as it is written");
    assert_eq!(
        best(&index, "baot", 9).unwrap(),
        [""; 0],
        "as it is written"
    );
    assert_eq!(best(&index, "42", 9).unwrap(), ["d"], "a text of digits");
    assert_eq!(best(&index, "赤い", 9).unwrap(), ["f"]);
    assert_eq!(best(&index, "", 9).unwrap(), [""; 0]);
    assert_eq!(best(&index, "red", 0).unwrap(), [""; 0]);
}

#[test]
fn a_text_fits_as_well_alone_as_among_all() {
    let index = Index::new(Encoder::Lexical);
    put(
        &index,
        1,
        &[("a", Some("red red boat")), ("b", Some("red"))],
    )
    .unwrap();
    put(&index, 2, &[("c", Some("boat")), ("b", Some("a red boat"))]).unwrap();
    put(&index, 3, &[("a", None), ("d", Some("a house"))]).unwrap();
    let all: BTreeMap<_, _> = fits(&index, "red boat", Among::Best(9))
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(all.keys().collect::<Vec<_>>(), ["b", "c"]);
    let these = |keys: &[&str]| {
        let keys: BTreeSet<_> = keys.iter().map(|key| key.as_bytes()).collect();
        fits(&index, "red boat", Among::These(&keys))
    };
    assert_eq!(
        these(&["c", "d", "none", "a"]).unwrap(),
        [("c".to_owned(), all["c"])]
    );
    assert_eq!(these(&["b", "c"]).unwrap().len(), 2);
    assert_eq!(these(&[]).unwrap(), []);
}

#[test]
fn a_text_fits_by_what_bm25_has_for_it() {
    let index = Index::new(Encoder::Lexical);
    put(&index, 1, &[("cat", Some("cat")), ("dog", Some("dog"))]).unwrap();
    let found = fits(&index, "cat", Among::Best(2)).unwrap();
    // One of two texts has the word, and both are as long: ln(1 + 1.5 / 1.5).
    let off: Vec<f64> = found.iter().map(|(_, fit)| fit - 2.0_f64.ln()).collect();
    assert!(
        matches!(off.as_slice(), [off] if off.abs() < 0.001),
        "{found:?}"
    );
}

#[test]
fn a_word_that_all_texts_have_is_one_that_they_have() {
    let index = Index::new(Encoder::Lexical);
    let keys: Vec<_> = (0..40_000).map(|n| n.to_string()).collect();
    let texts: Vec<_> = keys.iter().map(|key| (&**key, Some("a"))).collect();
    put(&index, 1, &texts).unwrap();
    let best = fits(&index, "a", Among::Best(2)).unwrap();
    assert_eq!(best.len(), 2);
    assert!(best.iter().all(|(_, fit)| *fit > 0.0), "{best:?}");
}

#[test]
fn a_character_stands_for_the_words_of_what_is_counted() {
    let index = Index::new(Encoder::Lexical);
    let texts = [
        ("a", Some("舟の上")),
        ("b", Some("赤い舟に乗る")),
        ("c", Some("赤い")),
    ];
    put(&index, 1, &texts).unwrap();
    let counted = BTreeSet::from([&b"b"[..], b"c"]);
    let alone = Index::new(Encoder::Lexical);
    put(&alone, 1, &texts[1..]).unwrap();
    for words in ["舟", "赤", "赤い", "上", "舟 赤い"] {
        let seen = told(&index, words, Among::Best(9), Counting::These(&counted)).unwrap();
        assert_eq!(
            seen,
            fits(&alone, words, Among::Best(9)).unwrap(),
            "{words}"
        );
    }
}

proptest! {
    /// Nothing tells of the others: it is as if they had never been put.
    #[test]
    fn those_counted_fit_as_if_there_were_no_others(
        texts in prop::collection::vec(("[abc]{0,3}( [abc]{1}){0,6}", any::<bool>()), 1..14),
        batch in 1_usize..5,
        most in 0_usize..14,
    ) {
        let [index, stated, alone] = [(); 3].map(|()| Index::new(Encoder::Lexical));
        let is_seen = Filter::compare("seen", CmpOp::Eq, &Value::Bool(true)).unwrap();
        let keys: Vec<_> = (0..texts.len()).map(|n| format!("{n:02}")).collect();
        let all: Vec<_> = keys.iter().zip(&texts).collect();
        let mut counted = BTreeSet::new();
        for (at, some) in (1..).zip(all.chunks(batch)) {
            let of = |may: fn(bool) -> bool| -> Vec<_> {
                let some = some.iter().filter(|(_, (_, seen))| may(*seen));
                some.map(|(key, (text, _))| (&***key, Some(&**text))).collect()
            };
            put(&index, at, &of(|_| true)).unwrap();
            let seen = of(|seen| seen);
            put(&alone, at, &seen).unwrap();
            counted.extend(seen.iter().map(|(key, _)| key.as_bytes()));
            let some: Vec<_> = some.iter().map(|(key, (text, _))| (&***key, &**text)).collect();
            put_seen(&stated, at, &some, &counted).unwrap();
        }
        let these = keys.iter().step_by(2).map(String::as_bytes).collect();
        for words in ["a b", "c", "a abc", "seen"] {
            for among in [Among::Best(most), Among::These(&these)] {
                let wanted = fits(&alone, words, among).unwrap();
                let listed = told(&index, words, among, Counting::These(&counted)).unwrap();
                prop_assert_eq!(&listed, &wanted);
                let filtered = told(&stated, words, among, Counting::Where(&is_seen)).unwrap();
                prop_assert_eq!(filtered, wanted);
            }
        }
    }

    /// What is told is of the texts that there are, whatever was there before
    /// and however the parts merged since.
    #[test]
    fn indexes_of_the_same_texts_tell_the_same(
        rounds in prop::collection::vec(
            (prop::collection::btree_map(0_u8..9, prop::option::of("[ab舟]{0,3}( [abc]{1,2}){0,60}"), 1..5), any::<bool>()),
            1..30,
        ),
        most in 0_usize..9,
    ) {
        let [index, alone] = [(); 2].map(|()| Index::new(Encoder::Lexical));
        let keys: Vec<_> = (0..9).map(|n| n.to_string()).collect();
        let mut now = BTreeMap::new();
        let mut last = index.glimpse();
        for (at, (texts, tidies)) in (1..).zip(&rounds) {
            let texts: Vec<_> = texts.iter().map(|(n, text)| (&*keys[usize::from(*n)], text.as_deref())).collect();
            last = index.as_if(documents(&texts)).unwrap();
            put(&index, at, &texts).unwrap();
            now.extend(texts);
            if *tidies {
                index.tidy().unwrap();
            }
        }
        let now: Vec<_> = now.into_iter().filter(|(_, text)| text.is_some()).collect();
        put(&alone, 1, &now).unwrap();
        let these = keys.iter().step_by(2).map(String::as_bytes).collect();
        for words in ["a b", "c", "ab aa", "舟"] {
            for among in [Among::Best(most), Among::These(&these)] {
                let wanted = alone.glimpse().fits(words, among, Counting::All).unwrap();
                for told in [index.glimpse(), last.clone()] {
                    prop_assert_eq!(&told.fits(words, among, Counting::All).unwrap(), &wanted);
                }
            }
        }
    }

    #[test]
    fn each_text_with_any_of_the_words_is_told_of_the_best_first(
        texts in prop::collection::vec("[abc]{0,3}( [abc]{1}){0,6}", 1..12),
        batch in 1_usize..5,
        most in 0_usize..14,
    ) {
        let index = Index::new(Encoder::Lexical);
        let keys: Vec<_> = (0..texts.len()).map(|n| format!("{n:02}")).collect();
        let documents: Vec<_> = keys.iter().zip(&texts).map(|(key, text)| (&**key, Some(&**text))).collect();
        for (at, some) in (1..).zip(documents.chunks(batch)) {
            put(&index, at, some).unwrap();
        }
        let has = |text: &str| text.split(' ').any(|word| ["a", "b"].contains(&word));
        let wanted: BTreeSet<_> = keys.iter().zip(&texts).filter(|(_, text)| has(text)).map(|(key, _)| key.clone()).collect();
        let all = fits(&index, "a b", Among::Best(99)).unwrap();
        prop_assert!(all.iter().all(|(_, fit)| *fit > 0.0));
        prop_assert!(all.is_sorted_by(|one, other| one.1 >= other.1));
        prop_assert_eq!(all.iter().map(|(key, _)| key.clone()).collect::<BTreeSet<_>>(), wanted);
        let first = fits(&index, "a b", Among::Best(most)).unwrap();
        prop_assert_eq!(&first[..], &all[..most.min(all.len())]);
        let these = keys.iter().step_by(2).map(String::as_bytes).collect();
        let these = fits(&index, "a b", Among::These(&these)).unwrap();
        let among: Vec<_> = all.into_iter().filter(|(key, _)| key.parse::<u8>().unwrap() % 2 == 0).collect();
        prop_assert_eq!(these, among);
    }
}

#[test]
fn a_phrase_is_in_every_text_that_fits() {
    let index = Index::new(Encoder::Lexical);
    let texts = [
        ("a", Some("a red boat")),
        ("b", Some("a boat, red, and a red house, for sale")),
        ("c", Some("red boat for sale, a red boat")),
        ("d", Some("red boats")),
        ("e", Some("東京。京都へ")),
        ("f", Some("東京都へ")),
    ];
    put(&index, 1, &texts).unwrap();
    let told = |words| best(&index, words, 9).unwrap();
    assert_eq!(told(r#""red boat""#), ["c", "a"]);
    assert_eq!(
        told(r#""red boat" sale"#),
        ["c", "a"],
        "the rest may be there"
    );
    assert_eq!(told(r#""red boat" "for sale""#), ["c"]);
    assert_eq!(told(r#""red boats""#), ["d"], "no other form");
    assert_eq!(told(r#""red house boat""#), [""; 0]);
    assert_eq!(told(r#""東京都""#), ["f"]);
    assert_eq!(told(r#""red boat"#).len(), 4, "not closed yet");
    // How well each goes with it is as well as with its words.
    let (phrase, words) = (r#""red boat""#, "red boat");
    let keys = [&b"a"[..], b"b"].into();
    let among = |asked| fits(&index, asked, Among::These(&keys)).unwrap();
    assert_eq!(among(phrase), among(words)[..1]);
}

#[test]
fn a_phrase_goes_on_from_one_passage_to_the_next() {
    let index = Index::new(Encoder::Lexical);
    let filling = "b ".repeat(140);
    let text = format!("{filling}red. Boat {filling}");
    let apart = format!("{filling}boat. Red {filling}");
    put(&index, 1, &[("a", Some(&text)), ("b", Some(&apart))]).unwrap();
    assert_eq!(best(&index, r#""red boat""#, 9).unwrap(), ["a"]);
}

#[test]
fn a_phrase_is_found_however_many_others_have_its_words() {
    let index = Index::new(Encoder::Lexical);
    let key = |n: u32| format!("{n:04}");
    let with = [300_u32, 700, 701];
    // The farther one is, the longer it is, and so the less it fits.
    let said = |n| {
        let at = with.iter().position(|one| *one == n);
        at.map_or_else(
            || "boat red".to_owned(),
            |at| format!("red boat{}", " c".repeat(at + 5)),
        )
    };
    let all: Vec<(String, String)> = (0..1000).map(|n| (key(n), said(n))).collect();
    let texts = all.iter().map(|(at, text)| (&**at, Some(&**text)));
    let texts: Vec<(&str, Option<&str>)> = texts.collect();
    put(&index, 1, &texts).unwrap();
    for most in 0..5 {
        let found = best(&index, r#""red boat""#, most).unwrap();
        assert_eq!(found, ["0300", "0700", "0701"][..most.min(3)]);
    }
}

proptest! {
    //= docs/queries.md#words-in-texts
    //# Words in double quotes are a phrase, which a text must have as it is written: its words next to
    //# one another, in that order, each in the same form.
    #[test]
    fn a_phrase_is_told_of_as_its_texts_are(
        texts in prop::collection::vec("[ab]( [ab]){0,5}", 1..12),
        phrase in "[ab]( [ab]){0,3}",
        counted in prop::collection::btree_set(0_usize..12, 0..12),
        most in 1_usize..6,
    ) {
        let index = Index::new(Encoder::Lexical);
        let keys: Vec<String> = (10..).map(|n: usize| n.to_string()).take(texts.len()).collect();
        for (at, (key, text)) in (1..).zip(keys.iter().zip(&texts)) {
            put(&index, at, &[(key, Some(text))]).unwrap();
        }
        let only: BTreeSet<&[u8]> = counted
            .iter()
            .filter_map(|at| Some(keys.get(*at)?.as_bytes()))
            .collect();
        let quoted = format!("\"{phrase}\"");
        for counting in [Counting::All, Counting::These(&only)] {
            // Of as many as there are, those that have it, in the same order.
            let of_words = told(&index, &spaced(&phrase), Among::Best(99), counting).unwrap();
            let has = |key: &str| {
                let at = keys.iter().position(|other| other == key).unwrap();
                format!(" {} ", texts[at]).contains(&format!(" {phrase} "))
            };
            let having = of_words.into_iter().filter(|(key, _)| has(key)).take(most);
            let having: Vec<_> = having.collect();
            let found = told(&index, &quoted, Among::Best(most), counting).unwrap();
            prop_assert_eq!(found, having);
        }
    }
}

/// The different words of `phrase`, as it asks for them.
fn spaced(phrase: &str) -> String {
    let words: BTreeSet<&str> = phrase.split(' ').collect();
    words.into_iter().collect::<Vec<_>>().join(" ")
}
