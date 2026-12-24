//! The first few entries of a span, from either end of it.

use std::io;

use oleaph_codec::{DecodeError, Order, Reader};

use crate::{End, Span};

/// Which entries of a span a read asks for: the first of them in an order, up
/// to so many, or all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    span: Span,
    order: Order,
    most: u64,
}

impl Window {
    /// The first entries of `span` in `order`, at most `most` of them.
    #[must_use]
    pub const fn new(span: Span, order: Order, most: u64) -> Self {
        Self { span, order, most }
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

    /// How many it asks for at most.
    #[must_use]
    pub const fn most(&self) -> u64 {
        self.most
    }

    /// Whether as many as `found` entries of the span are all it asks for.
    #[must_use]
    pub fn is_full(&self, found: usize) -> bool {
        u64::try_from(found).is_ok_and(|found| found >= self.most)
    }

    /// The part of its span up to `key`, itself included, in its order: the
    /// whole span when `key` is not in it.
    #[must_use]
    pub fn up_to(&self, key: &[u8]) -> Span {
        let after = [key, &[0]].concat();
        let cut = match self.order {
            Order::Ascending => Span::new(self.span.start(), End::Before(after)),
            Order::Descending => Span::new(key, self.span.end().clone()),
        };
        cut.filter(|_| self.span.contains(key))
            .unwrap_or_else(|| self.span.clone())
    }

    /// Writes its span, its order and how many it asks for.
    ///
    /// # Errors
    ///
    /// As [`Span::encode`].
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.span.encode(out)?;
        self.order.encode(out);
        out.extend_from_slice(&self.most.to_le_bytes());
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
        Ok(Self::new(span, order, reader.read()?))
    }
}

/// Every entry of the span, in key order.
impl From<Span> for Window {
    fn from(span: Span) -> Self {
        Self::new(span, Order::Ascending, u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{Order, Reader};

    use super::Window;
    use crate::{End, Span};

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.into())).unwrap()
    }

    #[test]
    fn a_window_is_cut_after_a_key_in_its_order() {
        let window = |order| Window::new(span("b", "f"), order, 2);
        let up_to = |order, key: &[u8]| window(order).up_to(key);
        assert_eq!(up_to(Order::Ascending, b"d"), span("b", "d\0"));
        assert_eq!(up_to(Order::Descending, b"d"), span("d", "f"));
        for order in [Order::Ascending, Order::Descending] {
            assert_eq!(up_to(order, b"a"), span("b", "f"));
            assert_eq!(up_to(order, b"f"), span("b", "f"));
        }
        let open = Window::new(Span::FULL, Order::Descending, 1);
        assert_eq!(open.up_to(b"x"), Span::new("x", End::Unbounded).unwrap());
    }

    #[test]
    fn a_window_is_full_with_as_many_as_it_asks_for() {
        let window = Window::new(Span::FULL, Order::Ascending, 2);
        assert_eq!(
            [1, 2, 3].map(|found| window.is_full(found)),
            [false, true, true]
        );
        assert!(!Window::from(Span::FULL).is_full(1 << 40));
    }

    #[test]
    fn a_window_reads_back_as_it_was_written() {
        let window = Window::new(span("b", "f"), Order::Descending, 7);
        let mut bytes = Vec::new();
        window.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Window::decode(&mut reader).unwrap(), window);
        reader.finish().unwrap();
        assert_eq!((window.order(), window.most()), (Order::Descending, 7));
    }
}
