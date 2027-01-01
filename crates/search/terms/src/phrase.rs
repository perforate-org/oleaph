//! The phrases of a query, which it has in quotes.
//!
//! `"red boat" sale` asks for the documents that have `red boat`, just so; how
//! many have `sale` too only tells in what order. A phrase is in a text that
//! has its words next to one another, each as it is written but for what
//! [`units`](crate::units) do not tell apart: not another form of it, as a word by
//! itself may be. What stands between two words does not matter, if it is no
//! word; but Chinese, Japanese and Korean characters with nothing between
//! have nothing between in the text either.
//!
//! No index has to know where in a text its words are: of the few documents
//! that have all of them, the text itself tells. That is as Elasticsearch has
//! it for a `match_only_text`, which has it to read a whole stored document;
//! here the passages are at hand. Positions would be as much again as all
//! else that an index of words holds.

use std::borrow::Cow;
use std::ops::Range;

use crate::analyze::{Bytes, Place as _, Run, Unit, ascii_words, placed_runs, runs};

/// What tells phrases from other words.
const QUOTE: char = '"';

/// A query, taken apart at its quotes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quoted {
    phrases: Vec<Phrase>,
    /// The rest, where a phrase ends the word before it.
    rest: String,
}

impl Quoted {
    /// Takes `query` apart. A quote that no other closes is none, nor are those
    /// around what is not enough to look for: one may still be typing.
    #[must_use]
    pub fn of(query: &str) -> Self {
        let mut quoted = Self::default();
        let mut left = query;
        while let Some((before, (within, after))) = left
            .split_once(QUOTE)
            .and_then(|(before, after)| Some((before, after.split_once(QUOTE)?)))
        {
            quoted.rest.push_str(before);
            quoted.rest.push(' ');
            if let Some(phrase) = Phrase::of(within) {
                quoted.phrases.push(phrase);
            } else {
                quoted.rest.push_str(within);
                quoted.rest.push(' ');
            }
            left = after;
        }
        quoted.rest.push_str(left);
        quoted
    }

    /// Its phrases, in order.
    #[must_use]
    pub fn phrases(&self) -> &[Phrase] {
        &self.phrases
    }

    /// The words that are in no phrase.
    #[must_use]
    pub fn rest(&self) -> &str {
        &self.rest
    }
}

/// Words next to one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phrase {
    words: Vec<Atom<'static, ()>>,
    /// The terms that whatever has it has: one at least.
    stems: Vec<String>,
}

impl Phrase {
    /// The phrase `written`; `None` if there is no term that any text with it
    /// would have.
    fn of(written: &str) -> Option<Self> {
        let runs = runs(written);
        let units = runs.iter().cloned().flat_map(Run::into_units);
        let mut stems: Vec<String> = units
            .filter(|(unit, ())| !matches!(unit, Unit::Lone(_)))
            .map(|(unit, ())| unit.stem())
            .collect();
        stems.sort_unstable();
        stems.dedup();
        let words = atoms(runs);
        (!stems.is_empty()).then_some(Self { words, stems })
    }

    /// The terms that whatever has it has.
    #[must_use]
    pub fn stems(&self) -> &[String] {
        &self.stems
    }

    /// Where it is in `text`, in order, and maybe over one another.
    pub(crate) fn places<'a>(&'a self, text: &'a Text<'_>) -> impl Iterator<Item = Range<usize>> {
        let places = text.0.windows(self.words.len());
        places
            .filter(|place| {
                place
                    .iter()
                    .zip(&self.words)
                    .all(|(has, word)| has.is(word))
            })
            .filter_map(|place| {
                let (first, last) = (place.first()?, place.last()?);
                Some(first.place.through(last.place).range())
            })
    }

    /// Whether it is in `text`.
    #[must_use]
    pub fn is_in(&self, text: &Text<'_>) -> bool {
        self.places(text).next().is_some()
    }
}

/// A text, as phrases are looked for in it.
#[derive(Debug, Default)]
pub struct Text<'a>(Vec<Atom<'a, Bytes>>);

impl<'a> Text<'a> {
    pub(crate) fn of(text: &'a str) -> Self {
        let mut alone = Self::default();
        alone.add(text);
        alone
    }

    /// Adds the passage `text` at the end. Between two passages no
    /// word is cut.
    pub fn add(&mut self, text: &'a str) {
        if text.is_ascii() {
            self.0.extend(ascii_words(text).map(|(word, place)| Atom {
                kind: Kind::Word(word),
                after: After::Other,
                place,
            }));
        } else {
            self.0.extend(atoms(placed_runs(text)));
        }
    }
}

/// A word, or a character of those that are written without spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Atom<'a, P> {
    kind: Kind<'a>,
    after: After,
    place: P,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind<'a> {
    Word(Cow<'a, str>),
    Cjk(char),
}

/// What stands before a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    /// A character of those that are written without spaces, as it is.
    Cjk,
    Other,
}

