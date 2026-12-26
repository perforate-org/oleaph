//! The words of a text or a query, as the lexical index holds them.

use std::sync::LazyLock;

use concorde_segment::Analyzer;
use rust_stemmers::{Algorithm, Stemmer};
use unicode_normalization::UnicodeNormalization as _;

/// The analyzer the lexical index records in its segments: Unicode words by
/// their stems, with Chinese, Japanese and Korean runs as overlapping
/// character pairs, hiragana as katakana. A change to [`units`] or
/// [`Unit::stem`] gives it a new version, so segments analyzed the old way
/// are not searched the new way.
pub(crate) const ANALYZER: Analyzer = Analyzer::new(1, 3);

/// English's stemmer, for words in any language: it takes off the endings
/// that others write alike, plurals above all. On MIRACL it gains nDCG@10 in
/// French (0.234 to 0.252), Spanish (0.426 to 0.461) and German (0.234 to
/// 0.252) too, half to all of what each language's own stemmer does.
static STEMMER: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::English));

/// A piece of a text that the index holds as a term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unit {
    /// A run of letters and digits, without the accents of Latin letters.
    Word(String),
    /// Two CJK characters that follow one another.
    Pair(String),
    /// A CJK character between others.
    Lone(String),
}

impl Unit {
    /// The term it is indexed as.
    pub(crate) fn stem(&self) -> String {
        match self {
            Self::Word(word) => stem(word),
            Self::Pair(term) | Self::Lone(term) => term.clone(),
        }
    }

    /// The word as the text has it, if it is one.
    pub(crate) fn surface(&self) -> Option<&str> {
        match self {
            Self::Word(word) => Some(word),
            Self::Pair(_) | Self::Lone(_) => None,
        }
    }
}

/// The term the word `word` of a [`Unit::Word`] is indexed as.
pub(crate) fn stem(word: &str) -> String {
    STEMMER.stem(word).into_owned()
}

/// The units of `text`: NFKC-normalized and lowercased, letters and digits
/// in runs, and each run of CJK characters as its overlapping pairs (a
/// lone CJK character as itself). Everything else separates them. Hiragana
/// is read as katakana, as many words are written in either: on 50,000
/// Japanese products of ESCI this takes nDCG@10 from 0.567 to 0.571, and
/// from 0.506 to 0.520 with a typo; on 50,000 Japanese articles of MIRACL,
/// from 0.646 to 0.653.
pub(crate) fn units(text: &str) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut word = String::new();
    let mut cjk: Vec<char> = Vec::new();
    for c in text.nfkc().flat_map(char::to_lowercase) {
        if is_cjk(c) {
            take_word(&mut word, &mut units);
            cjk.push(katakana(c));
        } else {
            take_pairs(&mut cjk, &mut units);
            if c.is_alphanumeric() {
                word.push(c);
            } else {
                take_word(&mut word, &mut units);
            }
        }
    }
    take_word(&mut word, &mut units);
    take_pairs(&mut cjk, &mut units);
    units
}

fn take_word(word: &mut String, units: &mut Vec<Unit>) {
    if !word.is_empty() {
        let whole = std::mem::take(word);
        units.push(Unit::Word(if whole.is_ascii() {
            whole
        } else {
            unaccented(&whole)
        }));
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

fn take_pairs(run: &mut Vec<char>, units: &mut Vec<Unit>) {
    match run.as_slice() {
        [] => {}
        [one] => units.push(Unit::Lone(one.to_string())),
        pairs => units.extend(
            pairs
                .windows(2)
                .map(|pair| Unit::Pair(pair.iter().collect())),
        ),
    }
    run.clear();
}

/// The katakana for `c` if it is hiragana, and otherwise `c`: they stand in
/// the same order, 96 apart.
fn katakana(c: char) -> char {
    match c {
        '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309e}' => u32::from(c)
            .checked_add(0x60)
            .and_then(char::from_u32)
            .unwrap_or(c),
        _ => c,
    }
}

/// Han, kana and Hangul: scripts written without spaces between words.
const fn is_cjk(c: char) -> bool {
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
    use super::{Unit, units};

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
}
