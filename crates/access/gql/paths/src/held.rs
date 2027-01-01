//! How much a search holds.

/// As many entries as a map in order makes room for at once.
const LEAF: usize = 11;

/// How much a search holds of what it came to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    vertices: usize,
    bytes: usize,
}

impl Held {
    pub(super) const fn new(vertices: usize, bytes: usize) -> Self {
        Self { vertices, bytes }
    }

    /// How many vertices, each as often as the search tells its places there
    /// apart. In a search for what costs the least, the edges that it knows and the
    /// ways that it found are among them.
    #[must_use]
    pub const fn vertices(self) -> usize {
        self.vertices
    }

    /// How many bytes these take, and the edges that they were reached by.
    #[must_use]
    pub const fn bytes(self) -> usize {
        self.bytes
    }

    /// This and `more`.
    #[must_use]
    pub const fn and(self, more: Self) -> Self {
        Self {
            vertices: self.vertices.saturating_add(more.vertices),
            bytes: self.bytes.saturating_add(more.bytes),
        }
    }

    /// This without `less`, which was part of it.
    #[must_use]
    pub const fn without(self, less: Self) -> Self {
        Self {
            vertices: self.vertices.saturating_sub(less.vertices),
            bytes: self.bytes.saturating_sub(less.bytes),
        }
    }
}

/// What a map in order of `many` entries of a type takes.
pub(super) const fn bytes_in_order<T>(many: usize) -> usize {
    match many {
        0 => 0,
        1..=LEAF => bytes_of::<T>(LEAF),
        _ => bytes_of::<T>(many),
    }
}

/// What `many` values of a type take.
pub(super) const fn bytes_of<T>(many: usize) -> usize {
    many.saturating_mul(size_of::<T>())
}
