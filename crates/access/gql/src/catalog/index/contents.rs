//! What is in the arrays, documents and searched texts that an index of contents goes by.
//!
//! Such an index has an entry for each [`Term`] of a value: for each entry of an
//! array, for each value of a document with the keys that lead to it, and for each word
//! of a text that is searched. Which place it has there is no part of that: whatever is
//! asked of an array goes for any place, and of most texts what words they have is enough
//! to know. So several values may have the terms that are looked for and not be what is
//! wanted: whoever finds one asks it again.

use std::collections::BTreeSet;

use leaph_gql::value::json::{Json, JsonRef, Node};
use leaph_gql::value::search::{Needed, Reach, Term as Word};
use leaph_gql::{Value, value_to_index_key_bytes};

use super::part::Unordered;

/// What the hash is of.
const TERM: &str = "oleaph 2026-12 a term of what an index has the contents of";

/// How many bytes of a word an entry has: those that begin alike so far have one.
const LONGEST: usize = 255;

/// What of a document an index of contents has besides its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "it has them or not")]
pub enum Contents {
    /// The keys of its fields, or the texts in it, by themselves: whether one is
    /// there can be asked.
    Keyed,
    /// Nothing.
    Valued,
}

/// Something that a value may have in it, as an index tells it from others: the first
/// bytes of a hash, or `place u8 | word | 0` of a word, which none has a 0 in. Without
/// the 0, it is any word that begins so.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Term(Box<[u8]>);

/// What a term may be.
#[derive(Clone, Copy)]
enum Sort {
    /// An entry of an array.
    Entry,
    /// A value of a document.
    Value,
    /// A key of one.
    Key,
}

/// What a value is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Test {
    /// That it has all that is in a document (`@>`).
    Document,
    /// That it has a key (`?`).
    Key,
    /// That it has one of some keys (`?|`).
    SomeKey,
    /// That it has all of some keys (`?&`).
    EachKey,
    /// That it has all entries of an array (`@>`).
    Each,
    /// That it has some entry of an array (`&&`).
    Some,
    /// That something is an entry of it (`= ANY`).
    Entry,
    /// That it has the words that are searched for (`@@`).
    Words,
}

impl Test {
    /// Whether an index that has such `contents` tells what passes it.
    pub(crate) fn is_told_by(self, contents: Contents) -> bool {
        match self {
            Self::Key | Self::SomeKey | Self::EachKey => contents == Contents::Keyed,
            Self::Document | Self::Each | Self::Some | Self::Entry | Self::Words => true,
        }
    }

    /// `of` and `with`, as SQL writes that the one passes it with the other.
    pub(crate) fn says(self, of: &str, with: &str) -> String {
        let operator = match self {
            Self::Document | Self::Each => "@>",
            Self::Key => "?",
            Self::SomeKey => "?|",
            Self::EachKey => "?&",
            Self::Some => "&&",
            Self::Words => "@@",
            Self::Entry => return format!("({with} = ANY ({of}))"),
        };
        format!("({of} {operator} {with})")
    }
}

/// Terms to look for: one at least of each of these.
pub(crate) type Terms = Vec<BTreeSet<Term>>;

impl Term {
    /// That of a `sort` in the value of the part at `place` of an index, which `rest` tells
    /// from the others.
    fn of(place: u8, sort: Sort, rest: &[u8]) -> Self {
        let whole = [&[place, sort.code()], rest].concat();
        let hash = blake3::derive_key(TERM, &whole);
        Self(hash.into_iter().take(8).collect())
    }

    /// `word` in the value of the part at `place`, or any that begins so.
    fn of_word(place: u8, word: &str, reach: Reach) -> Self {
        let begun = word.bytes().take(LONGEST);
        let end = (reach == Reach::Whole || word.len() > LONGEST).then_some(0);
        Self(std::iter::once(place).chain(begun).chain(end).collect())
    }

