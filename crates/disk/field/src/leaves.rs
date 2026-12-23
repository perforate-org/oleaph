//! Reading the leaves of fields one after another.

use std::ops::Bound;
use std::sync::Arc;
use std::vec;

use crate::FieldError;
use crate::field::{Field, Leaf};

/// The leaves of some fields that lie side by side, in the order of their
/// keys, each a key with what it holds: it reads one plot at a time.
#[derive(Debug)]
pub struct Leaves {
    fields: Arc<[Arc<Field>]>,
    /// The next plot to read: a field, and which of its plots.
    next: (usize, usize),
    /// The first key to give.
    start: Bound<Vec<u8>>,
    /// Those left of the plot read last.
    read: vec::IntoIter<Leaf>,
}

impl Leaves {
    /// Those of `fields` from `start` on.
    pub(crate) fn new(fields: Arc<[Arc<Field>]>, start: Bound<&[u8]>) -> Self {
        let next = match start {
            Bound::Unbounded => (0, 0),
            Bound::Included(from) | Bound::Excluded(from) => {
                let field = which(&fields, from).unwrap_or_default();
                let plot = fields.get(field).and_then(|field| field.plot(from));
                (field, plot.unwrap_or_default())
            }
        };
        Self {
            fields,
            next,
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

/// Whether `key` is before those from `start` on.
fn is_before(key: &[u8], start: &Bound<Vec<u8>>) -> bool {
    match start {
        Bound::Included(start) => key < start.as_slice(),
        Bound::Excluded(start) => key <= start.as_slice(),
        Bound::Unbounded => false,
    }
}

impl Iterator for Leaves {
    type Item = Result<Leaf, FieldError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let start = &self.start;
            if let Some(leaf) = self.read.find(|(key, _)| !is_before(key, start)) {
                return Some(Ok(leaf));
            }
            let (field, plot) = self.next;
            let leaves = self.fields.get(field)?.leaves(plot);
            self.next = match leaves {
                Some(_) => (field, plot.saturating_add(1)),
                None => (field.saturating_add(1), 0),
            };
            match leaves.transpose() {
                Ok(leaves) => self.read = leaves.unwrap_or_default().into_iter(),
                Err(error) => return Some(Err(error)),
            }
        }
    }
}
