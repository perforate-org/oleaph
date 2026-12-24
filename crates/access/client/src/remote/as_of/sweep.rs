//! Entries between two keys, a stretch at a time.

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{End, KeyValue, Keys, Span, Spans, View};

use crate::remote::{bounds, put_pairs, put_value, read_pairs, read_value};

/// A read of the entries of a span, from its start on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sweep {
    span: Span,
    /// The bytes after which it ends.
    most: u32,
}

impl Sweep {
    /// The most bytes that one shard answers with, but for the entry that
    /// comes to more.
    const MOST: u32 = 1 << 18;

    /// That of `span`, one of `beside` that are asked for together.
    #[must_use]
    pub fn new(span: Span, beside: usize) -> Self {
        let beside = u32::try_from(beside).unwrap_or(u32::MAX).max(1);
        Self {
            span,
            most: Self::MOST.checked_div(beside).unwrap_or(1).max(1),
        }
    }

    /// The first key that it reads.
    pub(crate) const fn start(&self) -> &[u8] {
        self.span.start()
    }

    /// What it comes to in a shard that holds `keys`, which `view` is of;
    /// `None` when it starts elsewhere.
    ///
    /// # Errors
    ///
    /// When the medium of the keys fails.
    pub(crate) fn among<M: Keys>(
        &self,
        keys: &Spans,
        view: &View<'_, M>,
    ) -> Result<Option<Swept>, M::Error> {
        let Some((held, rest)) = keys.head(&self.span) else {
            return Ok(None);
        };
        let (start, end) = bounds(&held);
        let entries = view.range(start, end).map(|entry| {
            let (key, value) = entry?;
            Ok((key.into_owned(), value.into_owned()))
        });
        self.over(entries, rest.as_ref()).map(Some)
    }

    /// What it comes to where `entries` are those of the span that the shard
    /// holds, in key order, and `rest` is what others do.
    ///
    /// # Errors
    ///
    /// The first of `entries`.
    fn over<E>(
        &self,
        entries: impl Iterator<Item = Result<KeyValue, E>>,
        rest: Option<&Span>,
    ) -> Result<Swept, E> {
        let most = usize::try_from(self.most.min(Self::MOST)).unwrap_or(usize::MAX);
        let mut held = Vec::new();
        let mut bytes = 0_usize;
        for entry in entries {
            let (key, value) = entry?;
            bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
            let next = [key.as_slice(), &[0]].concat();
            held.push((key, value));
            if bytes >= most {
                let next = Some(next);
                return Ok(Swept { held, next });
            }
        }
        let next = rest.map(|rest| rest.start().to_vec());
        Ok(Swept { held, next })
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.most.to_le_bytes());
        self.span.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            most: reader.read()?,
            span: Span::decode(reader)?,
        })
    }
}

/// How far a [`Sweep`] came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swept {
    held: Vec<KeyValue>,
    /// Where the rest begins, which may be past the end; `None` when there
    /// is none.
    next: Option<Vec<u8>>,
}

impl Swept {
    /// `held`, all before `next` if there is more to read.
    #[must_use]
    pub const fn new(held: Vec<KeyValue>, next: Option<Vec<u8>>) -> Self {
        Self { held, next }
    }

    /// The part of `span`, which was read, that the entries are all of, they,
    /// and the rest. `None` when it is no answer to that.
    pub(crate) fn of(self, span: Span) -> Option<(Span, Vec<KeyValue>, Option<Span>)> {
        let is_within = self.held.iter().all(|(key, _)| span.contains(key));
        let rest = self.next.and_then(|next| {
            let end = span.end().clone();
            Span::new(next, end)
        });
        let read = match &rest {
            Some(rest) => Span::new(span.start(), End::Before(rest.start().to_vec()))?,
            None => span,
        };
        is_within.then_some((read, self.held, rest))
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_pairs(out, &self.held)?;
        put_value(out, self.next.as_deref())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            held: read_pairs(reader)?,
            next: read_value(reader)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use oleaph_storage::{End, KeyValue, Span};

    use super::{Sweep, Swept};

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
    }

    fn entry(key: &str) -> KeyValue {
        (key.as_bytes().to_vec(), vec![7; 99])
    }

    fn swept(sweep: &Sweep, rest: Option<&Span>) -> Swept {
        let entries = ["b", "c", "d"].map(|key| Ok::<_, Infallible>(entry(key)));
        let Ok(swept) = sweep.over(entries.into_iter(), rest);
        swept
    }

    #[test]
    fn a_sweep_ends_with_its_bytes_its_shard_or_its_span() {
        let all = span("a", "z");
        let whole = Sweep::new(all.clone(), 1);
        let entries = vec![entry("b"), entry("c"), entry("d")];
        let done = swept(&whole, None);
        assert_eq!(done, Swept::new(entries.clone(), None));
        assert_eq!(
            done.of(all.clone()),
            Some((all.clone(), entries.clone(), None))
        );
        let rest = span("m", "z");
        assert_eq!(
            swept(&whole, Some(&rest)).of(all.clone()),
            Some((span("a", "m"), entries, Some(rest.clone())))
        );
        // The second entry is the one that comes to 200 bytes.
        let some = Sweep {
            span: all.clone(),
            most: 200,
        };
        assert_eq!(
            swept(&some, Some(&rest)).of(all),
            Some((
                span("a", "c\0"),
                vec![entry("b"), entry("c")],
                Some(span("c\0", "z"))
            ))
        );
        assert_eq!(Sweep::new(rest.clone(), usize::MAX).most, 1);
        assert_eq!(Sweep::new(rest.clone(), 4).most, Sweep::MOST >> 2);
        assert_eq!(Sweep::new(rest, 0).most, Sweep::MOST);
    }

    #[test]
    fn what_is_outside_of_a_span_is_no_answer() {
        let outside = Swept::new(vec![entry("z")], None);
        assert_eq!(outside.of(span("a", "z")), None);
        let before = Swept::new(Vec::new(), Some(b"a".to_vec()));
        assert_eq!(before.of(span("a", "z")), None, "it came nowhere");
        let past = Swept::new(Vec::new(), Some(b"z".to_vec()));
        let all = span("a", "z");
        assert_eq!(past.of(all.clone()), Some((all, Vec::new(), None)));
    }
}
