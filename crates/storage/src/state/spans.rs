//! Sets of keys made of spans: what a shard keeps in one medium.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Bound;

use crate::span::{End, Span};

/// A set of keys: the keys of some spans, none of which overlap or touch.
///
/// ```
/// use oleaph_storage::{End, Span, Spans};
///
/// let mut spans = Spans::default();
/// spans.insert(&Span::new("b", End::Before(b"d".to_vec())).expect("not empty"));
/// spans.insert(&Span::new("d", End::Before(b"f".to_vec())).expect("not empty"));
/// assert_eq!(spans.iter().count(), 1, "spans that touch are one");
/// spans.remove(&Span::new("c", End::Before(b"e".to_vec())).expect("not empty"));
/// assert!(spans.contains(b"b") && !spans.contains(b"c") && spans.contains(b"e"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Spans {
    /// Each span's end, by its start.
    ends: BTreeMap<Vec<u8>, End>,
}

/// Whether `end` comes after `other`: [`End::Unbounded`] after every key.
fn ends_after(end: &End, other: &End) -> bool {
    match (end, other) {
        (End::Unbounded, End::Before(_)) => true,
        (End::Before(end), End::Before(other)) => end > other,
        (End::Before(_) | End::Unbounded, End::Unbounded) => false,
    }
}

/// Whether a span that ends at `end` reaches `key`: it holds it, or ends
/// just before it.
fn reaches(end: &End, key: &[u8]) -> bool {
    match end {
        End::Unbounded => true,
        End::Before(end) => end.as_slice() >= key,
    }
}

impl Spans {
    /// Every key.
    #[must_use]
    pub fn full() -> Self {
        let mut spans = Self::default();
        spans.insert(&Span::FULL);
        spans
    }

    /// The keys of `span`.
    #[must_use]
    pub fn of(span: &Span) -> Self {
        let mut spans = Self::default();
        spans.insert(span);
        spans
    }

    /// Whether it holds no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Whether `key` is in one of its spans.
    #[must_use]
    pub fn contains(&self, key: &[u8]) -> bool {
        self.ends
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(key)))
            .next_back()
            .is_some_and(|(_, end)| end.is_after(key))
    }

    /// Its spans, in key order.
    pub fn iter(&self) -> impl Iterator<Item = Span> + '_ {
        self.ends
            .iter()
            .filter_map(|(start, end)| Span::new(start.clone(), end.clone()))
    }

    /// Its first span, if it holds any key.
    #[must_use]
    pub fn first(&self) -> Option<Span> {
        self.iter().next()
    }

    /// The spans that overlap or touch `span`, by start: those that start
    /// at or before its end and reach its start.
    fn meeting(&self, span: &Span) -> Vec<(Vec<u8>, End)> {
        let upto = match span.end() {
            End::Before(end) => Bound::Included(end.as_slice()),
            End::Unbounded => Bound::Unbounded,
        };
        self.ends
            .range::<[u8], _>((Bound::Unbounded, upto))
            .rev()
            .take_while(|(_, end)| reaches(end, span.start()))
            .map(|(start, end)| (start.clone(), end.clone()))
            .collect()
    }

    /// Adds the keys of `span`.
    pub fn insert(&mut self, span: &Span) {
        let mut start = span.start().to_vec();
        let mut end = span.end().clone();
        for (met, met_end) in self.meeting(span) {
            let _gone = self.ends.remove(&met);
            start = start.min(met);
            if ends_after(&met_end, &end) {
                end = met_end;
            }
        }
        let _earlier = self.ends.insert(start, end);
    }

    /// Takes the keys of `span` out.
    pub fn remove(&mut self, span: &Span) {
        for (met, met_end) in self.meeting(span) {
            let _gone = self.ends.remove(&met);
            if met.as_slice() < span.start() {
                let _left = self.ends.insert(met, End::Before(span.start().to_vec()));
            }
            if let End::Before(end) = span.end()
                && ends_after(&met_end, span.end())
            {
                let _right = self.ends.insert(end.clone(), met_end);
            }
        }
    }

    /// The keys it holds that `other` does not.
    #[must_use]
    pub fn without(&self, other: &Self) -> Self {
        let mut left = self.clone();
        other.iter().for_each(|span| left.remove(&span));
        left
    }

    /// The keys it holds that are in `span` too.
    #[must_use]
    pub fn within(&self, span: &Span) -> Self {
        Self::of(span).without(&Self::full().without(self))
    }
}

