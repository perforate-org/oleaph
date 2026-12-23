//! Reading the leaves of fields one after another.

use std::sync::Arc;
use std::vec;

use crate::FieldError;
use crate::field::{Field, Leaf};

/// The leaves of some fields that lie side by side, in the order of their
/// keys, each a key with what it holds: it reads one plot at a time.
#[derive(Debug)]
pub(crate) struct Leaves {
    fields: Arc<[Arc<Field>]>,
    /// The next plot to read: a field, and which of its plots.
    next: (usize, usize),
    /// Those left of the plot read last.
    read: vec::IntoIter<Leaf>,
}

impl Leaves {
    /// Those of `fields` from the plot `next` on: a field, and which of its
    /// plots.
    pub(crate) fn new(fields: Arc<[Arc<Field>]>, next: (usize, usize)) -> Self {
        Self {
            fields,
            next,
            read: Vec::new().into_iter(),
        }
    }
}

impl Iterator for Leaves {
    type Item = Result<Leaf, FieldError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(leaf) = self.read.next() {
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
