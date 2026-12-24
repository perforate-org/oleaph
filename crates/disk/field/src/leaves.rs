//! Reading the leaves of fields one after another.

use std::ops::Bound;
use std::sync::Arc;
use std::vec;

use oleaph_codec::Way;

use crate::FieldError;
use crate::field::{Field, Leaf};

/// The leaves of some fields that lie side by side, in the order of their
/// keys or the other way round, each a key with what it holds: it reads one
/// plot at a time.
#[derive(Debug)]
pub struct Leaves {
    fields: Arc<[Arc<Field>]>,
    way: Way,
    /// The field to read next.
    field: Option<usize>,
    /// Which of its plots; `None` when all are read.
    plot: Option<usize>,
    /// Where the keys to give begin.
    start: Bound<Vec<u8>>,
    /// Those left of the plot read last.
    read: vec::IntoIter<Leaf>,
}

impl Leaves {
    /// Those of `fields` from `start` on, `way` round.
    pub(crate) fn new(fields: Arc<[Arc<Field>]>, way: Way, start: Bound<&[u8]>) -> Self {
        let foremost = way.first(fields.len());
        let (field, plot) = match start {
            Bound::Unbounded => (foremost, None),
            Bound::Included(from) | Bound::Excluded(from) => {
                let field = which(&fields, from);
                let plot = field.and_then(|field| fields.get(field)?.plot(from));
                (field, plot)
            }
        };
        // Nothing lies before the first of them, and all of it lies after.
        let field = field.or_else(|| foremost.filter(|_| way == Way::Up));
        let is_whole = way == Way::Up || matches!(start, Bound::Unbounded);
        let whole = || way.first(fields.get(field?)?.count());
        let plot = plot.or_else(|| whole().filter(|_| is_whole));
        Self {
            fields,
            way,
            field,
            plot,
            start: start.map(<[u8]>::to_vec),
            read: Vec::new().into_iter(),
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
            let start = self.start.as_ref().map(Vec::as_slice);
            // What comes before is past there for who comes the other way.
            let back = self.way.back();
            let is_given = |(key, _): &Leaf| !back.is_past(key, start);
            let leaf = match self.way {
                Way::Up => self.read.find(is_given),
                Way::Down => self.read.rfind(is_given),
            };
            if let Some(leaf) = leaf {
                return Some(Ok(leaf));
            }
            let field = self.field?;
            let Some(plot) = self.plot else {
                self.field = self.way.after(field);
                self.plot = self.way.first(self.fields.get(self.field?)?.count());
                continue;
            };
            let of = self.fields.get(field)?;
            self.plot = self.way.after(plot).filter(|plot| *plot < of.count());
            match of.leaves(plot) {
                Ok(leaves) => self.read = leaves.into_iter(),
                Err(error) => return Some(Err(error)),
            }
        }
    }
}
