//! What is kept of the texts asked last, so that a text asked again and
//! again is not planned again each time.
//!
//! Applications ask few texts, each with other parameters, and planning one
//! costs more than all the rest of a short query. What a text comes to
//! depends on nothing else, so one store serves every namespace.

use std::collections::BTreeMap;
use std::mem;

use super::text::Text;

/// The most bytes of text that one half of a [`Kept`] holds. A plan takes
/// some dozens of times as much.
const MOST_TEXT: usize = 1 << 16;

/// Things by the texts they come of, those asked for longest ago forgotten.
///
/// It keeps them in two halves, so nothing tells in which order they were
/// asked for: what is new, or asked for again, goes into the young half. Once
/// that is full it is the old half, whose own things are forgotten.
#[derive(Debug)]
pub(super) struct Kept<T> {
    young: BTreeMap<Text, T>,
    old: BTreeMap<Text, T>,
    /// How many bytes of text the young half holds.
    text: usize,
}

impl<T: Clone> Kept<T> {
    /// Nothing.
    pub(super) const fn new() -> Self {
        Self {
            young: BTreeMap::new(),
            old: BTreeMap::new(),
            text: 0,
        }
    }

    /// That of `text`, if it is in the young half: nothing is to be kept for
    /// it anew.
    pub(super) fn young(&self, text: &Text) -> Option<T> {
        self.young.get(text).cloned()
    }

    /// That of `text`, if it is in the old half.
    pub(super) fn old(&self, text: &Text) -> Option<T> {
        self.old.get(text).cloned()
    }

    /// Keeps `thing` for `text` in the young half, unless the text alone would
    /// fill it.
    pub(super) fn keep(&mut self, text: &Text, thing: T) {
        if text.as_str().len() > MOST_TEXT || self.young.contains_key(text) {
            return;
        }
        let held = self.text.saturating_add(text.as_str().len());
        if held > MOST_TEXT {
            self.old = mem::take(&mut self.young);
            self.text = text.as_str().len();
        } else {
            self.text = held;
        }
        let _none = self.young.insert(text.clone(), thing);
    }
}

#[cfg(test)]
mod tests {
    use super::{Kept, MOST_TEXT, Text};

    /// A text of a quarter of what a half holds, told apart by `name`.
    fn quarter(name: char) -> Text {
        Text::gql(name.to_string().repeat(MOST_TEXT >> 2))
    }

    #[test]
    fn what_is_asked_for_longest_ago_is_forgotten() {
        let mut kept = Kept::new();
        for name in ['a', 'b', 'c', 'd'] {
            kept.keep(&quarter(name), name);
        }
        assert_eq!(kept.young(&quarter('a')), Some('a'), "a half is just full");
        assert_eq!(kept.old(&quarter('a')), None, "it is in one half");

        kept.keep(&quarter('e'), 'e');
        assert_eq!(kept.young(&quarter('a')), None, "the full half is old");
        assert_eq!(kept.old(&quarter('a')), Some('a'), "and still there");
        assert_eq!(kept.young(&quarter('e')), Some('e'), "a new one is young");

        // It is asked for again, and three more fill the half.
        for name in ['a', 'f', 'g', 'h'] {
            kept.keep(&quarter(name), name);
        }
        assert_eq!(kept.old(&quarter('a')), Some('a'), "it stays for longer");
        assert_eq!(kept.old(&quarter('b')), None, "than one asked for once");
    }

    #[test]
    fn a_text_is_counted_once() {
        let mut kept = Kept::new();
        for _ in 0..5 {
            kept.keep(&quarter('a'), 1);
        }
        kept.keep(&quarter('b'), 2);
        assert_eq!(kept.young(&quarter('a')), Some(1));
        let other = Text::sql(quarter('a').as_str());
        assert_eq!(kept.young(&other), None, "it is in another language");
    }

    #[test]
    fn a_text_that_fills_a_half_alone_is_not_kept() {
        let mut kept = Kept::new();
        let most = Text::gql("a".repeat(MOST_TEXT));
        let more = Text::gql("a".repeat(MOST_TEXT + 1));
        kept.keep(&most, 1);
        kept.keep(&more, 2);
        assert_eq!(kept.young(&most), Some(1), "one that just fits");
        assert_eq!(kept.young(&more), None, "one that does not");
    }
}