    /// As an entry has it.
    pub(super) const fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Sort {
    const fn code(self) -> u8 {
        match self {
            Self::Entry => 0,
            Self::Value => 1,
            Self::Key => 2,
        }
    }
}

/// The terms of `value`, which an index that goes by such `contents` has at `place`
/// among its parts.
///
/// # Errors
///
/// It is an array of what no index can tell of.
pub(super) fn terms(
    place: u8,
    value: &Value,
    contents: Contents,
) -> Result<BTreeSet<Term>, Unordered> {
    if let Value::List(entries) = value {
        return entry_terms(place, entries);
    }
    if let Value::TsVector(text) = value {
        let words = text.words();
        let words = words.map(|lexeme| Term::of_word(place, lexeme.word(), Reach::Whole));
        return Ok(words.collect());
    }
    let Value::Json(whole) = value else {
        // Nothing is in any other.
        return Ok(BTreeSet::new());
    };
    let mut terms = value_terms(place, whole.root());
    if contents == Contents::Keyed {
        let keys = keys(whole.root()).into_iter();
        terms.extend(keys.map(|key| key_term(place, key)));
    }
    Ok(terms)
}

/// The terms of which what stands so to `with`, as `test` says, has one at least of
/// each; `None` when an index is no help.
pub(crate) fn wanted(place: u8, test: Test, with: &Value) -> Option<Terms> {
    let nothing = || vec![BTreeSet::new()];
    if *with == Value::Null {
        return Some(nothing());
    }
    let each = |terms: BTreeSet<Term>| {
        let each: Terms = terms.into_iter().map(|term| [term].into()).collect();
        (!each.is_empty()).then_some(each)
    };
    match test {
        Test::Document => each(value_terms(place, document(with)?.root())),
        Test::Key => {
            let Value::Text(key) = with else { return None };
            Some(vec![[key_term(place, key)].into()])
        }
        Test::SomeKey => Some(vec![some_keys(place, with)?]),
        Test::EachKey => each(some_keys(place, with)?),
        Test::Each => {
            let entries = listed(with)?;
            if has_null(entries) {
                // Nothing is equal to one.
                return Some(nothing());
            }
            each(entry_terms(place, entries).ok()?)
        }
        Test::Some => Some(vec![entry_terms(place, listed(with)?).ok()?]),
        Test::Entry => {
            let key = value_to_index_key_bytes(with).ok()??;
            Some(vec![[Term::of(place, Sort::Entry, &key)].into()])
        }
        Test::Words => {
            let Value::TsQuery(query) = with else {
                return None;
            };
            if query.is_empty() {
                // Nothing has none.
                return Some(nothing());
            }
            Some(needed(place, &query.needed()?))
        }
    }
}

/// The terms of which what has all that `needed` says has one at least of each.
fn needed(place: u8, needed: &Needed<'_>) -> Terms {
    match needed {
        Needed::Term(word) => vec![[word_term(place, word)].into()],
        Needed::All(all) => all
            .iter()
            .flat_map(|one| self::needed(place, one))
            .collect(),
        Needed::Any(any) => {
            // Of what is needed for each, the one that the fewest terms tell of.
            let each = any.iter().filter_map(|one| {
                let sets = self::needed(place, one).into_iter();
                sets.min_by_key(BTreeSet::len)
            });
            vec![each.flatten().collect()]
        }
    }
}

fn word_term(place: u8, word: &Word) -> Term {
    Term::of_word(place, word.word(), word.reach())
}

/// `value`, where a document is wanted.
fn document(value: &Value) -> Option<Json> {
    if let Value::Json(whole) = value {
        return Some(whole.clone());
    }
    let Value::Text(text) = value else {
        return None;
    };
    text.parse().ok()
}

const fn listed(value: &Value) -> Option<&Vec<Value>> {
    if let Value::List(entries) = value {
        Some(entries)
    } else {
        None
    }
}

/// The terms of the keys that `list` has.
fn some_keys(place: u8, list: &Value) -> Option<BTreeSet<Term>> {
    let keys = listed(list)?.iter().filter(|key| **key != Value::Null);
    let term = |key: &Value| {
        let Value::Text(key) = key else { return None };
        Some(key_term(place, key))
    };
    keys.map(term).collect()
}

/// Whether a NULL is in `entries`, or in an array there.
fn has_null(entries: &[Value]) -> bool {
    entries.iter().any(|entry| {
        let inner = listed(entry).is_some_and(|inner| has_null(inner));
        inner || *entry == Value::Null
    })
}

/// Those of what is in an array of `entries`, and in the arrays there.
fn entry_terms(place: u8, entries: &[Value]) -> Result<BTreeSet<Term>, Unordered> {
    let mut terms = BTreeSet::new();
    for entry in entries {
        if let Value::List(inner) = entry {
            terms.extend(entry_terms(place, inner)?);
        } else if let Some(key) = value_to_index_key_bytes(entry).map_err(|_| Unordered)? {
            terms.extend([Term::of(place, Sort::Entry, &key)]);
        }
    }
    Ok(terms)
}

fn key_term(place: u8, key: &str) -> Term {
    Term::of(place, Sort::Key, key.as_bytes())
}

/// The keys that `whole` is found by.
fn keys(whole: JsonRef<'_>) -> Vec<&str> {
    let text = |node| {
        if let Node::Text(text) = node {
            Some(text)
        } else {
            None
        }
    };
    match whole.node() {
        Node::Object(fields) => fields.map(|(key, _)| key).collect(),
        Node::Array(items) => items.filter_map(|item| text(item.node())).collect(),
        node @ (Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_)) => {
            text(node).into_iter().collect()
        }
    }
}

