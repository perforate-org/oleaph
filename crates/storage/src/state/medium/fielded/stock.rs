//! Keys as they were kept, to read while the state goes on.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::Path;

use oleaph_crypto::merkle::Digest;
use oleaph_field::{FieldError, Fields, Naming};

use super::label::{NAMING, labels};
use super::layers::{Shelf, Shelved};
use crate::state::medium::PagedError;
use crate::state::medium::leaf::named;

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
        Self::new(shelved.files())
    }

    /// Those in `fields`, and in the `layers` over them, oldest first.
    pub(super) fn new((fields, layers): (Fields, Vec<Fields>)) -> Self {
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
            for leaf in leaves.take_while(|leaf| is_up_to(leaf, last)) {
                let (label, content) = leaf?;
                let _older = held.insert(label, content);
            }
        }
        // One without content is gone.
        held.retain(|_, content| !content.is_empty());
        Ok(held.into_iter().collect())
    }

    /// The labels of the leaves that [`Stock::leaves`] gives, each with the
    /// digest that the tree has for its content: it reads no long content
    /// for them.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn digests(&self, first: &[u8], last: &[u8]) -> Result<Vec<(Vec<u8>, Digest)>, PagedError> {
        let mut held = digests(&self.fields, first, last)?;
        for layer in &self.layers {
            let changed = layer.leaves(Bound::Included(first));
            for leaf in changed.take_while(|leaf| is_up_to(leaf, last)) {
                let (label, content) = leaf?;
                // One without content is gone.
                let _older = match named(&content) {
                    Some(digest) => held.insert(label, digest),
                    None => held.remove(&label),
                };
            }
        }
        Ok(held.into_iter().collect())
    }
}

/// The labels from `first` to `last` of the leaves in `fields`, each with the
/// digest of its content.
pub(super) fn digests(
    fields: &Fields,
    first: &[u8],
    last: &[u8],
) -> Result<BTreeMap<Vec<u8>, Digest>, PagedError> {
    let leaves = fields.digests(Bound::Included(first));
    let leaves = leaves.take_while(|leaf| is_up_to(leaf, last));
    Ok(leaves.collect::<Result<_, _>>()?)
}

/// Whether `leaf` is no further than `last`, or could not be read.
fn is_up_to<T>(leaf: &Result<(Vec<u8>, T), FieldError>, last: &[u8]) -> bool {
    leaf.as_ref()
        .map_or(true, |(label, _)| label.as_slice() <= last)
}