impl<P> Atom<'_, P> {
    /// Whether it stands for `word` of a phrase.
    fn is(&self, word: &Atom<'_, ()>) -> bool {
        let is_joined = word.after == After::Other || self.after == After::Cjk;
        is_joined && self.kind == word.kind
    }
}

/// Each word or character of `runs`.
fn atoms<P: Copy>(runs: Vec<Run<P>>) -> Vec<Atom<'static, P>> {
    let mut atoms = Vec::new();
    for run in runs {
        let mut after = After::Other;
        match run {
            Run::Word(word, place) => atoms.push(Atom {
                kind: Kind::Word(word.into()),
                after,
                place,
            }),
            Run::Cjk(run) => atoms.extend(run.into_iter().map(|(c, place)| Atom {
                kind: Kind::Cjk(c),
                after: std::mem::replace(&mut after, After::Cjk),
                place,
            })),
        }
    }
    atoms
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Phrase, Quoted, Text};

    fn phrase(written: &str) -> Phrase {
        Phrase::of(written).unwrap()
    }

    /// What `text` has where the phrase `written` is in it.
    fn found<'a>(written: &str, text: &'a str) -> Vec<&'a str> {
        let (phrase, read) = (phrase(written), Text::of(text));
        let places = phrase.places(&read);
        places.map(|place| text.get(place).unwrap()).collect()
    }

    #[test]
    fn a_phrase_is_its_words_next_to_one_another() {
        let text = "The Red Boat, the red-boat and a boat, red; red boats.";
        assert_eq!(found("red boat", text), ["Red Boat", "red-boat"]);
        assert_eq!(found("boat red", text), ["boat, red"]);
        assert_eq!(found("red the", text), [""; 0]);
        assert_eq!(found("red. red", text), ["red; red"]);
        assert_eq!(found("café", "a cafe, a CAFÉ"), ["cafe", "CAFÉ"]);
    }

    #[test]
    fn characters_without_spaces_are_as_they_stand() {
        assert_eq!(found("東京都", "東京。京都と東京都"), ["東京都"]);
        assert_eq!(found("京都", "東京都"), ["京都"]);
        assert_eq!(
            found("すし 屋台", "スシ屋台、すし、屋台"),
            ["スシ屋台", "すし、屋台"]
        );
        assert_eq!(
            found("Rustで書く", "rustで書く、rust デ書く"),
            ["rustで書く", "rust デ書く"]
        );
        assert_eq!(found("東京 a", "京 東京 b 東京a"), ["東京a"]);
    }

    #[test]
    fn a_phrase_goes_on_in_the_next_passage() {
        let mut text = Text::of("a red");
        text.add("boat");
        assert!(phrase("red boat").is_in(&text));
        let mut cut = Text::of("東");
        cut.add("京");
        assert!(!phrase("東京").is_in(&cut));
    }

    fn quoted(query: &str) -> (Vec<Phrase>, String) {
        let Quoted { phrases, rest } = Quoted::of(query);
        (phrases, rest)
    }

    #[test]
    fn what_is_between_quotes_is_a_phrase() {
        let (phrases, rest) = quoted(r#"tea "red boat" pot"東京""#);
        assert_eq!(phrases, [phrase("red boat"), phrase("東京")]);
        assert_eq!(rest, "tea   pot ");
        assert_eq!(quoted("red boat"), (vec![], "red boat".to_owned()));
    }

    #[test]
    fn quotes_that_hold_nothing_to_look_for_are_none() {
        for (query, rest) in [
            (r#""red boat"#, r#""red boat"#),
            (r#"red "" boat"#, "red    boat"),
            (r#"red "猫" boat"#, "red  猫  boat"),
            (r#""red" "boat"#, r#"  "boat"#),
        ] {
            assert_eq!(quoted(query).1, rest);
        }
        assert_eq!(quoted(r#""!" """#).0, []);
    }

    #[test]
    fn whatever_has_a_phrase_has_its_terms() {
        assert_eq!(
            phrase("The boats, the 猫 東京都").stems(),
            ["boat", "the", "京都", "東京"]
        );
    }

    proptest! {
        #[test]
        fn a_piece_of_a_text_is_in_it(text in "[abあ京。 ]{1,30}", start in 0..30_usize, long in 1..30_usize) {
            let chars: Vec<char> = text.chars().collect();
            let piece: String = chars.iter().skip(start).take(long).collect();
            // Words, as they are, that are not cut.
            let whole = |at: usize| !matches!(
                (at.checked_sub(1).and_then(|at| chars.get(at)), chars.get(at)),
                (Some(a), Some(b)) if a.is_ascii_lowercase() && b.is_ascii_lowercase()
            );
            if let Some(phrase) = Phrase::of(&piece)
                && whole(start)
                && whole(start.saturating_add(long))
            {
                prop_assert!(phrase.is_in(&Text::of(&text)));
                let units = crate::analyze::units(&text);
                let has: Vec<String> = units.iter().map(crate::analyze::Unit::stem).collect();
                prop_assert!(phrase.stems().iter().all(|stem| has.contains(stem)));
            }
        }
    }
}
