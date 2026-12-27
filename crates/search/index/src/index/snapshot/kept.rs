//! Some documents of a snapshot.

use crate::index::docids::Docids;

/// Documents of the parts of a snapshot, each by the part's place and the
/// docid of its first passage.
#[derive(Debug, Clone)]
pub(super) struct Kept {
    parts: Vec<Docids>,
    len: u64,
}

/// Where a document is.
pub(super) type Place = (usize, u32);

impl Kept {
    /// Those in `parts`, a set of docids for each part.
    pub(super) fn new(parts: Vec<Docids>) -> Self {
        let len = parts.iter().map(Docids::len).sum();
        Self { parts, len }
    }

    /// How many there are.
    pub(super) const fn len(&self) -> u64 {
        self.len
    }

    /// Those of each part, by docid.
    pub(super) fn parts(&self) -> impl Iterator<Item = &Docids> {
        self.parts.iter()
    }

    fn contains(&self, (part, docid): Place) -> bool {
        self.parts
            .get(part)
            .is_some_and(|docids| docids.contains(docid))
    }

    pub(super) fn insert(&mut self, (part, docid): Place) {
        if !self.contains((part, docid))
            && let Some(docids) = self.parts.get_mut(part)
        {
            docids.insert(docid);
            self.len = self.len.saturating_add(1);
        }
    }

    /// Takes the document at `place` out; whether it was there.
    pub(super) fn take(&mut self, (part, docid): Place) -> bool {
        let is_here = self.contains((part, docid));
        if is_here && let Some(docids) = self.parts.get_mut(part) {
            docids.remove(docid);
            self.len = self.len.saturating_sub(1);
        }
        is_here
    }

    /// `places` alone, in sets as large as these.
    pub(super) fn only(&self, places: &[Place]) -> Self {
        let none = self.parts.iter().map(Docids::emptied).collect();
        let mut only = Self {
            parts: none,
            len: 0,
        };
        for &place in places {
            only.insert(place);
        }
        only
    }

    /// The first `most` of each part, which its documents' keys order.
    pub(super) fn first(&self, most: usize) -> impl Iterator<Item = Place> {
        let parts = self.parts.iter().enumerate();
        parts.flat_map(move |(part, docids)| {
            docids.iter().take(most).map(move |docid| (part, docid))
        })
    }
}