/// The terms of the values in `whole`, each with the keys that lead to it. What has
/// nothing in it has none.
fn value_terms(place: u8, whole: JsonRef<'_>) -> BTreeSet<Term> {
    let mut terms = BTreeSet::new();
    // Before each value: `1 u8 | length u64 | key` for each of its keys.
    let mut ahead = vec![(Vec::new(), whole)];
    while let Some((mut path, one)) = ahead.pop() {
        match one.node() {
            Node::Object(fields) => ahead.extend(fields.map(|(key, value)| {
                let length = key.len().to_be_bytes();
                let below = [path.as_slice(), &[1], &length, key.as_bytes()].concat();
                (below, value)
            })),
            Node::Array(items) => ahead.extend(items.map(|item| (path.clone(), item))),
            Node::Null => path.extend([0, 0]),
            Node::Bool(is) => path.extend([0, 1, u8::from(is)]),
            Node::Number(number) => {
                path.extend([0, 2]);
                path.extend(plain(&number.to_string()).bytes());
            }
            Node::Text(text) => {
                path.extend([0, 3]);
                path.extend_from_slice(text.as_bytes());
            }
        }
        if !matches!(one.node(), Node::Object(_) | Node::Array(_)) {
            terms.extend([Term::of(place, Sort::Value, &path)]);
        }
    }
    terms
}

