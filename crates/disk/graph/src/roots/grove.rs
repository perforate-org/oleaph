//! A tree over the pages of each of some memories, as they change.

use std::collections::BTreeMap;

use oleaph_crypto::merkle::{Dense, Digest};

use crate::partitions::memory::SharedMemory;
use crate::partitions::sheet::Sheet;
use crate::roots::seen::Seen;

/// A [`Dense`] tree over the pages of each of some memories, a leaf a
/// page's number and bytes.
#[derive(Debug, Clone, Default)]
pub(super) struct Grove {
    /// The memories as the trees last saw them.
    seen: Seen,
    trees: BTreeMap<Sheet, Dense>,
}

impl Grove {
    /// Makes the tree of `sheet` that over `pages`, or none for none, hashing
    /// those alone that changed since: its root.
    pub(super) fn update(&mut self, sheet: Sheet, pages: Option<&SharedMemory>) -> Option<Digest> {
        let mut leaves = Vec::new();
        let count = self.seen.changes(sheet, pages, |page, bytes| {
            leaves.push((page, Dense::leaf(page, bytes)));
        });
        self.seen.catch_up(sheet, pages);
        let Some(count) = count else {
            let _gone = self.trees.remove(&sheet);
            return None;
        };
        let tree = self.trees.entry(sheet).or_default();
        tree.update(count, leaves);
        Some(tree.root())
    }

    /// Has the tree of `from` be that of `to`, which was cut from it.
    pub(super) fn rename(&mut self, from: Sheet, to: Sheet) {
        self.seen.rename(from, to);
        if let Some(tree) = self.trees.remove(&from) {
            let _none = self.trees.insert(to, tree);
        }
    }

    /// The memory whose tree is the nearest to one of `memory`: of those that
    /// `gone` holds of, the one that shares the most pages with it.
    pub(super) fn nearest(
        &self,
        memory: &SharedMemory,
        gone: impl Fn(Sheet) -> bool,
    ) -> Option<Sheet> {
        self.seen.nearest(memory, gone)
    }

    /// Lets go of every tree but those of memories that `keep` holds of.
    pub(super) fn retain(&mut self, keep: impl Fn(Sheet) -> bool) {
        self.seen.retain(&keep);
        self.trees.retain(|sheet, _| keep(*sheet));
    }

    /// The tree of `sheet`.
    pub(super) fn get(&self, sheet: Sheet) -> Option<&Dense> {
        self.trees.get(&sheet)
    }

    /// Each tree, with its memory, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Sheet, &Dense)> {
        self.trees.iter().map(|(sheet, tree)| (*sheet, tree))
    }
}

#[cfg(test)]
mod tests {
    use super::{Dense, Grove};
    use crate::change::Change;
    use crate::id::{Tract, Vgp};
    use crate::partitions::Partitions;
    use crate::partitions::sheet::{Layer, Sheet};

    #[test]
    fn a_tree_goes_on_as_that_of_what_was_cut_from_it() {
        let mut graph = Partitions::default();
        let (vgp, labels) = (Vgp::new(3), Vec::new());
        let _added = graph.apply(&Change::AddNode { vgp, labels }).unwrap();
        let own = |of| Sheet::new(Tract::of(Vgp::new(of)), Layer::Own);
        let memory = graph.memory(graph.sheets().next().unwrap().0);
        let mut grove = Grove::default();
        let root = grove.update(own(3), memory);
        let memory = memory.unwrap();
        assert_eq!(grove.nearest(memory, |_| true), Some(own(3)));
        assert_eq!(grove.nearest(memory, |_| false), None);
        grove.rename(own(3), own(4));
        assert!(grove.get(own(3)).is_none(), "no longer that");
        assert_eq!(grove.get(own(4)).map(Dense::root), root);
        assert_eq!(grove.nearest(memory, |_| true), Some(own(4)));
    }
}
