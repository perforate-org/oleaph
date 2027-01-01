//! The words a search looked for, to show where a text has them.

use std::collections::BTreeMap;
use std::ops::Range;

use concorde_highlight::{Length, Mark, highlights, snippet};

use crate::analyze::{Unit, characters, katakana, placed_units, units};
use crate::phrase::{Phrase, Quoted, Text};

/// What a word that every document has weighs in the choice of an excerpt. A
/// word again in the same excerpt weighs a fourth.
const LEAST: u32 = 4;

/// How common each word is where nobody knows.
const EQUAL: Common = Common::new(1, 1);

/// The words a search looked for, with those that
/// stand for them: what the last one starts, and what a mistyped one was
/// likely meant to be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    /// By stem, as [`units`](crate::analyze::units) reads texts.
    stems: BTreeMap<String, Word>,
    /// Chinese, Japanese and Korean characters asked for by themselves.
    lone: BTreeMap<char, Word>,
    /// What is to be just so.
    phrases: Vec<(Phrase, Word)>,
}

/// One of the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Word {
    /// Which of those asked for it stands for.
    part: u32,
    weight: u32,
}

/// How common a word is: how many documents have it, and of how many.
#[derive(Debug, Clone, Copy)]
pub struct Common {
    having: u64,
    of: u64,
}

impl Common {
    /// So common that `having` documents have it, of all `of`.
    #[must_use]
    pub const fn new(having: u64, of: u64) -> Self {
        Self { having, of }
    }

    /// Twice as many documents have a word that weighs [`LEAST`] less.
    fn weight(self) -> u32 {
        let times = self.of.checked_div(self.having.max(1)).unwrap_or(0);
        let halvings = times.checked_ilog2().unwrap_or(0);
        halvings.saturating_add(1).saturating_mul(LEAST)
    }
}

impl Words {
    /// The words of `query` themselves, for whoever has no index that knows
    /// which are rare. A phrase says as much as its words together.
    #[must_use]
    pub fn of(query: &str) -> Self {
        let quoted = Quoted::of(query);
        let mut words = Self::default();
        let mut parts = 0_usize..;
        for (unit, part) in units(quoted.rest()).into_iter().zip(&mut parts) {
            match unit {
                Unit::Word(_) | Unit::Pair(_) => words.add_stem(unit.stem(), part, EQUAL),
                Unit::Lone(lone) => {
                    let lone = lone.chars().map(|one| (one, Word::new(part, EQUAL)));
                    words.lone.extend(lone);
                }
            }
        }
        for (phrase, part) in quoted.phrases().iter().zip(parts) {
            let several = u32::try_from(phrase.stems().len()).unwrap_or(u32::MAX);
            let word = Word::new(part, EQUAL).times(several);
            words.phrases.push((phrase.clone(), word));
        }
        words
    }

    /// Adds the word whose stem is `stem`, which stands for the one numbered
    /// `part`.
    pub fn add_stem(&mut self, stem: String, part: usize, common: Common) {
        let word = Word::new(part, common);
        let _word = self.stems.entry(stem).or_insert(word);
    }

    /// Adds `lone`, a character asked for by itself, numbered `part`.
    pub fn add_lone(&mut self, lone: char, part: usize, common: Common) {
        let word = Word::new(part, common);
        let _word = self.lone.entry(lone).or_insert(word);
    }

    /// Adds `phrase`, numbered `part`.
    pub fn add_phrase(&mut self, phrase: Phrase, part: usize, common: Common) {
        self.phrases.push((phrase, Word::new(part, common)));
    }

    /// `text`, with where it has the words.
    #[must_use]
    pub fn mark(&self, text: &str) -> Marked {
        Marked {
            matches: highlights(text, &self.marks(text)),
            text: text.to_owned(),
        }
    }

    /// The `most` characters of `text`, or fewer, that say the most of the
    /// words, with where they have them: from one sentence or word to
    /// another where that can be, and with `…` where the text goes on. The
    /// start of a text that has none of the words.
    #[must_use]
    pub fn excerpt(&self, text: &str, most: u32) -> Marked {
        let (text, matches) = snippet(text, &self.marks(text), Length::new(most)).into_parts();
        Marked { text, matches }
    }

    fn marks(&self, text: &str) -> Vec<Mark> {
        let mut marks = Vec::new();
        if !self.stems.is_empty() {
            for (unit, place) in placed_units(text) {
                let word = self.stems.get(&unit.stem());
                marks.extend(word.map(|word| word.at(place.range())));
            }
        }
        if !self.lone.is_empty() {
            for (c, place) in characters(text) {
                let word = self.lone.get(&katakana(c));
                marks.extend(word.map(|word| word.at(place.range())));
            }
        }
        if !self.phrases.is_empty() {
            let text = Text::of(text);
            for (phrase, word) in &self.phrases {
                marks.extend(phrase.places(&text).map(|place| word.at(place)));
            }
        }
        marks
    }
}

impl Word {
    fn new(part: usize, common: Common) -> Self {
        Self {
            part: u32::try_from(part).unwrap_or(u32::MAX),
            weight: common.weight(),
        }
    }

    /// One that weighs as much as `several` of it.
    const fn times(self, several: u32) -> Self {
        Self {
            part: self.part,
            weight: self.weight.saturating_mul(several),
        }
    }

    const fn at(self, place: Range<usize>) -> Mark {
        Mark::new(place, self.part, self.weight)
    }
}

/// A text, and where it has the words a search looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    text: String,
    /// In characters, apart and in order.
    matches: Vec<Range<u32>>,
}

