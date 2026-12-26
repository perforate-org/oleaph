//! How far the entries of a window were read.

use std::io;

use oleaph_codec::{DecodeError, Order, Reader};
use oleaph_storage::{End, KeyValue, Span};

use crate::remote::{put_pairs, put_value, read_pairs, read_value};

/// How far a [`Look::Sweep`](crate::remote::Look::Sweep) came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swept {
    held: Vec<KeyValue>,
    /// Where the rest begins, which may be past the end, or where it ends if
    /// the span is read from there; `None` when there is none.
    next: Option<Vec<u8>>,
}

impl Swept {
    /// `held`, all on this side of `next` if there is more to read.
    #[must_use]
    pub const fn new(held: Vec<KeyValue>, next: Option<Vec<u8>>) -> Self {
        Self { held, next }
    }

    /// The part of `span`, which was read in `order`, that the entries are
    /// all of, they, and the rest. `None` when it is no answer to that.
    pub(crate) fn of(
        self,
        span: Span,
        order: Order,
    ) -> Option<(Span, Vec<KeyValue>, Option<Span>)> {
        let is_within = self.held.iter().all(|(key, _)| span.contains(key));
        let (read, rest) = match (self.next, order) {
            (None, _) => (Some(span), None),
            (Some(next), Order::Ascending) => match Span::new(next, span.end().clone()) {
                Some(rest) => {
                    let end = End::Before(rest.start().to_vec());
                    (Span::new(span.start(), end), Some(rest))
                }
                None => (Some(span), None),
            },
            (Some(next), Order::Descending) => {
                let rest = Span::new(span.start(), End::Before(next.clone()));
                (Span::new(next, span.end().clone()), rest)
            }
        };
        is_within.then_some((read?, self.held, rest))
    }

    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_pairs(out, &self.held)?;
        put_value(out, self.next.as_deref())
    }

    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            held: read_pairs(reader)?,
            next: read_value(reader)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{Order, Reader};
    use oleaph_storage::{End, KeyValue, Span};

    use super::Swept;

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
    }

    fn entry(key: &str) -> KeyValue {
        (key.as_bytes().to_vec(), vec![7; 99])
    }

    #[test]
    fn a_sweep_leaves_what_is_past_the_last_that_it_read() {
        let all = span("a", "z");
        let entries = vec![entry("b"), entry("c")];
        let done = Swept::new(entries.clone(), None);
        assert_eq!(
            done.of(all.clone(), Order::Ascending),
            Some((all.clone(), entries.clone(), None))
        );
        let some = Swept::new(entries.clone(), Some(b"m".to_vec()));
        assert_eq!(
            some.of(all, Order::Ascending),
            Some((span("a", "m"), entries, Some(span("m", "z"))))
        );
    }

    #[test]
    fn a_sweep_is_the_same_once_it_was_sent() {
        for next in [None, Some(b"m".to_vec())] {
            let swept = Swept::new(vec![entry("b"), entry("c")], next);
            let mut bytes = Vec::new();
            swept.encode(&mut bytes).unwrap();
            assert_eq!(Swept::decode(&mut Reader::new(&bytes)).unwrap(), swept);
        }
    }

    #[test]
    fn a_sweep_back_leaves_what_is_before_the_last_that_it_read() {
        let all = span("a", "z");
        let entries = vec![entry("d"), entry("c")];
        let some = Swept::new(entries.clone(), Some(b"c".to_vec()));
        assert_eq!(
            some.of(all.clone(), Order::Descending),
            Some((span("c", "z"), entries, Some(span("a", "c"))))
        );
        // Nothing is before the start.
        let last = Swept::new(vec![entry("a")], Some(b"a".to_vec()));
        let done = Some((all.clone(), vec![entry("a")], None));
        assert_eq!(last.of(all.clone(), Order::Descending), done);
        let past = Swept::new(Vec::new(), Some(b"z".to_vec()));
        assert_eq!(past.of(all, Order::Descending), None, "it came nowhere");
    }

    #[test]
    fn what_is_outside_of_a_span_is_no_answer() {
        let outside = Swept::new(vec![entry("z")], None);
        assert_eq!(outside.of(span("a", "z"), Order::Ascending), None);
        let before = Swept::new(Vec::new(), Some(b"a".to_vec()));
        assert_eq!(
            before.of(span("a", "z"), Order::Ascending),
            None,
            "it came nowhere"
        );
        let past = Swept::new(Vec::new(), Some(b"z".to_vec()));
        let all = span("a", "z");
        assert_eq!(
            past.of(all.clone(), Order::Ascending),
            Some((all, Vec::new(), None))
        );
    }
}
