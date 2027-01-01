//! The words of a text or a query, as the lexical index holds them.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

use rust_stemmers::{Algorithm, Stemmer};
use unicode_normalization::char::{canonical_combining_class, decompose_compatible};
use unicode_normalization::{IsNormalized, UnicodeNormalization as _, is_nfkc_quick};

/// Which way of reading texts this is.
///
/// Unicode words by their stems, with Chinese, Japanese and Korean runs as
/// overlapping character pairs, hiragana as katakana. A change to [`units`] or [`Unit::stem`] gives it a new number,
/// so what was indexed the old way is not searched the new way.
pub const READING: u32 = 3;

/// English's stemmer, for words in any language: it takes off the endings
/// that others write alike, plurals above all. On MIRACL it gains nDCG@10 in
/// French (0.234 to 0.252), Spanish (0.426 to 0.461) and German (0.234 to
/// 0.252) too, half to all of what each language's own stemmer does.
static STEMMER: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::English));

/// A piece of a text that the index holds as a term.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "each is indexed in its own way")]
pub enum Unit {
    /// A run of letters and digits, without the accents of Latin letters.
    Word(String),
    /// Two CJK characters that follow one another.
    Pair(String),
    /// A CJK character between others.
    Lone(String),
}

impl Unit {
    /// The term it is indexed as.
    #[must_use]
    pub fn stem(&self) -> String {
        match self {
            Self::Word(word) => stem(word),
            Self::Pair(term) | Self::Lone(term) => term.clone(),
        }
    }

    /// The word as the text has it, if it is one.
    #[must_use]
    pub fn surface(&self) -> Option<&str> {
        match self {
            Self::Word(word) => Some(word),
            Self::Pair(_) | Self::Lone(_) => None,
        }
    }
}

/// The term the word `word` of a [`Unit::Word`] is indexed as.
#[must_use]
pub fn stem(word: &str) -> String {
    STEMMER.stem(word).into_owned()
}

/// The units of `text`.
///
/// It is NFKC-normalized and lowercased. Letters and digits are in runs, and
/// each run of CJK characters is its overlapping pairs (a lone CJK character
/// itself). Everything else separates them. Hiragana
/// is read as katakana, as many words are written in either: on 50,000
/// Japanese products of ESCI this takes nDCG@10 from 0.567 to 0.571, and
/// from 0.506 to 0.520 with a typo; on 50,000 Japanese articles of MIRACL,
/// from 0.646 to 0.653.
#[must_use]
pub fn units(text: &str) -> Vec<Unit> {
    let units = runs(text).into_iter().flat_map(Run::into_units);
    units.map(|(unit, ())| unit).collect()
}

/// The [runs](Run) of `text`, each of which makes some of its [`units`].
pub(crate) fn runs(text: &str) -> Vec<Run<()>> {
    let chars = text.nfkc().flat_map(char::to_lowercase);
    split(chars.map(|c| (c, ())))
}

/// The [`units`] of `text`, each with where in it it stands.
pub(crate) fn placed_units(text: &str) -> Vec<(Unit, Bytes)> {
    let runs = placed_runs(text).into_iter();
    runs.flat_map(Run::into_units).collect()
}

/// The [`runs`] of `text`, each with where in it it stands.
pub(crate) fn placed_runs(text: &str) -> Vec<Run<Bytes>> {
    split(characters(text))
}

/// What [`placed_runs`] gives for `text`, which is all ASCII: words alone, which
/// are read as they are but for their capitals.
pub(crate) fn ascii_words(text: &str) -> impl Iterator<Item = (Cow<'_, str>, Bytes)> {
    let mut from = 0_usize;
    let pieces = text.split_inclusive(|c: char| !c.is_ascii_alphanumeric());
    pieces.filter_map(move |piece| {
        let start = from;
        from = from.saturating_add(piece.len());
        let word = piece.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        let place = Bytes {
            from: start,
            to: start.saturating_add(word.len()),
        };
        let read = if word.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(word.to_ascii_lowercase())
        } else {
            Cow::Borrowed(word)
        };
        (!word.is_empty()).then_some((read, place))
    })
}

/// The characters `text` is read as, [normalized and lowercased](units), each
/// with where in it it comes from. Those written as one come from one place.
pub(crate) fn characters(text: &str) -> impl Iterator<Item = (char, Bytes)> {
    // The first starts one whatever it is.
    let starts = text.char_indices().skip(1).filter(|&(_, c)| is_apart(c));
    let mut starts = std::iter::once(0)
        .chain(starts.map(|(at, _)| at))
        .peekable();
    let places = std::iter::from_fn(move || {
        let from = starts.next()?;
        let to = starts.peek().copied().unwrap_or(text.len());
        Some(Bytes { from, to })
    });
    places.flat_map(move |place| {
        let written = text.get(place.range()).unwrap_or_default();
        let read = written.nfkc().flat_map(char::to_lowercase);
        read.map(move |c| (c, place))
    })
}

