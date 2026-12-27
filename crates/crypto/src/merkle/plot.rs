//! What lies at the bottom of a [`Tree`](super::Tree): leaves it holds
//! itself, or a subtree whose leaves are kept elsewhere.

use crate::merkle::Digest;
use crate::merkle::arena::Node;
use crate::merkle::bits::Side;
use crate::merkle::bunch::Bunch;
use crate::merkle::stand::Stand;

/// A subtree of a [`Tree`](super::Tree) whose leaves are kept elsewhere.
///
/// They may be on disk, say: the tree knows its outermost keys and its hash
/// alone, and `place`, by which the one who keeps the leaves finds them. A
/// tree sealed before the plot [turned](super::Batch::turn) still holds the
/// plot as it was, so what the keeper needs to know of this very version of
/// it goes with it, as a [note](Plot::note).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plot {
    first: Box<[u8]>,
    last: Box<[u8]>,
    hash: Digest,
    leaves: usize,
    place: u64,
    note: Box<[u8]>,
}

impl Plot {
    /// The subtree `stand`, whose leaves are kept at `place`.
    #[must_use]
    pub fn new(stand: &Stand<'_>, place: u64) -> Self {
        Self {
            first: stand.first().into(),
            last: stand.last().into(),
            hash: stand.hash(),
            leaves: stand.leaves(),
            place,
            note: Box::default(),
        }
    }

    /// The same, with `note` for the one who keeps its leaves.
    #[must_use]
    pub fn noted(self, note: Box<[u8]>) -> Self {
        Self { note, ..self }
    }

    /// The subtree.
    #[must_use]
    pub const fn stand(&self) -> Stand<'_> {
        Stand::known((&self.first, &self.last), self.leaves, self.hash)
    }

    /// Where its leaves are kept.
    #[must_use]
    pub const fn place(&self) -> u64 {
        self.place
    }

    /// What the one who keeps its leaves [noted](Plot::noted): nothing, if
    /// nothing.
    #[must_use]
    pub fn note(&self) -> &[u8] {
        &self.note
    }
}

/// What lies below the lowest branches of a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Bed {
    Bunch(Bunch),
    Plot(Box<Plot>),
}

impl Bed {
    /// The leaves it holds itself, unless they are kept elsewhere.
    pub(super) const fn bunch(&self) -> Option<&Bunch> {
        match self {
            Self::Bunch(bunch) => Some(bunch),
            Self::Plot(_) => None,
        }
    }

    /// The subtree kept elsewhere, if it is one.
    pub(super) fn plot(&self) -> Option<&Plot> {
        match self {
            Self::Bunch(_) => None,
            Self::Plot(plot) => Some(plot),
        }
    }

    /// Its outermost key on one side.
    pub(super) fn outermost(&self, on: Side) -> Option<&[u8]> {
        match (self, on) {
            (Self::Bunch(bunch), _) => bunch.outermost(on),
            (Self::Plot(plot), Side::Left) => Some(&plot.first),
            (Self::Plot(plot), Side::Right) => Some(&plot.last),
        }
    }

    /// Its hash.
    pub(super) fn hash(&self) -> Option<Digest> {
        match self {
            Self::Bunch(bunch) => bunch.hash(),
            Self::Plot(plot) => Some(plot.hash),
        }
    }
}

/// A write changes the digest of one leaf of a bunch: one that changes
/// which keys it holds, or anything of a plot, makes another bed.
impl Node for Bed {
    type Part = (usize, Digest);

    fn swap(&mut self, (at, digest): Self::Part) -> Option<Self::Part> {
        match self {
            Self::Bunch(bunch) => Some((at, bunch.swap(at, digest)?)),
            Self::Plot(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Bed, Plot};
    use crate::merkle::Digest;
    use crate::merkle::stand::Stand;

    #[test]
    fn a_note_goes_with_its_plot() {
        let plot = Plot::new(&Stand::leaf(b"a", Digest::of(b"1")), 7);
        assert_eq!(plot.note(), b"");
        let noted = plot.clone().noted(Box::from(*b"seen"));
        assert_eq!(noted.note(), b"seen");
        assert_eq!(noted.stand().hash(), plot.stand().hash());
        assert_eq!(noted.place(), 7);
    }

    #[test]
    fn a_plot_takes_no_room_in_a_bunch() {
        assert_eq!(size_of::<Bed>(), size_of::<Box<[u8]>>());
    }
}
