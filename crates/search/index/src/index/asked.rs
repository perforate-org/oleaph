//! What the words of a query ask of the index: the terms to look for, and
//! how much each counts.
//!
//! A word asks for its stem, whole. The last word may not be all typed yet,
//! so it asks for the words it starts too, for less. A word no document
//! has, or few beside a word like it, was likely mistyped, and asks for the
//! words few edits away. A CJK character by itself asks for the pairs it
//! starts, as text is indexed by pairs.
//!
//! Words in quotes ask for a [`Phrase`], whose terms are as they are written. Its
//! documents have all of them: here they only tell which are better.
//!
//! The words asked for as one share its weight by how many documents have
//! each, and none weighs more than the commonest of them: a rare misspelling
//! in a document must not outweigh the word that was meant.
//!
//! On 50,000 products each of Amazon ESCI in English and Japanese and
//! 50,000 passages of MIRACL in each, all this takes nDCG@10 for queries
//! with a typo from 0.35 to 0.50 and 0.43 to 0.45, and for queries cut off
//! as they are typed from 0.35 to 0.43, 0.44 to 0.46, 0.26 to 0.43 and 0.36
//! to 0.42.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::num::NonZeroU16;

use concorde_segment::{
    CorruptSegment, Edits, Expansions, Fuzzy, Matched, Term, View, Word, terms_matching,
};
use oleaph_terms::{Common, Phrase, Quoted, Unit, Words, stem, units};

use super::part::{STEMS, SURFACES};
use super::stored::Section;

/// What a term that counts whole counts.
const WHOLE: u32 = 1 << 20;

/// What the words that a known word starts count: 0.3 of what it does.
const COMPLETED: u32 = 314_572;

/// The fewest characters of a word that asks for those it starts.
const STARTED: usize = 2;

/// The fewest characters of a word that is looked for with a typo.
const CORRECTABLE: usize = 4;

/// The fewest characters of a word that is looked for with two.
const TWICE: usize = 8;

/// All the words there are.
const EVERY: Expansions = Expansions::new(NonZeroU16::MAX);

/// The most documents that may have a word for it to be taken for a
/// mistyped one: looking for others takes reading the dictionary.
const RARE: u64 = 30;

/// How many times more documents have the word that was meant.
const COMMONER: u64 = 10;

/// The most words of a query that are looked for with typos, so that a long
/// text as a query does not read the dictionary for each.
const CORRECTED: usize = 16;

/// The terms of a query.
#[derive(Debug, Default)]
pub(super) struct Asked {
    terms: Vec<Wanted>,
    /// How many words it asks for.
    words: usize,
    /// The words that are a CJK character by itself, by their number.
    lone: BTreeMap<usize, char>,
    /// Those that are a phrase, by their number.
    phrases: BTreeMap<usize, Phrase>,
}

/// A term and what it counts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    stem: String,
    /// Which of the words it is asked for, from 1.
    word: usize,
    /// Out of [`WHOLE`].
    counts: u32,
    /// It weighs as if so many documents had it, if fewer do.
    common: u64,
}

/// A word that may be meant, by its stem, and how many documents have it.
type Guess = (String, u64);

