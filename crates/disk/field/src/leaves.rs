//! Reading the leaves of fields one after another.

use std::ops::Bound;
use std::sync::Arc;
use std::vec;

use oleaph_codec::Order;

use crate::FieldError;
use crate::field::{Field, Leaf};

/// The leaves of some fields that lie side by side, in the order of their
/// keys or back, each a key with what it holds: it reads one plot at a time.
#[derive(Debug)]
pub struct Leaves {
    fields: Arc<[Arc<Field>]>,
    order: Order,
    /// The next plot to read: a field, and which of its plots.
    next: Option<(usize, usize)>,
    /// The first key to give.
    first: Bound<Vec<u8>>,
    /// Those left of the plot read last.
    read: vec::IntoIter<Leaf>,
}

impl Leaves {
    /// Those of `fields` from `first` on, in `order`.
    pub(crate) fn new(fields: Arc<[Arc<Field>]>, order: Order, first: Bound<&[u8]>) -> Self {
        let next = match first {
            Bound::Unbounded => outermost(&fields, order, order.start(fields.len())),
            Bound::Included(from) | Bound::Excluded(from) => which(&fields, from)
                .and_then(|field| Some((field, fields.get(field)?.plot(from)?)))
                // It lies before them all.
                .or_else(|| match order {
                    Order::Ascending => outermost(&fields, order, 0),
                    Order::Descending => None,
                }),
        };
        Self {
            fields,
            order,
            next,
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

    /// The plot that comes after `plot` of `field`.
    fn after(&self, (field, plot): (usize, usize)) -> Option<(usize, usize)> {
        let plots = self.fields.get(field)?.count();
        let beside = self.order.next(self.order.after(plot));
        beside
            .filter(|next| *next < plots)
            .map(|next| (field, next))
            .or_else(|| outermost(&self.fields, self.order, self.order.after(field)))
    }
}

/// The first plot of `fields` that a walk in `order` comes to when it is at
/// `cursor` among them: past those that hold nothing.
fn outermost(fields: &[Arc<Field>], order: Order, cursor: usize) -> Option<(usize, usize)> {
    let mut at = order.next(cursor)?;
    loop {
        let plots = fields.get(at)?.count();
        let first = order.next(order.start(plots));
        if let Some(plot) = first.filter(|plot| *plot < plots) {
            return Some((at, plot));
        }
        at = order.next(order.after(at))?;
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
            let (field, plot) = self.next?;
            let of = self.fields.get(field)?;
            self.next = self.after((field, plot));
            match of.leaves(plot) {
                Ok(leaves) => self.read = leaves.into_iter(),
                Err(error) => return Some(Err(error)),
            }
        }
    }
}