/// Whether NFKC reads what goes before `c` as if `c` were not there, and `c`
/// as if nothing went before.
fn is_apart(c: char) -> bool {
    let mut first = None;
    decompose_compatible(c, |part| {
        let _first = first.get_or_insert(part);
    });
    let first = first.unwrap_or(c);
    canonical_combining_class(first) == 0
        && is_nfkc_quick(std::iter::once(first)) == IsNormalized::Yes
}

/// Where in a text a piece of it stands.
pub(crate) trait Place: Copy {
    /// From where this starts to where `last` ends.
    fn through(self, last: Self) -> Self;
}

/// Somewhere: for who does not ask.
impl Place for () {
    fn through(self, (): Self) {}
}

/// The bytes from one character of a text to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bytes {
    from: usize,
    to: usize,
}

impl Bytes {
    pub(crate) const fn range(self) -> Range<usize> {
        self.from..self.to
    }
}

impl Place for Bytes {
    fn through(self, last: Self) -> Self {
        Self {
            from: self.from,
            to: last.to,
        }
    }
}

/// Characters that follow one another with nothing between, which are read
/// together, each with where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Run<P> {
    /// A word, as [`Unit::Word`] has it.
    Word(String, P),
    /// CJK characters, hiragana as katakana.
    Cjk(Vec<(char, P)>),
}

impl<P: Place> Run<P> {
    /// The units that it makes, each with where it stands.
    pub(crate) fn into_units(self) -> Vec<(Unit, P)> {
        match self {
            Self::Word(word, place) => vec![(Unit::Word(word), place)],
            Self::Cjk(run) => match run.as_slice() {
                &[(one, place)] => vec![(Unit::Lone(one.to_string()), place)],
                run => run.windows(2).filter_map(pair).collect(),
            },
        }
    }
}

/// The unit that two characters of a run make.
fn pair<P: Place>(two: &[(char, P)]) -> Option<(Unit, P)> {
    let &[(a, start), (b, end)] = two else {
        return None;
    };
    Some((Unit::Pair([a, b].iter().collect()), start.through(end)))
}

/// The runs that `chars` make.
fn split<P: Place>(chars: impl Iterator<Item = (char, P)>) -> Vec<Run<P>> {
    let mut runs = Vec::new();
    let mut word = None;
    let mut cjk = Vec::new();
    for (c, at) in chars {
        if is_cjk(c) {
            take_word(&mut word, &mut runs);
            cjk.push((katakana(c), at));
        } else {
            take_cjk(&mut cjk, &mut runs);
            if c.is_alphanumeric() {
                let (word, place) = word.get_or_insert_with(|| (String::new(), at));
                word.push(c);
                *place = place.through(at);
            } else {
                take_word(&mut word, &mut runs);
            }
        }
    }
    take_word(&mut word, &mut runs);
    take_cjk(&mut cjk, &mut runs);
    runs
}

fn take_word<P>(word: &mut Option<(String, P)>, runs: &mut Vec<Run<P>>) {
    if let Some((whole, place)) = word.take() {
        let plain = if whole.is_ascii() {
            whole
        } else {
            unaccented(&whole)
        };
        runs.push(Run::Word(plain, place));
    }
}

fn take_cjk<P>(cjk: &mut Vec<(char, P)>, runs: &mut Vec<Run<P>>) {
    if !cjk.is_empty() {
        runs.push(Run::Cjk(std::mem::take(cjk)));
    }
}

/// `word` without the accents of its Latin letters.
fn unaccented(word: &str) -> String {
    let mut plain = String::with_capacity(word.len());
    for c in word.nfd() {
        let accent = matches!(c, '\u{300}'..='\u{36f}');
        if !(accent && plain.ends_with(|before: char| before.is_ascii())) {
            plain.push(c);
        }
    }
    plain.nfc().collect()
}

/// The katakana for `c` if it is hiragana, and otherwise `c`: they stand in
/// the same order, 96 apart.
pub(crate) fn katakana(c: char) -> char {
    match c {
        '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309e}' => u32::from(c)
            .checked_add(0x60)
            .and_then(char::from_u32)
            .unwrap_or(c),
        _ => c,
    }
}

