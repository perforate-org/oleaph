//! The first few entries of a span, from either end of it.

use std::io;

use oleaph_codec::{DecodeError, Order, Reader};

use crate::{End, Span};

/// How much a read may find: entries, and bytes of their keys and values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    entries: u64,
    bytes: u64,
}

impl Limit {
    /// No limit.
    pub const NONE: Self = Self {
        entries: u64::MAX,
        bytes: u64::MAX,
    };

    /// At most `most` entries.
    #[must_use]
    pub const fn entries(most: u64) -> Self {
        Self {
            entries: most,
            ..Self::NONE
        }
    }

    /// As few entries as come to `bytes` of keys and values or more.
    #[must_use]
    pub const fn bytes(bytes: u64) -> Self {
        Self::NONE.within(bytes)
    }

    /// It, and as few entries as come to `bytes` of keys and values or more.
    #[must_use]
    pub const fn within(self, bytes: u64) -> Self {
        Self { bytes, ..self }
    }

    /// Whether nothing more may be found.
    #[must_use]
    pub const fn is_reached(self) -> bool {
        self.entries == 0 || self.bytes == 0
    }

    /// What is left of it once `key` is found to hold `value`.
    #[must_use]
    pub fn after(self, key: &[u8], value: &[u8]) -> Self {
        // Without a limit, there is none later.
        let less = |left: u64, taken: u64| match left {
            u64::MAX => left,
            _ => left.saturating_sub(taken),
        };
        let length = key.len().saturating_add(value.len());
        Self {
            entries: less(self.entries, 1),
            bytes: less(self.bytes, u64::try_from(length).unwrap_or(u64::MAX)),
        }
    }
}

/// Which entries of a span a read asks for: the first of them in an order, up
/// to a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    span: Span,
    order: Order,
    limit: Limit,
}

impl Window {
    /// The first entries of `span` in `order`, up to `limit`.
    #[must_use]
    pub const fn new(span: Span, order: Order, limit: Limit) -> Self {
        Self { span, order, limit }
    }

    /// The span whose entries it asks for.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// The order it asks for them in.
    #[must_use]
    pub const fn order(&self) -> Order {
        self.order
    }

    /// How much it asks for.
    #[must_use]
    pub const fn limit(&self) -> Limit {
        self.limit
    }

    /// How many of `entries`, which start as its own do, are all it asks for:
    /// `None` when there may be more.
    pub fn full<K: AsRef<[u8]>, V: AsRef<[u8]>>(&self, entries: &[(K, V)]) -> Option<usize> {
        let lefts = entries.iter().scan(self.limit, |left, (key, value)| {
            *left = left.after(key.as_ref(), value.as_ref());
            Some(*left)
        });
        std::iter::once(self.limit)
            .chain(lefts)
            .position(Limit::is_reached)
    }

    /// The part of its span up to `key`, itself included, in its order: the
    /// whole span when `key` is not in it.
    #[must_use]
    pub fn up_to(&self, key: &[u8]) -> Span {
        let cut = match self.order {
            Order::Ascending => Span::new(self.span.start(), End::Before(after(key))),
            Order::Descending => Span::new(key, self.span.end().clone()),
        };
        cut.filter(|_| self.span.contains(key))
            .unwrap_or_else(|| self.span.clone())
    }

    /// The part of its span past `key` in its order, if there is any: `None`
    /// too when `key` is not in it.
    #[must_use]
    pub fn past(&self, key: &[u8]) -> Option<Span> {
        if !self.span.contains(key) {
            return None;
        }
        match self.order {
            Order::Ascending => Span::new(after(key), self.span.end().clone()),
            Order::Descending => Span::new(self.span.start(), End::Before(key.to_vec())),
        }
    }

    /// What of its span lies beyond `piece`, the first part of it in its
    /// order, if anything does.
    #[must_use]
    pub fn beyond(&self, piece: &Span) -> Option<Span> {
        match (self.order, piece.end()) {
            (Order::Ascending, End::Before(end)) => self.span.split_at(end).map(|(_, after)| after),
            (Order::Ascending, End::Unbounded) => None,
            (Order::Descending, _) => self.span.split_at(piece.start()).map(|(before, _)| before),
        }
    }

