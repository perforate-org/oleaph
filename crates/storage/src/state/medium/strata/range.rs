//! Walks over the keys of a [`Strata`](super::Strata): memory and pages as one.

use std::iter::Peekable;
use std::ops::Bound;

use oleaph_codec::Order;

use super::Layers;
use super::changed::Held;
use crate::span::{End, Span, Spans};
use crate::state::medium::{
    Depth, Keys as _, MemoryRange, PagedError, PagedRange, Record, Sure as _,
};

/// A piece of a range, by where its keys are read from.
#[derive(Debug)]
pub(super) enum Piece {
    /// Memory holds every one there is.
    Memory(Span),
    /// The pages, but for those that changed, which memory holds.
    Pages(Span),
}

impl Piece {
    pub(super) const fn keys(&self) -> &Span {
        match self {
            Self::Memory(keys) | Self::Pages(keys) => keys,
        }
    }
}

/// The bounds of the keys of `span`.
pub(super) const fn bounds(span: &Span) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let end = match span.end() {
        End::Before(end) => Bound::Excluded(end.as_slice()),
        End::Unbounded => Bound::Unbounded,
    };
    (Bound::Included(span.start()), end)
}

/// The keys between `start` and `end`, in pieces each read one way, by
/// whether `resident` holds them, in key order.
pub(super) fn pieces(resident: &Spans, (start, end): (Bound<&[u8]>, Bound<&[u8]>)) -> Vec<Piece> {
    let Some(range) = Span::between(start, end) else {
        return Vec::new();
    };
    let range = Spans::from(range);
    let (in_memory, in_pages) = (resident.within(&range), range.without(resident));
    let in_memory = in_memory.iter().map(Piece::Memory);
    let mut pieces: Vec<_> = in_memory.chain(in_pages.iter().map(Piece::Pages)).collect();
    pieces.sort_by(|one, other| one.keys().start().cmp(other.keys().start()));
    pieces
}

/// The keys of a [`Strata`](super::Strata) between two bounds.
#[derive(Debug)]
pub struct StrataRange<'a> {
    layers: Layers<'a>,
    order: Order,
    depth: Depth,
    pieces: std::vec::IntoIter<Piece>,
    current: Option<Layer<'a>>,
}

impl<'a> StrataRange<'a> {
    pub(super) fn new(
        layers: Layers<'a>,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> Self {
        Self {
            layers,
            order,
            depth,
            pieces: pieces(layers.resident, bounds).into_iter(),
            current: None,
        }
    }
}

/// The keys of a piece of a [`StrataRange`].
#[derive(Debug)]
enum Layer<'a> {
    Memory(Box<MemoryRange<'a>>),
    Merged(Box<Merged<'a>>),
}

impl<'a> Iterator for StrataRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let record = match self.current.as_mut() {
                Some(Layer::Memory(range)) => range.next().map(|record| Ok(record.sure())),
                Some(Layer::Merged(range)) => range.next(),
                None => None,
            };
            if record.is_some() {
                return record;
            }
            let piece = self.order.take(&mut self.pieces)?;
            let (bounds, depth) = (bounds(piece.keys()), self.depth);
            self.current = Some(match piece {
                Piece::Memory(_) => {
                    Layer::Memory(Box::new(self.layers.memory.walk(self.order, bounds, depth)))
                }
                Piece::Pages(_) => Layer::Merged(Box::new(Merged::new(
                    self.layers,
                    self.order,
                    bounds,
                    depth,
                ))),
            });
        }
    }
}

/// The keys the pages hold that did not change, and the changed ones, as
/// memory holds them, in one order.
#[derive(Debug)]
struct Merged<'a> {
    order: Order,
    pages: Peekable<PagedRange<'a>>,
    memory: Peekable<MemoryRange<'a>>,
    changed: Peekable<oleaph_cow::Range<'a, Held>>,
}

impl<'a> Merged<'a> {
    fn new(
        layers: Layers<'a>,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> Self {
        Self {
            order,
            pages: layers.pages.walk(order, bounds, depth).peekable(),
            memory: layers.memory.walk(order, bounds, depth).peekable(),
            changed: layers.changed.walk(order, bounds).peekable(),
        }
    }

    /// Passes the keys of the pages that changed since.
    fn pass_changed(&mut self) {
        let order = self.order;
        while let Some(Ok((key, _))) = self.pages.peek() {
            while self
                .changed
                .next_if(|(changed, _)| comes_before(order, changed, key))
                .is_some()
            {}
            if self
                .changed
                .peek()
                .is_none_or(|(changed, _)| *changed != &**key)
            {
                return;
            }
            let _changed_since = self.pages.next();
        }
    }
}

impl<'a> Iterator for Merged<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.pass_changed();
        let from_memory = match (self.memory.peek(), self.pages.peek()) {
            (_, Some(Err(_))) | (None | Some(Err(_)), _) => false,
            (Some(_), None) => true,
            (Some(Ok((changed, _))), Some(Ok((key, _)))) => comes_before(self.order, changed, key),
        };
        if from_memory {
            self.memory.next().map(|record| Ok(record.sure()))
        } else {
            self.pages.next()
        }
    }
}

/// Whether a walk in `order` comes to `one` before `other`.
fn comes_before(order: Order, one: &[u8], other: &[u8]) -> bool {
    match order {
        Order::Ascending => one < other,
        Order::Descending => one > other,
    }
}
