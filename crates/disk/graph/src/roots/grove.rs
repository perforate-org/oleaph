//! A tree over the pages of each of some partitions, as they change.

use std::collections::BTreeMap;

use oleaph_crypto::merkle::{Dense, Digest};

use crate::id::Vgp;
use crate::partitions::memory::SharedMemory;
use crate::roots::seen::Seen;

/// A [`Dense`] tree over the pages of each of some partitions, a leaf a
/// page's number and bytes.
#[derive(Debug, Clone, Default)]
pub(super) struct Grove {
    /// The partitions as the trees last saw them.
    seen: Seen,
    trees: BTreeMap<Vgp, Dense>,
}

impl Grove {
    /// Makes the tree of `vgp` that over `pages`, or none for none, hashing
    /// those alone that changed since: its root.
    pub(super) fn update(&mut self, vgp: Vgp, pages: Option<&SharedMemory>) -> Option<Digest> {
        let mut leaves = Vec::new();
        let count = self.seen.changes(vgp, pages, |page, bytes| {
            leaves.push((page, Dense::leaf(page, bytes)));
        });
        self.seen.catch_up(vgp, pages);
        let Some(count) = count else {
            let _gone = self.trees.remove(&vgp);
            return None;
        };
        let tree = self.trees.entry(vgp).or_default();
        tree.update(count, leaves);
        Some(tree.root())
    }

    /// Lets go of every tree but those of partitions that `keep` holds of.
    pub(super) fn retain(&mut self, keep: impl Fn(Vgp) -> bool) {
        self.seen.retain(&keep);
        self.trees.retain(|vgp, _| keep(*vgp));
    }

    /// The tree of `vgp`.
    pub(super) fn get(&self, vgp: Vgp) -> Option<&Dense> {
        self.trees.get(&vgp)
    }

    /// Each tree, with its partition, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Vgp, &Dense)> {
        self.trees.iter().map(|(vgp, tree)| (*vgp, tree))
    }
}