impl Asked {
    /// What `query` asks of the documents in `views`.
    pub(super) fn of(query: &Quoted, views: &[View<'_, Section>]) -> Result<Self, CorruptSegment> {
        let mut asked = Self::default();
        asked.just_so(query.phrases());
        let query = query.rest();
        let mut units = units(query).into_iter().peekable();
        let mut corrected = 0;
        while let Some(unit) = units.next() {
            asked.words = asked.words.saturating_add(1);
            let word = match unit {
                Unit::Word(word) => word,
                Unit::Pair(pair) => {
                    asked.whole(pair);
                    continue;
                }
                Unit::Lone(one) => {
                    asked.lone(&one, views)?;
                    continue;
                }
            };
            let own = stem(&word);
            let df = having_of(views, &own)?;
            // A space ends the last word.
            let completed = if units.peek().is_none() && !query.ends_with(char::is_whitespace) {
                completions(views, &word, &own)?
            } else {
                Vec::new()
            };
            let doubted = df <= RARE && (df > 0 || completed.is_empty());
            if doubted && corrected < CORRECTED {
                corrected = corrected.saturating_add(1);
                let (meant, counts) = corrections(views, &word, &own, df)?;
                asked.share(meant.into_iter(), counts);
            }
            asked.whole(own);
            let counts = if df == 0 { WHOLE } else { COMPLETED };
            asked.share(completed.into_iter(), counts);
        }
        Ok(asked)
    }

    /// What `words` ask of the documents in `views`, each as it is written:
    /// they are all typed, and none is mistyped.
    pub(super) fn exactly(
        words: &Quoted,
        views: &[View<'_, Section>],
    ) -> Result<Self, CorruptSegment> {
        let mut asked = Self::default();
        asked.just_so(words.phrases());
        for unit in units(words.rest()) {
            asked.words = asked.words.saturating_add(1);
            match unit {
                Unit::Word(word) => asked.whole(stem(&word)),
                Unit::Pair(pair) => asked.whole(pair),
                Unit::Lone(one) => asked.lone(&one, views)?,
            }
        }
        Ok(asked)
    }

    /// The terms, to search for.
    pub(super) fn terms(&self) -> Vec<Term<'_>> {
        self.terms
            .iter()
            .map(|wanted| {
                Term::new(wanted.stem.as_bytes())
                    .counting(wanted.counts, WHOLE)
                    .as_common_as(wanted.common)
            })
            .collect()
    }

    /// The stems asked for each word, any of which stands for it.
    pub(super) fn words(&self) -> impl Iterator<Item = impl Iterator<Item = &[u8]>> {
        self.terms
            .chunk_by(|a, b| a.word == b.word)
            .map(|word| word.iter().map(|wanted| wanted.stem.as_bytes()))
    }

    /// The words it asks for, to show in texts, as common as they are in the
    /// documents of `views`.
    pub(super) fn told(&self, views: &[View<'_, Section>]) -> Result<Words, CorruptSegment> {
        let documents = views.iter().map(|view| view.segment().doc_count());
        let of = documents.map(u64::from).sum();
        let mut words = Words::default();
        for (&word, &one) in &self.lone {
            let mut pairs = self.terms.iter().filter(|wanted| wanted.word == word);
            let having = pairs.next().map_or(0, |pair| pair.common);
            words.add_lone(one, word, Common::new(having, of));
        }
        for (&word, phrase) in &self.phrases {
            // No more have it than have the rarest of its words.
            let mut having = of;
            for stem in phrase.stems() {
                having = having.min(having_of(views, stem)?);
            }
            words.add_phrase(phrase.clone(), word, Common::new(having, of));
        }
        // The pairs that a character by itself asks for are more than it.
        let whole = |wanted: &&Wanted| {
            !self.lone.contains_key(&wanted.word) && !self.phrases.contains_key(&wanted.word)
        };
        for wanted in self.terms.iter().filter(whole) {
            let having = having_of(views, &wanted.stem)?.max(wanted.common);
            words.add_stem(wanted.stem.clone(), wanted.word, Common::new(having, of));
        }
        Ok(words)
    }

    /// Asks for `phrases`, each as if it were a word.
    fn just_so(&mut self, phrases: &[Phrase]) {
        for phrase in phrases {
            self.words = self.words.saturating_add(1);
            for stem in phrase.stems() {
                self.whole(stem.clone());
            }
            let _new = self.phrases.insert(self.words, phrase.clone());
        }
    }

    /// Asks for the pairs that `one`, a character by itself, starts.
    fn lone(&mut self, one: &str, views: &[View<'_, Section>]) -> Result<(), CorruptSegment> {
        self.lone.extend(one.chars().map(|one| (self.words, one)));
        let starts = Word::Prefix(one.as_bytes());
        let pairs = terms_matching(views, STEMS, starts, Expansions::default())?;
        let pairs = pairs.iter().filter_map(|pair| guess(pair, str::to_owned));
        self.share(pairs, WHOLE);
        Ok(())
    }

    /// Asks for `stem`, whole.
    fn whole(&mut self, stem: String) {
        self.terms.push(Wanted {
            stem,
            word: self.words,
            counts: WHOLE,
            common: 0,
        });
    }

    /// Asks for `guesses`, the commonest first: that one counts `counts`,
    /// and the others as many times less as fewer documents have them.
    fn share(&mut self, guesses: impl Iterator<Item = Guess>, counts: u32) {
        let mut asked: Vec<Wanted> = Vec::new();
        let mut common = 0;
        for (stem, df) in guesses {
            common = common.max(df);
            if asked.iter().all(|wanted| wanted.stem != stem) {
                asked.push(Wanted {
                    stem,
                    word: self.words,
                    counts: portion(counts, df, common),
                    common,
                });
            }
        }
        self.terms.append(&mut asked);
    }
}

/// How many documents of `views` have `stem`.
fn having_of(views: &[View<'_, Section>], stem: &str) -> Result<u64, CorruptSegment> {
    let stem = Word::Exact(stem.as_bytes());
    let has = terms_matching(views, STEMS, stem, Expansions::default())?;
    Ok(has.first().map_or(0, Matched::df))
}

/// The word `matched`, by what `stem` makes of it.
fn guess(matched: &Matched, stem: impl Fn(&str) -> String) -> Option<Guess> {
    let word = std::str::from_utf8(matched.term()).ok()?;
    Some((stem(word), matched.df()))
}

/// The commonest words that `word` starts, less those of its own stem `own`.
fn completions(
    views: &[View<'_, Section>],
    word: &str,
    own: &str,
) -> Result<Vec<Guess>, CorruptSegment> {
    if word.chars().count() < STARTED {
        return Ok(Vec::new());
    }
    let starts = Word::Prefix(word.as_bytes());
    let words = terms_matching(views, SURFACES, starts, Expansions::default())?;
    let guesses = words.iter().filter_map(|found| guess(found, stem));
    Ok(guesses.filter(|(stem, _)| stem != own).collect())
}

/// The words that `word`, whose stem `own` is in `df` documents, may be
/// mistyped for, the commonest first, and what they count: those the fewest
/// edits away, and never a number, which is as it is meant.
fn corrections(
    views: &[View<'_, Section>],
    word: &str,
    own: &str,
    df: u64,
) -> Result<(Vec<Guess>, u32), CorruptSegment> {
    let length = word.chars().count();
    if length < CORRECTABLE || word.contains(char::is_numeric) {
        return Ok((Vec::new(), 0));
    }
    let (mut away, mut near) = (1, beside(views, word, Edits::One)?);
    if near.is_empty() && length >= TWICE {
        away = 2;
        near = beside(views, word, Edits::Two)?;
        near.extend(elsewhere(views, word)?);
        near.sort_by_key(|found| Reverse(found.df()));
    }
    let commoner = df.saturating_mul(COMMONER);
    let meant = near
        .iter()
        .take(usize::from(Expansions::default().get()))
        .filter_map(|found| guess(found, stem))
        .filter(|(stem, others)| stem != own && *others > commoner)
        .collect();
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    Ok((meant, portion(WHOLE, length.saturating_sub(away), length)))
}

/// The words within `edits` of `word` that start with its first letter, the
/// commonest first, without itself. Few mistype the first letter, and those
/// that start with it are a small part of a dictionary to read.
fn beside(
    views: &[View<'_, Section>],
    word: &str,
    edits: Edits,
) -> Result<Vec<Matched>, CorruptSegment> {
    let start = initial(word);
    let after = start.and_then(|start| char::from_u32(u32::from(start).checked_add(1)?));
    let [start, after] = [start, after].map(|bound| bound.map_or_else(String::new, String::from));
    let mut fuzzy = Fuzzy::new(word, edits).from_term(start.as_bytes());
    if !after.is_empty() {
        fuzzy = fuzzy.before_term(after.as_bytes());
    }
    let mut found = terms_matching(views, SURFACES, Word::Fuzzy(fuzzy), EVERY)?;
    found.retain(|found| found.edits() > 0);
    found.sort_by_key(|found| Reverse(found.df()));
    Ok(found)
}

/// The words an edit away from `word` that start with another letter: as far
/// from it as those two edits [`beside`] it.
fn elsewhere(views: &[View<'_, Section>], word: &str) -> Result<Vec<Matched>, CorruptSegment> {
    let fuzzy = Word::Fuzzy(Fuzzy::new(word, Edits::One));
    let mut found = terms_matching(views, SURFACES, fuzzy, EVERY)?;
    found.retain(|found| std::str::from_utf8(found.term()).map(initial) != Ok(initial(word)));
    Ok(found)
}

fn initial(word: &str) -> Option<char> {
    word.chars().next()
}

/// `part / whole` of `counts`.
fn portion(counts: u32, part: u64, whole: u64) -> u32 {
    u64::from(counts)
        .saturating_mul(part)
        .checked_div(whole)
        .and_then(|portion| u32::try_from(portion).ok())
        .unwrap_or(counts)
}

#[cfg(test)]
mod tests {
    use blake3::Hash;

    use super::{Asked, COMPLETED, CORRECTED, Quoted, WHOLE, portion};
    use crate::facts::Facts;
    use crate::index::held::Held;
    use crate::index::part::{Cut, Part};

    /// So many documents of each text as `texts` say.
    fn held(texts: &[(u16, &str)]) -> Held {
        let mut cut = Cut::default();
        let copies = texts
            .iter()
            .flat_map(|&(copies, text)| (0..copies).map(move |_| text));
        for (n, text) in (0_u16..).zip(copies) {
            let value = (Hash::from_bytes([1; 32]), Facts::default());
            let passages = vec![text.to_owned()];
            cut.add(&n.to_be_bytes(), &value, (String::new(), passages));
        }
        Held::new(Part::of(cut).unwrap().unwrap())
    }

    /// What `query` asks of so many documents of each text as `texts` say:
    /// each stem, what it counts and as how common.
    fn asked(texts: &[(u16, &str)], query: &str) -> Vec<(String, u32, u64)> {
        let held = held(texts);
        let asked = Asked::of(&Quoted::of(query), &[held.documents_among(None)]).unwrap();
        asked
            .terms
            .into_iter()
            .map(|wanted| (wanted.stem, wanted.counts, wanted.common))
            .collect()
    }

    fn whole(stem: &str) -> (String, u32, u64) {
        (stem.to_owned(), WHOLE, 0)
    }

    #[test]
    fn the_last_word_asks_for_those_it_starts_until_a_space_ends_it() {
        let texts = [
            (1, "tea"),
            (2, "teapot"),
            (1, "teapots"),
            (1, "team"),
            (1, "treat"),
        ];
        let teapot = ("teapot".to_owned(), COMPLETED, 2);
        let team = ("team".to_owned(), portion(COMPLETED, 1, 2), 2);
        let typing = asked(&texts, "tea");
        assert_eq!(typing, [whole("tea"), teapot, team]);
        assert_eq!(asked(&texts, "tea "), [whole("tea")]);
        assert_eq!(asked(&texts, "tea of"), [whole("tea"), whole("of")]);
        assert_eq!(asked(&texts, "t"), [whole("t")], "nearly every word");
        assert_eq!(asked(&texts, "te").len(), 4, "tea, teapot and team");
        let unknown = asked(&texts, "teap");
        assert_eq!(unknown, [whole("teap"), ("teapot".to_owned(), WHOLE, 2)]);
    }

    #[test]
    fn an_unknown_word_asks_for_the_nearest() {
        let texts = [
            (1, "tea"),
            (2, "teapot"),
            (1, "teapots"),
            (3, "refrigerator"),
            (4, "refrigerated"),
        ];
        let count = |stem: &str, left, length, common| {
            (stem.to_owned(), portion(WHOLE, left, length), common)
        };
        // Both are an edit away, and are forms of one word.
        let near = asked(&texts, "taepot ");
        assert_eq!(near, [count("teapot", 5, 6, 2), whole("taepot")]);
        for (query, reason) in [
            ("peapot ", "the first letter counts for two"),
            ("teepod ", "two edits in a short word"),
            ("teapot3 ", "a number"),
            ("ten ", "too short"),
        ] {
            assert_eq!(asked(&texts, query).len(), 1, "{reason}");
        }
        assert_eq!(asked(&[(1, "teas")], "teaz ").len(), 2, "long enough");
        let one = asked(&texts, "refrigeratorr ");
        assert_eq!(one[..1], [count("refriger", 12, 13, 3)]);
        for query in ["mefrigerator ", "refridgeratorr "] {
            let length = u64::try_from(query.len() - 1).unwrap();
            let two = asked(&texts, query);
            assert_eq!(two[..1], [count("refriger", length - 2, length, 3)]);
        }
    }

    #[test]
    fn a_rare_word_asks_for_a_far_commoner_one_like_it() {
        let meant = |rare, common| {
            asked(&[(rare, "shoos"), (common, "shoes")], "shoos ")
                .iter()
                .any(|(stem, ..)| stem == "shoe")
        };
        assert!(meant(1, 11));
        assert!(!meant(1, 10), "not so much commoner");
        assert!(meant(30, 301));
        assert!(!meant(31, 311), "known well enough");
        let texts = [(1, "shoos"), (11, "shoes"), (1, "shoosh")];
        assert_eq!(asked(&texts, "shoos").len(), 3, "and one that it starts");
        let long = [(1, "refridgeratorr"), (11, "refrigerator")];
        let twice = asked(&long, "refridgeratorr ");
        assert_eq!(twice.len(), 2, "not only itself is near");
    }

    #[test]
    fn of_two_letters_away_the_commoner_goes_first() {
        // One by its first letter, the other by two edits.
        let first = |a, b, other| {
            let asked = asked(&[(a, "slackberry"), (b, other)], "blackberry ");
            asked[0].0.clone()
        };
        assert_eq!(first(2, 1, "blackbirxy"), "slackberri");
        assert_eq!(first(1, 2, "blackbirxy"), "blackbirxi");
        assert_eq!(
            first(2, 1, "blackbirry"),
            "blackbirri",
            "one edit is nearer"
        );
    }

    #[test]
    fn a_lone_character_asks_for_the_pairs_it_starts() {
        let texts = [(2, "猫舌"), (1, "猫背"), (1, "子猫")];
        assert_eq!(
            asked(&texts, "猫"),
            [
                ("猫舌".to_owned(), WHOLE, 2),
                ("猫背".to_owned(), portion(WHOLE, 1, 2), 2)
            ]
        );
        assert_eq!(asked(&texts, "子猫"), [whole("子猫")]);
    }

    #[test]
    fn words_as_they_are_written_ask_for_no_others() {
        let texts = [(1, "teapot"), (40, "teapots"), (1, "team"), (2, "猫舌")];
        let exactly = |words| {
            let held = held(&texts);
            let asked = Asked::exactly(&Quoted::of(words), &[held.documents_among(None)]).unwrap();
            let terms = asked.terms.into_iter();
            let terms = terms.map(|wanted| (wanted.stem, wanted.counts, wanted.common));
            terms.collect::<Vec<_>>()
        };
        assert_eq!(exactly("Teapots te"), [whole("teapot"), whole("te")]);
        assert_eq!(exactly("taepot"), [whole("taepot")]);
        assert_eq!(
            exactly("猫 猫舌"),
            [("猫舌".to_owned(), WHOLE, 2), whole("猫舌")]
        );
        assert_eq!(exactly("!"), []);
    }

    #[test]
    fn words_in_quotes_ask_for_themselves_alone() {
        let texts = [(1, "teapot"), (1, "teapots"), (11, "green tea")];
        let phrase = asked(&texts, "taepot \"green tea\"");
        let both = [whole("green"), whole("tea")];
        assert_eq!(phrase[..2], both);
        assert_eq!(phrase.len(), 4, "and what taepot was meant to be");
        assert_eq!(asked(&texts, "\"green tea\""), both, "tea starts teapot");
    }

    #[test]
    fn a_long_text_is_not_all_looked_for_with_typos() {
        let texts = [(1, "teapot")];
        let found = |words: usize| {
            let asked = asked(&texts, &"taepot ".repeat(words));
            asked.iter().filter(|(stem, ..)| stem == "teapot").count()
        };
        assert_eq!(found(CORRECTED), CORRECTED);
        assert_eq!(found(CORRECTED + 1), CORRECTED);
    }
}