/// A piece of a [`Marked`] text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a text has the words or not")]
pub enum Piece<'a> {
    /// It has none of the words.
    Plain(&'a str),
    /// It is one of the words, or several with nothing between.
    Match(&'a str),
}

impl Marked {
    /// The text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Where it has the words, in characters: apart, and in order.
    #[must_use]
    pub fn matches(&self) -> &[Range<u32>] {
        &self.matches
    }

    /// The text in pieces, in order, none of them empty.
    pub fn pieces(&self) -> impl Iterator<Item = Piece<'_>> {
        let (mut rest, mut at) = (self.text.as_str(), 0);
        // The first `chars` characters of what is left.
        let mut take = move |chars: Option<u32>| {
            let chars = chars.and_then(|chars| usize::try_from(chars).ok());
            let end = chars.and_then(|chars| rest.char_indices().nth(chars));
            let (taken, left) = rest.split_at(end.map_or(rest.len(), |(end, _)| end));
            rest = left;
            taken
        };
        let marked = self.matches.iter().map(Some);
        marked
            .chain([None])
            .flat_map(move |found| {
                let Some(found) = found else {
                    return [Piece::Plain(take(None)), Piece::Match("")];
                };
                let plain = take(Some(found.start.saturating_sub(at)));
                let matching = take(Some(found.end.saturating_sub(found.start)));
                at = found.end;
                [Piece::Plain(plain), Piece::Match(matching)]
            })
            .filter(|piece| match piece {
                Piece::Plain(text) | Piece::Match(text) => !text.is_empty(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Common, Marked, Piece, Words};
    use crate::phrase::Quoted;

    const FEW: Common = Common { having: 1, of: 64 };
    const MANY: Common = Common { having: 64, of: 64 };

    /// `marked`, with brackets around the words.
    fn bracketed(marked: &Marked) -> String {
        let pieces = marked.pieces().map(|piece| match piece {
            Piece::Plain(text) => text.to_owned(),
            Piece::Match(text) => format!("[{text}]"),
        });
        pieces.collect()
    }

    fn words(stems: &[(&str, Common)]) -> Words {
        let mut words = Words::default();
        for (part, (stem, common)) in stems.iter().enumerate() {
            words.add_stem((*stem).to_owned(), part, *common);
        }
        words
    }

    #[test]
    fn a_text_is_marked_where_it_has_the_words() {
        let tea = words(&[("tea", FEW), ("東京", FEW), ("京都", FEW)]);
        for (text, marked) in [
            ("Teas & tea", "[Teas] & [tea]"),
            ("no", "no"),
            ("", ""),
            ("東京都のTEA", "[東京都]の[TEA]"),
        ] {
            assert_eq!(bracketed(&tea.mark(text)), marked);
            assert_eq!(tea.mark(text).text(), text);
        }
        assert_eq!(bracketed(&Words::default().mark("tea")), "tea");
    }

    #[test]
    fn a_phrase_is_marked_where_it_is_just_so() {
        let quoted = Quoted::of("\"red boat\"");
        let mut words = words(&[("boat", MANY)]);
        for phrase in quoted.phrases() {
            words.add_phrase(phrase.clone(), 2, FEW);
        }
        let text = "red and a Red Boat";
        assert_eq!(bracketed(&words.mark(text)), "red and a [Red Boat]");
        let long = format!("boat {} a red boat", "and on ".repeat(20));
        assert!(words.excerpt(&long, 20).text().ends_with("red boat"));
    }

    #[test]
    fn a_query_says_by_itself_what_to_mark() {
        let marked = |query: &str, text| bracketed(&Words::of(query).mark(text));
        let text = "boats, a red boat and 子猫";
        assert_eq!(marked("boat", text), "[boats], a red [boat] and 子猫");
        assert_eq!(
            marked("\"red boat\" 猫", text),
            "boats, a [red boat] and 子[猫]"
        );
        assert_eq!(marked("", text), text);
        let places = Words::of("猫 a").mark(text).matches().to_vec();
        assert_eq!(places, [7..8, 23..24]);
        // The phrase says more than either word.
        let long = format!("tea {} red boat", "and on ".repeat(20));
        let found = Words::of("tea \"red boat\"").excerpt(&long, 20);
        assert!(found.text().ends_with("red boat"), "{found:?}");
    }

    #[test]
    fn a_character_by_itself_is_marked_alone() {
        let mut words = Words::default();
        words.add_lone('猫', 0, FEW);
        words.add_lone('ネ', 1, FEW);
        assert_eq!(bracketed(&words.mark("子猫のねこ")), "子[猫]の[ね]こ");
    }

    #[test]
    fn an_excerpt_is_where_the_rare_words_are() {
        let words = words(&[("of", MANY), ("a", MANY), ("sencha", FEW)]);
        let text = format!("Of a. {}A cup of Sencha tea.", "Nothing here. ".repeat(9));
        let excerpt = bracketed(&words.excerpt(&text, 25));
        assert_eq!(excerpt, "…ere. [A] cup [of] [Sencha] tea.");
        assert_eq!(words.excerpt("None here", 4).text(), "None…");
        assert_eq!(words.excerpt("None", 4).text(), "None");
    }

    #[test]
    fn a_word_weighs_more_the_fewer_have_it() {
        let weight = |having, of| Common { having, of }.weight();
        assert_eq!([weight(8, 8), weight(4, 8), weight(1, 8)], [4, 8, 16]);
        assert_eq!([weight(0, 8), weight(0, 0), weight(2, 1)], [16, 4, 4]);
    }
}
