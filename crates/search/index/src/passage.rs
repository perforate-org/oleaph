//! Cutting a document's text into passages.

use oleaph_terms::is_cjk;

/// The most characters a passage holds. The embedding model reads about
/// 128 tokens of late-interaction vectors per passage; this many characters
/// of Japanese or English stay near that.
pub const MAX_PASSAGE_CHARS: usize = 320;

/// Tells how passages are cut: a change to [`passages`] or to what text a
/// value has gives it a new number, so that no index mixes two ways.
pub(crate) const CUTTING: u32 = 3;

/// The passages of `text`, in order: its non-empty lines, packed together
/// up to [`MAX_PASSAGE_CHARS`] characters, and a line longer than that cut
/// after its last sentence end in the second half of the limit, or else its
/// last space there, or else whatever there is in no word, or else at the
/// limit. Without any there is one that is empty.
pub(crate) fn passages(text: &str) -> Vec<String> {
    let mut passages = Vec::new();
    let mut open: Vec<char> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        for piece in pieces(line) {
            let joined = open.len().saturating_add(1).saturating_add(piece.len());
            if !open.is_empty() && joined > MAX_PASSAGE_CHARS {
                passages.push(std::mem::take(&mut open).into_iter().collect());
            }
            if !open.is_empty() {
                open.push('\n');
            }
            open.extend(piece);
        }
    }
    if !open.is_empty() || passages.is_empty() {
        passages.push(open.into_iter().collect());
    }
    passages
}

/// `line` cut into pieces of at most [`MAX_PASSAGE_CHARS`] characters.
fn pieces(line: &str) -> Vec<Vec<char>> {
    let mut rest: Vec<char> = line.chars().collect();
    let mut pieces = Vec::new();
    while rest.len() > MAX_PASSAGE_CHARS {
        // Each piece takes at least one character, so the cutting ends.
        let cut = cut_at(&rest).max(1);
        let tail = rest.split_off(cut);
        let piece: Vec<char> = rest
            .into_iter()
            .collect::<String>()
            .trim_end()
            .chars()
            .collect();
        pieces.push(piece);
        rest = tail.into_iter().skip_while(|c| c.is_whitespace()).collect();
    }
    if !rest.is_empty() {
        pieces.push(rest);
    }
    pieces
}

/// Where to cut `chars`, longer than [`MAX_PASSAGE_CHARS`]: after the last
/// sentence end within the limit, else after its last space, else after what
/// else is in no word, as long as that keeps at least half the limit; else at
/// the limit.
fn cut_at(chars: &[char]) -> usize {
    let half = MAX_PASSAGE_CHARS.div_ceil(2);
    let within = chars.get(..MAX_PASSAGE_CHARS).unwrap_or(chars);
    let after = |is: fn(char) -> bool| {
        within
            .iter()
            .rposition(|&c| is(c))
            .map(|at| at.saturating_add(1))
            .filter(|&cut| cut >= half)
    };
    after(ends_sentence)
        .or_else(|| after(char::is_whitespace))
        .or_else(|| after(|c| !c.is_alphanumeric() && !is_cjk(c)))
        .unwrap_or(MAX_PASSAGE_CHARS)
}

const fn ends_sentence(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | '．')
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{MAX_PASSAGE_CHARS, passages};

    #[test]
    fn short_lines_pack_into_one_passage() {
        assert_eq!(
            passages("Tea\n\n  green  \nSteep it."),
            ["Tea\ngreen\nSteep it."]
        );
    }

    #[test]
    fn a_text_of_nothing_is_an_empty_passage() {
        assert_eq!(passages(" \n"), [""]);
    }

    #[test]
    fn lines_fill_a_passage_up_to_the_limit_exactly() {
        let first = "a".repeat(100);
        let second = "b".repeat(MAX_PASSAGE_CHARS - 101);
        let text = format!("{first}\n{second}");
        assert_eq!(passages(&text), std::slice::from_ref(&text));
        let over = format!("{text}b");
        assert_eq!(passages(&over).len(), 2);
    }

    #[test]
    fn a_line_of_the_limit_is_left_whole() {
        let line = "a".repeat(200) + "." + &"b".repeat(MAX_PASSAGE_CHARS - 201);
        assert_eq!(passages(&line), std::slice::from_ref(&line));
    }

    #[test]
    fn a_long_line_is_cut_at_a_sentence_end() {
        let sentence = "あ".repeat(199) + "。";
        let text = sentence.repeat(3);
        let cut = passages(&text);
        assert_eq!(cut, [sentence.clone(), sentence.clone(), sentence]);
    }

    #[test]
    fn a_line_without_sentences_is_cut_between_words() {
        let words = "あ・".repeat(90) + "、" + &"い".repeat(200);
        let cut = passages(&words);
        assert_eq!(cut, ["あ・".repeat(90) + "、", "い".repeat(200)]);
    }

    #[test]
    fn a_line_without_spaces_is_cut_after_what_is_in_no_word() {
        let [first, second] = ["a", "b"].map(|c| c.repeat(MAX_PASSAGE_CHARS - 50));
        let cut = passages(&format!("{first}-{second}"));
        assert_eq!(cut, [first + "-", second]);
    }

    #[test]
    fn a_line_without_breaks_is_cut_at_the_limit() {
        let text = "a".repeat(MAX_PASSAGE_CHARS * 2 + 1);
        let lengths: Vec<usize> = passages(&text).iter().map(|p| p.chars().count()).collect();
        assert_eq!(lengths, [MAX_PASSAGE_CHARS, MAX_PASSAGE_CHARS, 1]);
    }

    proptest! {
        #[test]
        fn passages_keep_every_word_within_the_limit(text in "[a-z。. \n]{0,2000}") {
            let cut = passages(&text);
            for passage in &cut {
                prop_assert!(passage.chars().count() <= MAX_PASSAGE_CHARS, "{passage:?}");
                let is_only = cut.len() == 1 && text.trim().is_empty();
                prop_assert!(is_only || !passage.trim().is_empty(), "an empty passage");
            }
            let words = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            prop_assert_eq!(words(&cut.concat()), words(&text));
        }
    }
}
