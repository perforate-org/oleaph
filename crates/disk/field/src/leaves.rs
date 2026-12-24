//! Reading the leaves of fields one after another.

use std::ops::Bound;
use std::sync::Arc;
use std::vec;

use oleaph_codec::{Cursor, Order};

use crate::FieldError;
use crate::field::{Field, Leaf};

/// The leaves of some fields that lie side by side, in the order of their
/// keys or back, each a key with what it holds: it reads one plot at a time.
#[derive(Debug)]
pub struct Leaves {
    fields: Arc<[Arc<Field>]>,
    order: Order,
    /// The walk's place among the fields.
    place: Cursor,
    /// The field it is in, and its place among that one's plots.
    within: Option<(usize, Cursor)>,
    /// The first key to give.
    first: Bound<Vec<u8>>,
    /// Those left of the plot read last.
    read: vec::IntoIter<Leaf>,
}

impl Leaves {
    /// Those of `fields` from `first` on, in `order`.
    pub(crate) fn new(fields: Arc<[Arc<Field>]>, order: Order, first: Bound<&[u8]>) -> Self {
        let from = match first {
            Bound::Unbounded => None,
            Bound::Included(from) | Bound::Excluded(from) => Some(from),
        };
        let within = from.and_then(|from| {
            let at = which(&fields, from)?;
            let plot = fields.get(at)?.plot(from);
            // Up to the plot of the key, itself still to read.
            let before = match order {
                Order::Ascending => plot.unwrap_or_default(),
                Order::Descending => plot.map_or(0, |plot| plot.saturating_add(1)),
            };
            Some((at, Cursor::at(order, before)))
        });
        let place = match (within, from) {
            (Some((at, _)), _) => Cursor::past(order, at),
            // The key lies before them all.
            (None, Some(_)) => Cursor::at(order, 0),
            (None, None) => Cursor::start(order, fields.len()),
        };
        Self {
            fields,
            order,
            place,
            within,
            first: first.map(<[u8]>::to_vec),
            read: Vec::new().into_iter(),
        }
    }

    /// The next leaf of the plot read last, from the first key on.
    fn leaf(&mut self) -> Option<Leaf> {
        let (order, first) = (self.order, self.first.as_ref().map(Vec::as_slice));
        let reached = |(key, _): &Leaf| !order.is_ahead(key, first);
        match order {
            Order::Ascending => self.read.find(reached),
            Order::Descending => self.read.rfind(reached),
        }
    }

    /// The next plot to read, and the field it is of.
    fn plot(&mut self) -> Option<(&Field, usize)> {
        loop {
            if let Some((at, plots)) = &mut self.within
                && let Some(plot) = plots.next(self.fields.get(*at)?.count())
            {
                return Some((self.fields.get(*at)?, plot));
            }
            let at = self.place.next(self.fields.len())?;
            let plots = self.fields.get(at)?.count();
            self.within = Some((at, Cursor::start(self.order, plots)));
        }
    }
}

/// Which of `fields`, side by side, is of `key`: the last that does not
/// start after it.
pub(crate) fn which(fields: &[Arc<Field>], key: &[u8]) -> Option<usize> {
    fields
        .partition_point(|field| field.bounds().start() <= key)
        .checked_sub(1)
}

impl Iterator for Leaves {
    type Item = Result<Leaf, FieldError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(leaf) = self.leaf() {
                return Some(Ok(leaf));
            }
            let (field, plot) = self.plot()?;
            match field.leaves(plot) {
                Ok(leaves) => self.read = leaves.into_iter(),
                Err(error) => return Some(Err(error)),
            }
        }
    }
}
