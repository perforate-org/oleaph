//! The words of a passage or a query, as the lexical index holds them.

use concorde_segment::Analyzer;
use unicode_normalization::UnicodeNormalization as _;

/// The analyzer the lexical index records in its segments: Unicode words,
/// with Chinese, Japanese and Korean runs as overlapping character pairs.
/// A change to [`terms`] gives it a new version, so segments analyzed the
/// old way are not searched the new way.
pub(crate) const ANALYZER: Analyzer = Analyzer::new(1, 1);

/// The terms of `text`: NFKC-normalized and lowercased, letters and digits
/// in runs, and each run of CJK characters as its overlapping pairs (a
/// lone CJK character as itself). Everything else separates terms.
pub(crate) fn terms(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut word = String::new();
    let mut cjk: Vec<char> = Vec::new();
    for c in text.nfkc().flat_map(char::to_lowercase) {
        if is_cjk(c) {
            take_word(&mut word, &mut terms);
            cjk.push(c);
        } else {
            take_pairs(&mut cjk, &mut terms);
            if c.is_alphanumeric() {
                word.push(c);
            } else {
                take_word(&mut word, &mut terms);
            }
        }
    }
    take_word(&mut word, &mut terms);
    take_pairs(&mut cjk, &mut terms);
    terms
}

fn take_word(word: &mut String, terms: &mut Vec<String>) {
    if !word.is_empty() {
        terms.push(std::mem::take(word));
    }
}

fn take_pairs(run: &mut Vec<char>, terms: &mut Vec<String>) {
    match run.as_slice() {
        [] => {}
        [one] => terms.push(one.to_string()),
        pairs => terms.extend(pairs.windows(2).map(|pair| pair.iter().collect())),
    }
    run.clear();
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
    use super::terms;

    #[test]
    fn latin_words_are_lowercased_and_split() {
        assert_eq!(terms("Hello, World! 42x"), ["hello", "world", "42x"]);
    }

    #[test]
    fn cjk_runs_become_pairs() {
        assert_eq!(terms("東京タワー"), ["東京", "京タ", "タワ", "ワー"]);
        assert_eq!(terms("猫 と犬"), ["猫", "と犬"]);
    }

    #[test]
    fn mixed_text_switches_between_words_and_pairs() {
        assert_eq!(terms("Rustで書く"), ["rust", "で書", "書く"]);
    }

    #[test]
    fn width_variants_fold_together() {
        assert_eq!(terms("ＡＢＣ ｶﾀｶﾅ"), terms("abc カタカナ"));
    }
}