/// Han, kana and Hangul: scripts written without spaces between words.
#[must_use]
pub const fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{20000}'..='\u{2fa1f}')
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Run, Unit, ascii_words, characters, placed_runs, placed_units, units};

    fn stems(text: &str) -> Vec<String> {
        units(text).iter().map(Unit::stem).collect()
    }

    #[test]
    fn latin_words_are_lowercased_and_split() {
        assert_eq!(stems("Hello, World! 42x"), ["hello", "world", "42x"]);
    }

    #[test]
    fn forms_of_a_word_share_its_stem() {
        assert_eq!(stems("running shoes"), stems("run shoe"));
        assert_eq!(
            units("Shoes"),
            [Unit::Word("shoes".to_owned())],
            "as written"
        );
    }

    #[test]
    fn latin_letters_lose_their_accents_and_no_others_do() {
        assert_eq!(units("Café"), units("cafe"));
        assert_eq!(units("cafe\u{301}"), units("cafe"));
        for kept in ["й", "ガ", "ό"] {
            let [Unit::Word(unit) | Unit::Lone(unit)] = &units(kept)[..] else {
                panic!("one unit in {kept}");
            };
            assert_eq!(unit, kept);
        }
    }

    #[test]
    fn cjk_runs_become_pairs() {
        assert_eq!(stems("東京タワー"), ["東京", "京タ", "タワ", "ワー"]);
        assert_eq!(stems("猫 と犬"), ["猫", "ト犬"]);
        assert_eq!(units("猫"), [Unit::Lone("猫".to_owned())]);
    }

    #[test]
    fn mixed_text_switches_between_words_and_pairs() {
        assert_eq!(stems("Rustで書く"), ["rust", "デ書", "書ク"]);
    }

    #[test]
    fn hiragana_is_read_as_katakana() {
        assert_eq!(units("すまほかばー"), units("スマホカバー"));
        assert_eq!(units("ぁゖゝゞ"), units("ァヶヽヾ"));
        for other in ["ァ", "ヽ", "ー", "漢", "가"] {
            assert_eq!(stems(other).concat(), other, "not hiragana");
        }
    }

    #[test]
    fn width_variants_fold_together() {
        assert_eq!(units("ＡＢＣ ｶﾀｶﾅ"), units("abc カタカナ"));
    }

    /// Each unit of `text` beside what `text` has where it stands.
    fn written(text: &str) -> Vec<(String, &str)> {
        placed_units(text)
            .into_iter()
            .map(|(unit, place)| (unit.stem(), text.get(place.range()).unwrap()))
            .collect()
    }

    fn pairs<'a>(pairs: &[(&str, &'a str)]) -> Vec<(String, &'a str)> {
        pairs.iter().map(|&(a, b)| (a.to_owned(), b)).collect()
    }

    #[test]
    fn units_stand_where_they_are_written() {
        assert_eq!(
            written("Two Shoes, 東京都"),
            pairs(&[
                ("two", "Two"),
                ("shoe", "Shoes"),
                ("東京", "東京"),
                ("京都", "京都")
            ])
        );
        assert_eq!(written("(cafe\u{301})"), pairs(&[("cafe", "cafe\u{301}")]));
        assert_eq!(
            written("ｶﾞｽ"),
            pairs(&[("ガス", "ｶﾞｽ")]),
            "two characters are one"
        );
        assert_eq!(
            written("㌢だ"),
            pairs(&[("セン", "㌢"), ("ンチ", "㌢"), ("チダ", "㌢だ")]),
            "one character is many"
        );
        assert_eq!(written(""), []);
    }

    proptest! {
        #[test]
        fn ascii_is_read_as_any_other_text(text in "[ -~\n]{0,30}") {
            let words = ascii_words(&text);
            let words: Vec<_> = words
                .map(|(word, place)| Run::Word(word.into_owned(), place))
                .collect();
            prop_assert_eq!(words, placed_runs(&text));
        }

        #[test]
        fn placed_units_are_the_units(
            text in prop::collection::vec(
                prop_oneof![
                    any::<char>(),
                    prop::sample::select(vec![
                        'a', 'e', 'K', ' ', '\u{301}', '\u{323}', '\u{308}', '\u{327}', 'ß', 'İ',
                        'か', 'カ', 'ｶ', '\u{3099}', 'ﾞ', 'ﾟ', 'ガ', '㌢', '㍿', 'ﬁ', 'ﷺ',
                        '\u{1100}', '\u{1161}', '\u{11a8}', '가', 'ㅏ', 'ﾡ', '\u{344}', '\u{1d15e}',
                    ]),
                ],
                0..12,
            )
        ) {
            let text: String = text.into_iter().collect();
            let placed = placed_units(&text);
            let units: Vec<Unit> = units(&text);
            let same: Vec<Unit> = placed.iter().map(|(unit, _)| unit.clone()).collect();
            prop_assert_eq!(same, units);
            let mut end = 0;
            for (_, place) in characters(&text) {
                let place = place.range();
                prop_assert!(!text.get(place.clone()).unwrap().is_empty());
                prop_assert!(place.end == end || place.start >= end, "in order");
                end = place.end;
            }
        }
    }
}
