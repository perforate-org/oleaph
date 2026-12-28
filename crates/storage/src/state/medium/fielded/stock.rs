//! Keys as they were kept, to read while the state goes on.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::Path;

use oleaph_field::{Fields, Naming};

use super::label::{NAMING, labels};
use super::layers::{Shelf, Shelved};
use crate::state::medium::PagedError;

/// Leaves of the tree over a state: each a label with its content.
pub type StateLeaves = Vec<(Vec<u8>, Vec<u8>)>;

/// The keys that a [`Shelf`] names, as they were kept: it reads them from
/// their files, which it holds open whatever becomes of their names.
#[derive(Debug, Clone)]
pub struct Stock {
    fields: Fields,
    /// What changed after those were gathered, oldest first.
    layers: Vec<Fields>,
}

impl Stock {
    /// Those that were kept as `shelved`.
    #[must_use]
    pub fn of(shelved: &Shelved) -> Self {
        let (fields, layers) = shelved.files();
        Self { fields, layers }
    }

    /// Those that `shelf` names in the directory `dir`.
    ///
    /// # Errors
    ///
    /// When a file is missing or cannot be read.
    pub fn open(dir: &Path, shelf: &Shelf) -> Result<Self, PagedError> {
        let fields = Fields::open(dir, labels(), shelf.fields(), NAMING)?;
        let layers = shelf
            .made_of()
            .map(|ids| Ok(fields.beside(&ids, Naming::WHOLE)?));
        let layers = layers.collect::<Result<_, PagedError>>()?;
        Ok(Self { fields, layers })
    }

    /// The leaves of the keys whose [labels](super::Fielded::label) are
    /// from `first` to `last`, in order.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn leaves(&self, first: &[u8], last: &[u8]) -> Result<StateLeaves, PagedError> {
        let mut held = BTreeMap::new();
        for fields in std::iter::once(&self.fields).chain(&self.layers) {
            let leaves = fields.leaves(Bound::Included(first));
            let within = |leaf: &Result<(Vec<u8>, _), _>| {
                leaf.as_ref()
                    .map_or(true, |(label, _)| label.as_slice() <= last)
            };
            for leaf in leaves.take_while(within) {
                let (label, content) = leaf?;
                let _older = held.insert(label, content);
            }
        }
        // One without content is gone.
        held.retain(|_, content| !content.is_empty());
        Ok(held.into_iter().collect())
    }
}
