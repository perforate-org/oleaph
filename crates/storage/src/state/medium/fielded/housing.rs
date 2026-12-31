//! Keeping keys through a restart.

use std::path::Path;

use super::layers::{Shelf, Shelved, Shelving};
use crate::state::medium::PagedError;

/// What keeps its keys, or can, through a restart: in a directory of its
/// own, in layers over [`Fields`](oleaph_field::Fields). None of this
/// changes what it holds.
pub trait Housing {
    /// Keeps its keys through a restart from now on, in the directory
    /// `dir`, wherever it kept them before: those in files are linked there,
    /// and the others are in memory until some are gathered. It takes every
    /// other file out of the directory.
    ///
    /// # Errors
    ///
    /// When a key or `dir` cannot be read.
    fn house(&mut self, dir: &Path) -> Result<(), PagedError>;

    /// About how many bytes the keys take whose
    /// [labels](super::Fielded::label) are from `first` to `last`.
    #[must_use]
    fn extent(&self, first: &[u8], last: &[u8]) -> u64;

    /// What changed since the last layer, to be written as the next: from
    /// then on a [`Shelf`] names all it held now. `None` without a
    /// directory.
    ///
    /// It copies nothing but the names of the keys: writing it goes on
    /// apart. Another may be started before it is written, and goes over it:
    /// they are to be written, and [added](Housing::shelved), in turn. One
    /// before which another was not written holds every key in memory.
    #[must_use]
    fn shelving(&mut self) -> Option<Shelving>;

    /// Adds the layer that was written, which later ones go by, unless the
    /// keys split since.
    fn shelved(&mut self, shelved: &Shelved);

    /// Takes the files out of the directory that neither it needs nor any
    /// of `kept`, what it was kept as and may be opened as again, nor a layer
    /// being written.
    ///
    /// # Errors
    ///
    /// When a file cannot be taken out.
    fn tidy(&mut self, kept: &[&Shelf]) -> Result<(), PagedError>;
}