impl fmt::Display for Spans {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        let mut first = true;
        for span in self.iter() {
            if !std::mem::take(&mut first) {
                f.write_str(" ")?;
            }
            write!(f, "{span}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::Spans;
    use crate::span::{End, Span};

    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0_u8..3, 0..3)
    }

    fn spans() -> impl Strategy<Value = Span> {
        (key(), proptest::option::of(key())).prop_filter_map("empty", |(start, end)| {
            Span::new(start, end.map_or(End::Unbounded, End::Before))
        })
    }

    /// Every short key over a small alphabet: each sits next to its
    /// neighbours, so a set of them tells sets of spans apart.
    fn every_key() -> Vec<Vec<u8>> {
        let mut keys = vec![Vec::new()];
        let mut longest = vec![Vec::new()];
        for _ in 0..3 {
            longest = longest
                .iter()
                .flat_map(|prefix| (0..3).map(move |byte| [prefix.as_slice(), &[byte]].concat()))
                .collect();
            keys.extend(longest.iter().cloned());
        }
        keys
    }

    fn held(spans: &Spans) -> BTreeSet<Vec<u8>> {
        every_key()
            .into_iter()
            .filter(|key| spans.contains(key))
            .collect()
    }

    fn keys_of(span: &Span) -> BTreeSet<Vec<u8>> {
        every_key()
            .into_iter()
            .filter(|key| span.contains(key))
            .collect()
    }

    proptest! {
        /// Inserting and removing spans holds the keys a set of keys does,
        /// and the spans never overlap or touch.
        #[test]
        fn spans_hold_what_a_set_of_keys_does(
            changes in proptest::collection::vec((any::<bool>(), spans()), 0..12),
        ) {
            let mut spans = Spans::default();
            let mut model = BTreeSet::new();
            for (insert, span) in changes {
                if insert {
                    spans.insert(&span);
                    model.extend(keys_of(&span));
                } else {
                    spans.remove(&span);
                    model.retain(|key| !span.contains(key));
                }
                prop_assert_eq!(held(&spans), model.clone(), "keys");
                let listed: Vec<Span> = spans.iter().collect();
                // Empty spans would hide from the keys and from the list.
                let rebuilt = listed.iter().fold(Spans::default(), |mut gathered, each| {
                    gathered.insert(each);
                    gathered
                });
                prop_assert_eq!(&rebuilt, &spans, "only its spans");
                for pair in listed.windows(2) {
                    let (one, next) = (&pair[0], &pair[1]);
                    let End::Before(end) = one.end() else {
                        panic!("only the last span is unbounded");
                    };
                    prop_assert!(end.as_slice() < next.start(), "apart: {spans}");
                }
                prop_assert_eq!(spans.first(), listed.first().cloned(), "first");
                prop_assert_eq!(spans.is_empty(), listed.is_empty(), "empty");
            }
        }

        /// `without` and `within` are the differences and intersections
        /// of the keys.
        #[test]
        fn differences_and_intersections_are_of_keys(
            one in proptest::collection::vec(spans(), 0..4),
            other in proptest::collection::vec(spans(), 0..4),
            clip in spans(),
        ) {
            let gather = |list: &[Span]| {
                let mut spans = Spans::default();
                for each in list {
                    spans.insert(each);
                }
                spans
            };
            let (one, other) = (gather(&one), gather(&other));
            let difference: BTreeSet<_> = held(&one).difference(&held(&other)).cloned().collect();
            prop_assert_eq!(held(&one.without(&other)), difference, "without");
            let intersection: BTreeSet<_> = held(&one).intersection(&keys_of(&clip)).cloned().collect();
            prop_assert_eq!(held(&one.within(&clip)), intersection, "within");
        }
    }

    #[test]
    fn spans_show_as_their_spans() {
        let mut spans = Spans::default();
        assert_eq!(spans.to_string(), "none", "empty");
        spans.insert(&Span::new("a", End::Before(b"b".to_vec())).unwrap());
        spans.insert(&Span::new("c", End::Unbounded).unwrap());
        assert_eq!(spans.to_string(), "[a, b) [c, ..)", "two");
        assert_eq!(Spans::full().to_string(), "[, ..)", "every key");
        assert!(Spans::of(&Span::FULL).contains(b"anything"), "of");
    }
}