/// `number`, as any other that is equal to it is written here: `1.50` as `1.5`.
fn plain(number: &str) -> String {
    let at = number.find(['e', 'E']).unwrap_or(number.len());
    let (digits, power) = number.split_at_checked(at).unwrap_or((number, ""));
    let digits = if digits.contains('.') {
        digits.trim_end_matches('0').trim_end_matches('.')
    } else {
        digits
    };
    match digits {
        "-0" | "0" => "0".to_owned(),
        digits => [digits, power].concat(),
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::value::json::{Json, Node};
    use proptest::prelude::*;

    use super::*;

    /// Few digits, so that some are equal though they are not written alike.
    fn numbers() -> impl Strategy<Value = String> {
        "-?(0|[1-9]0{0,2}[0-9]?)(\\.[01]{1,3})?(e[-+]?[0-3])?(e30)?"
            .prop_filter("has one power", |it| it.matches('e').count() < 2)
    }

    proptest! {
        #[test]
        fn equal_numbers_alone_are_written_alike(two in [numbers(), numbers()]) {
            let two: [Json; 2] = two.map(|it| it.parse().unwrap());
            let is_equal = two[0].root() == two[1].root();
            let [this, that] = two.map(|it| {
                let Node::Number(number) = it.root().node() else {
                    panic!("{it} is a number");
                };
                plain(&number.to_string())
            });
            prop_assert_eq!(is_equal, this == that, "{} {}", this, that);
        }
    }

    #[test]
    fn terms_are_told_apart() {
        let json = |text: &str| Value::Json(text.parse().unwrap());
        let list =
            |entries: &[i64]| Value::List(entries.iter().copied().map(Value::Int64).collect());
        let of = |value: &Value| terms(0, value, Contents::Keyed).unwrap();
        // One of each: no two have a term that is in another.
        let apart = [
            json(r#"{"a": 1}"#),
            json(r#"{"b": "1"}"#),
            json(r#"{"c": {"a": 1}}"#),
            json("1"),
            json("true"),
            json("false"),
            json("null"),
            json(r#""1""#),
            list(&[1]),
        ];
        let sizes = apart.each_ref().map(|value| of(value).len());
        assert_eq!(sizes, [2, 2, 2, 1, 1, 1, 1, 2, 1]);
        let all: BTreeSet<_> = apart.iter().flat_map(of).collect();
        assert_eq!(all.len(), 13);
        // At another place they are others.
        let there = terms(1, &apart[0], Contents::Keyed).unwrap();
        assert!(there.is_disjoint(&of(&apart[0])));
        // The keys are no more than the values and what leads to them.
        let [few, many] = [Contents::Valued, Contents::Keyed]
            .map(|contents| terms(0, &json(r#"{"a": [1, 2, [1]], "b": {}}"#), contents).unwrap());
        assert_eq!((few.len(), many.len()), (2, 4));
        assert!(few.is_subset(&many));
        assert_eq!(of(&json("[]")).len() + of(&Value::Int64(1)).len(), 0);
        assert_eq!(
            of(&Value::List(vec![list(&[1, 2]), Value::Null])),
            of(&list(&[2, 1]))
        );
    }

    #[test]
    fn what_is_wanted_is_in_what_passes() {
        let texts = |all: &[&str]| {
            Value::List(all.iter().map(|it| Value::Text((*it).to_owned())).collect())
        };
        let json = |text: &str| Value::Json(text.parse().unwrap());
        let whole = json(r#"{"a": [1, "x"], "b": null}"#);
        let has = terms(3, &whole, Contents::Keyed).unwrap();
        let sizes = |test, with: &Value| {
            let wanted = wanted(3, test, with)?;
            let met = wanted.iter().filter(|one| !one.is_disjoint(&has)).count();
            Some((wanted.len(), met))
        };
        let nested = Value::List(vec![texts(&["a"]), Value::List(vec![Value::Null])]);
        for (test, with, expected) in [
            (
                Test::Document,
                json(r#"{"a": ["x"], "b": null}"#),
                Some((2, 2)),
            ),
            (
                Test::Document,
                json(r#"{"a": ["y"], "b": null}"#),
                Some((2, 1)),
            ),
            (
                Test::Document,
                Value::Text(r#"{"a": 1.0}"#.to_owned()),
                Some((1, 1)),
            ),
            (Test::Document, json(r#"{"a": []}"#), None),
            (Test::Document, Value::Int64(1), None),
            (Test::Key, Value::Text("a".to_owned()), Some((1, 1))),
            (Test::Key, Value::Text("x".to_owned()), Some((1, 0))),
            (Test::Key, Value::Int64(1), None),
            (Test::SomeKey, texts(&["x", "b"]), Some((1, 1))),
            (Test::EachKey, texts(&["x", "b"]), Some((2, 1))),
            (Test::EachKey, texts(&[]), None),
            (Test::SomeKey, texts(&[]), Some((1, 0))),
            (Test::Each, texts(&[]), None),
            // Nothing passes what has a NULL.
            (Test::Each, nested, Some((1, 0))),
            (Test::Each, texts(&["a", "b"]), Some((2, 0))),
            (Test::Some, texts(&["a", "b"]), Some((1, 0))),
            (Test::Entry, Value::Int64(1), Some((1, 0))),
            (Test::Entry, Value::Null, Some((1, 0))),
        ] {
            assert_eq!(sizes(test, &with), expected, "{test:?} {with:?}");
        }
    }

    #[test]
    fn the_fewest_words_that_tell_are_wanted() {
        let long = "x".repeat(LONGEST);
        let text = format!("'cat':1 'car':2 '{long}yz':3");
        let has = terms(2, &Value::TsVector(text.parse().unwrap()), Contents::Keyed).unwrap();
        assert_eq!(has.len(), 3);
        // How many of the terms wanted for each are in the text, or begin one that is.
        let met = |query: &str| {
            let query = Value::TsQuery(query.parse().unwrap());
            let wanted = wanted(2, Test::Words, &query)?;
            let is_met = |term: &Term| has.iter().any(|one| one.bytes().starts_with(term.bytes()));
            let met = wanted.iter().map(|terms| {
                let met = terms.iter().filter(|term| is_met(term)).count();
                (terms.len(), met)
            });
            Some(met.collect::<Vec<_>>())
        };
        for (query, expected) in [
            ("cat", Some(vec![(1, 1)])),
            ("ca", Some(vec![(1, 0)])),
            ("ca:*", Some(vec![(1, 1)])),
            ("cat & dog", Some(vec![(1, 1), (1, 0)])),
            ("cat <-> !dog", Some(vec![(1, 1)])),
            // One word for each that will do.
            ("cat | dog", Some(vec![(2, 1)])),
            ("((cat | car) & dog) | ca:*", Some(vec![(2, 1)])),
            // Anything may be without a word.
            ("!cat", None),
            ("cat | !dog", None),
            ("", Some(vec![(0, 0)])),
        ] {
            assert_eq!(met(query), expected, "{query}");
        }
        // Words that begin alike so far are not told apart.
        for query in [
            format!("{long}yy"),
            format!("{long}y:*"),
            format!("{long}:*"),
        ] {
            assert_eq!(met(&query), Some(vec![(1, 1)]), "{query}");
        }
        assert_eq!(met(&long), Some(vec![(1, 1)]));
        assert_eq!(wanted(2, Test::Words, &Value::Int64(1)), None);
        let there = wanted(1, Test::Words, &Value::TsQuery("cat".parse().unwrap())).unwrap();
        assert!(
            there.iter().all(|terms| terms.is_disjoint(&has)),
            "at another place"
        );
    }

    #[test]
    fn a_test_says_what_it_is() {
        for (test, says, is_told) in [
            (Test::Document, "(d @> $1)", true),
            (Test::Key, "(d ? $1)", false),
            (Test::SomeKey, "(d ?| $1)", false),
            (Test::EachKey, "(d ?& $1)", false),
            (Test::Each, "(d @> $1)", true),
            (Test::Some, "(d && $1)", true),
            (Test::Entry, "($1 = ANY (d))", true),
            (Test::Words, "(d @@ $1)", true),
        ] {
            assert_eq!(test.says("d", "$1"), says);
            assert_eq!(test.is_told_by(Contents::Valued), is_told, "{says}");
            assert!(test.is_told_by(Contents::Keyed), "{says}");
        }
    }

    #[test]
    fn an_entry_a_value_and_a_key_are_never_alike() {
        let of = |sort| Term::of(0, sort, b"x");
        let all = [Sort::Entry, Sort::Value, Sort::Key].map(of);
        assert_ne!(all[0], all[1]);
        assert_ne!(all[0], all[2]);
        assert_ne!(all[1], all[2]);
    }

    #[test]
    fn a_word_begins_as_far_as_is_kept_of_it() {
        let word = |length: usize| "a".repeat(length);
        let long = Term::of_word(0, &word(LONGEST + 1), Reach::Whole);
        let begins = |length, reach| {
            let term = Term::of_word(0, &word(length), reach);
            long.bytes().starts_with(term.bytes())
        };
        assert!(begins(LONGEST - 1, Reach::Prefix));
        assert!(begins(LONGEST, Reach::Prefix), "a longer one begins so");
        assert!(!begins(LONGEST - 1, Reach::Whole));
        // What is not kept of a word is looked at in the row.
        for reach in [Reach::Prefix, Reach::Whole] {
            assert_eq!(Term::of_word(0, &word(LONGEST + 1), reach), long);
        }
    }
}
