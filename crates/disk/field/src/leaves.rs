//! Reading the leaves of fields one after another.

use std::ops::Bound;
use std::sync::Arc;
use std::vec;

use oleaph_codec::{Cursor, Order};

use crate::FieldError;
use crate::strip::Strip;

/// How the leaves of a plot of a field are read, counted from 0.
pub(crate) type Reading<T> = fn(&Strip, usize) -> Result<Vec<(Vec<u8>, T)>, FieldError>;

/// The leaves of some fields that lie side by side, in the order of their
/// keys or back, each a key with what it holds, or with the digest of that:
/// it reads one plot at a time.
#[derive(Debug)]
pub struct Leaves<T = Vec<u8>> {
    fields: Arc<[Arc<Strip>]>,
    order: Order,
    /// The walk's place among the fields.
    place: Cursor,
    /// The field it is in, and its place among that one's plots.
    within: Option<(usize, Cursor)>,
    /// How it reads a plot of a field.
    reading: Reading<T>,
    /// The first key to give.
    first: Bound<Vec<u8>>,
    /// Those left of the plot read last.
    read: vec::IntoIter<(Vec<u8>, T)>,
}

impl<T> Leaves<T> {
    /// Those of `fields` from `first` on, in `order`, as `reading` reads them.
    pub(crate) fn new(
        fields: Arc<[Arc<Strip>]>,
        (order, first): (Order, Bound<&[u8]>),
        reading: Reading<T>,
    ) -> Self {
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
            reading,
            first: first.map(<[u8]>::to_vec),
            read: Vec::new().into_iter(),
        }
    }

    /// The next plot to read, and the field it is of.
    fn plot(&mut self) -> Option<(&Strip, usize)> {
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
pub(crate) fn which(fields: &[Arc<Strip>], key: &[u8]) -> Option<usize> {
    fields
        .partition_point(|field| field.bounds().start() <= key)
        .checked_sub(1)
}

impl<T> Iterator for Leaves<T> {
    type Item = Result<(Vec<u8>, T), FieldError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (order, first) = (self.order, self.first.as_ref().map(Vec::as_slice));
            let reached = |(key, _): &(Vec<u8>, T)| !order.is_ahead(key, first);
            let leaf = match order {
                Order::Ascending => self.read.find(reached),
                Order::Descending => self.read.rfind(reached),
            };
            if let Some(leaf) = leaf {
                return Some(Ok(leaf));
            }
            let reading = self.reading;
            let (field, plot) = self.plot()?;
            match reading(field, plot) {
                Ok(leaves) => self.read = leaves.into_iter(),
                Err(error) => return Some(Err(error)),
            }
        }
    }
}
