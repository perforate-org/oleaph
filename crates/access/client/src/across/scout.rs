//! A call run ahead of a transaction across shards, on what it read so
//! far: where it reaches a key not read yet, it stops and says which, so
//! that the transaction reads it from its shard and runs the call again.
//!
//! The call is deterministic, so each run reads what the one before read,
//! and one more key or span: it comes to an end within as many runs as it
//! reads keys and spans. The transaction records every read, so its
//! commit fails if any of them changed before it.

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_storage::{End, Holding, Lifetime, Span};

/// What a call stopped at: a key or a span it read before the
/// transaction did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Missing {
    /// The value of a key.
    Key(Vec<u8>),
    /// The keys of a span.
    Span(Span),
}

/// What the transaction read: the values of keys, and every key of
/// whole spans.
#[derive(Debug, Default)]
pub(crate) struct Scout {
    values: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    spans: Vec<Span>,
}

impl Scout {
    /// Notes that `key` holds `value`, or nothing.
    pub(crate) fn read(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        let _before = self.values.insert(key, value);
    }

    /// Notes that `entries` are every key of `span` that holds a value.
    pub(crate) fn scanned(
        &mut self,
        span: Span,
        entries: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) {
        for (key, value) in entries {
            self.read(key, Some(value));
        }
        self.spans.push(span);
    }

    /// Whether a span read whole holds `key`.
    fn spanned(&self, key: &[u8]) -> bool {
        self.spans.iter().any(|span| span.contains(key))
    }

    /// The span read whole that holds all of `asked`, if one does.
    fn spanning(&self, asked: &Span) -> bool {
        self.spans
            .iter()
            .any(|span| span.contains(asked.start()) && reaches(span.end(), asked.end()))
    }
}

/// Whether a span that ends at `end` reaches as far as one that ends at
/// `asked`.
fn reaches(end: &End, asked: &End) -> bool {
    match (end, asked) {
        (End::Before(end), End::Before(asked)) => asked <= end,
        (End::Before(_), End::Unbounded | _) => false,
        (End::Unbounded | _, _) => true,
    }
}

/// The span between `start` and `end`: `None` for an empty or reversed
/// range.
fn span_of(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Option<Span> {
    let past = |key: &[u8]| [key, &[0]].concat();
    let from = match start {
        Bound::Included(key) => key.to_vec(),
        Bound::Excluded(key) => past(key),
        Bound::Unbounded => Vec::new(),
    };
    let to = match end {
        Bound::Included(key) => End::Before(past(key)),
        Bound::Excluded(key) => End::Before(key.to_vec()),
        Bound::Unbounded => End::Unbounded,
    };
    Span::new(from, to)
}

/// The keys the transaction read; a read of any other stops the call.
impl Holding for Scout {
    type Error = Missing;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Missing> {
        match self.values.get(key) {
            Some(value) => Ok(value.clone().map(|value| (value, Lifetime::Lasting))),
            None if self.spanned(key) => Ok(None),
            None => Err(Missing::Key(key.to_vec())),
        }
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Missing> {
        // An empty or reversed range holds no keys.
        let Some(asked) = span_of(start, end) else {
            return Ok(Vec::new());
        };
        if !self.spanning(&asked) {
            return Err(Missing::Span(asked));
        }
        Ok(self
            .values
            .iter()
            .filter(|&(key, value)| value.is_some() && asked.contains(key))
            .map(|(key, _value)| key.clone())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound::{Excluded, Included, Unbounded};

    use oleaph_storage::{End, Holding as _, Lifetime, Span};

    use super::{Missing, Scout};

    fn span(start: &[u8], end: Option<&[u8]>) -> Span {
        let end = end.map_or(End::Unbounded, |end| End::Before(end.to_vec()));
        Span::new(start.to_vec(), end).unwrap()
    }

    #[test]
    fn a_key_not_read_stops_the_call_and_one_read_answers() {
        let mut scout = Scout::default();
        assert_eq!(scout.held(b"k"), Err(Missing::Key(b"k".to_vec())));
        scout.read(b"k".to_vec(), Some(b"v".to_vec()));
        scout.read(b"none".to_vec(), None);
        assert_eq!(
            scout.held(b"k"),
            Ok(Some((b"v".to_vec(), Lifetime::Lasting)))
        );
        assert_eq!(scout.held(b"none"), Ok(None), "read as holding nothing");
    }

    #[test]
    fn a_span_read_whole_answers_its_keys_and_the_ranges_within_it() {
        let mut scout = Scout::default();
        assert_eq!(
            scout.keys_between(Included(b"b"), Excluded(b"d")),
            Err(Missing::Span(span(b"b", Some(b"d"))))
        );
        scout.scanned(
            span(b"b", Some(b"e")),
            [
                (b"b".to_vec(), b"1".to_vec()),
                (b"c".to_vec(), b"2".to_vec()),
            ],
        );
        scout.read(b"d".to_vec(), None);
        assert_eq!(
            scout.held(b"c\x00"),
            Ok(None),
            "a key of the span holding nothing"
        );
        assert_eq!(
            scout.keys_between(Excluded(b"b"), Included(b"d")),
            Ok(vec![b"c".to_vec()]),
            "within the span, without keys holding nothing"
        );
        assert_eq!(
            scout.keys_between(Included(b"b"), Excluded(b"e")),
            Ok(vec![b"b".to_vec(), b"c".to_vec()]),
            "the whole span"
        );
        assert_eq!(
            scout.keys_between(Included(b"b"), Included(b"e")),
            Err(Missing::Span(span(b"b", Some(b"e\x00")))),
            "one key past it"
        );
        assert_eq!(
            scout.keys_between(Included(b"a"), Excluded(b"c")),
            Err(Missing::Span(span(b"a", Some(b"c")))),
            "from before it"
        );
        assert_eq!(
            scout.keys_between(Included(b"c"), Unbounded),
            Err(Missing::Span(span(b"c", None))),
            "to no end"
        );
        assert_eq!(
            scout.held(b"e"),
            Err(Missing::Key(b"e".to_vec())),
            "past it"
        );
        assert_eq!(
            scout.keys_between(Included(b"d"), Excluded(b"c")),
            Ok(Vec::new()),
            "a reversed range"
        );
    }

    #[test]
    fn a_span_to_no_end_answers_every_range_from_its_start() {
        let mut scout = Scout::default();
        scout.scanned(span(b"", None), [(b"x".to_vec(), b"1".to_vec())]);
        assert_eq!(
            scout.keys_between(Unbounded, Unbounded),
            Ok(vec![b"x".to_vec()])
        );
        assert_eq!(
            scout.keys_between(Included(b"y"), Unbounded),
            Ok(Vec::new())
        );
        assert_eq!(scout.held(b"a"), Ok(None));
    }
}