    /// Writes its span, its order, and its limit: of entries, `u64`, and of
    /// bytes, `u64`.
    ///
    /// # Errors
    ///
    /// As [`Span::encode`].
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.span.encode(out)?;
        self.order.encode(out);
        out.extend_from_slice(&self.limit.entries.to_le_bytes());
        out.extend_from_slice(&self.limit.bytes.to_le_bytes());
        Ok(())
    }

    /// Reads what [`Window::encode`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Span::decode`] and [`Order::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let span = Span::decode(reader)?;
        let order = Order::decode(reader)?;
        let limit = Limit {
            entries: reader.read()?,
            bytes: reader.read()?,
        };
        Ok(Self::new(span, order, limit))
    }
}

/// Every entry of the span, in key order.
impl From<Span> for Window {
    fn from(span: Span) -> Self {
        Self::new(span, Order::Ascending, Limit::NONE)
    }
}

/// The first key after `key`.
fn after(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{Order, Reader};

    use super::{Limit, Window};
    use crate::{End, Span};

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.into())).unwrap()
    }

    #[test]
    fn a_limit_counts_down_and_no_limit_stays_none() {
        assert_eq!(Limit::NONE.after(b"key", b"value"), Limit::NONE);
        let left = Limit::entries(3).within(9).after(b"key", b"value");
        assert_eq!(left, Limit::entries(2).within(1));
    }

    #[test]
    fn a_window_is_cut_at_a_key_in_its_order() {
        let window = |order| Window::new(span("b", "f"), order, Limit::entries(2));
        let up_to = |order, key: &[u8]| window(order).up_to(key);
        let past = |order, key: &[u8]| window(order).past(key);
        assert_eq!(up_to(Order::Ascending, b"d"), span("b", "d\0"));
        assert_eq!(past(Order::Ascending, b"d"), Some(span("d\0", "f")));
        assert_eq!(up_to(Order::Descending, b"d"), span("d", "f"));
        assert_eq!(past(Order::Descending, b"d"), Some(span("b", "d")));
        assert_eq!(past(Order::Descending, b"b"), None, "its last key");
        for order in [Order::Ascending, Order::Descending] {
            for key in [&b"a"[..], b"f"] {
                assert_eq!(up_to(order, key), span("b", "f"));
                assert_eq!(past(order, key), None);
            }
        }
        let open = Window::new(Span::FULL, Order::Descending, Limit::NONE);
        assert_eq!(open.up_to(b"x"), Span::new("x", End::Unbounded).unwrap());
    }

    #[test]
    fn a_window_goes_on_beyond_its_first_piece() {
        let beyond =
            |order, piece: Span| Window::new(span("b", "f"), order, Limit::NONE).beyond(&piece);
        assert_eq!(
            beyond(Order::Ascending, span("b", "d")),
            Some(span("d", "f"))
        );
        assert_eq!(
            beyond(Order::Descending, span("d", "f")),
            Some(span("b", "d"))
        );
        for order in [Order::Ascending, Order::Descending] {
            assert_eq!(beyond(order, span("b", "f")), None, "all of it");
        }
        let open = Window::new(Span::FULL, Order::Ascending, Limit::NONE);
        assert_eq!(open.beyond(&Span::FULL), None, "without an end");
    }

    #[test]
    fn a_window_is_full_with_as_much_as_it_asks_for() {
        let full = |limit, found: &[(&str, &str)]| {
            Window::new(Span::FULL, Order::Ascending, limit).full(found)
        };
        let found = [("a", "1"), ("b", "23"), ("c", "4")];
        assert_eq!(full(Limit::NONE, &found), None);
        assert_eq!(full(Limit::entries(0), &[]), Some(0));
        assert_eq!(full(Limit::entries(2), &found), Some(2));
        assert_eq!(full(Limit::entries(3), &found), Some(3));
        assert_eq!(full(Limit::entries(4), &found), None);
        assert_eq!(full(Limit::bytes(2), &found), Some(1));
        assert_eq!(full(Limit::bytes(3), &found), Some(2), "past the limit");
        assert_eq!(full(Limit::bytes(7), &found), Some(3));
        assert_eq!(full(Limit::bytes(8), &found), None);
    }

    #[test]
    fn a_window_reads_back_as_it_was_written() {
        for limit in [Limit::NONE, Limit::entries(7), Limit::bytes(9)] {
            let window = Window::new(span("b", "f"), Order::Descending, limit);
            let mut out = Vec::new();
            window.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            assert_eq!(Window::decode(&mut reader), Ok(window));
            reader.finish().unwrap();
        }
    }
}
