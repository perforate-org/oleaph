//! Nodes kept decoded, so that changing the tree a key at a time does not
//! decode the same branches and leaves again for every key.
//!
//! The tree writes every node through [`Nodes`], which keeps what it
//! wrote, and forgets a page the tree frees; so a node kept is always
//! what its page holds.

use std::collections::HashMap;

use oleaph_pages::PageId;

use crate::node::Node;

/// How many nodes stay decoded: some 4 KiB of pages each, and about as
/// much again decoded.
const KEPT: usize = 2048;

/// Decoded nodes by page, each with when it was last kept.
#[derive(Debug, Default)]
pub(crate) struct Nodes {
    kept: HashMap<PageId, Kept>,
    /// How many times a node was kept: the stamp of the next.
    clock: u64,
}

/// A node kept, and when.
#[derive(Debug)]
struct Kept {
    node: Node,
    stamp: u64,
}

impl Nodes {
    /// The node on page `id`, if it is kept.
    pub(crate) fn get(&self, id: PageId) -> Option<&Node> {
        self.kept.get(&id).map(|kept| &kept.node)
    }

    /// Takes the node on page `id` out, to change it and keep it again.
    pub(crate) fn take(&mut self, id: PageId) -> Option<Node> {
        self.kept.remove(&id).map(|kept| kept.node)
    }

    /// Keeps `node` as page `id`'s, which holds it now. When too many are
    /// kept, the half kept longest ago go: the root and the branches a
    /// tree passes through on every change stay.
    pub(crate) fn keep(&mut self, id: PageId, node: Node) {
        if self.kept.len() >= KEPT && !self.kept.contains_key(&id) {
            self.shed();
        }
        let stamp = self.clock;
        self.clock = self.clock.saturating_add(1);
        drop(self.kept.insert(id, Kept { node, stamp }));
    }

    /// Forgets page `id`, which no longer holds a node.
    pub(crate) fn forget(&mut self, id: PageId) {
        drop(self.kept.remove(&id));
    }

    /// Drops the half of the nodes kept longest ago.
    fn shed(&mut self) {
        let mut stamps: Vec<u64> = self.kept.values().map(|kept| kept.stamp).collect();
        stamps.sort_unstable();
        if let Some(&oldest_kept) = stamps.get(stamps.len() >> 1) {
            self.kept.retain(|_, kept| kept.stamp >= oldest_kept);
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_pages::PageId;

    use super::{KEPT, Nodes};
    use crate::node::Node;

    #[test]
    fn a_node_kept_is_there_until_taken_forgotten_or_crowded_out() {
        let mut nodes = Nodes::default();
        let page = PageId::new;
        nodes.keep(page(1), Node::empty());
        assert_eq!(nodes.get(page(1)), Some(&Node::empty()));
        assert_eq!(nodes.take(page(1)), Some(Node::empty()), "taken");
        assert_eq!(nodes.get(page(1)), None, "taken out");
        nodes.keep(page(1), Node::empty());
        nodes.forget(page(1));
        assert_eq!(nodes.get(page(1)), None, "forgotten");
        let kept = u64::try_from(KEPT).unwrap();
        for id in 1..=kept {
            nodes.keep(page(id), Node::empty());
        }
        nodes.keep(page(1), Node::empty());
        assert_eq!(nodes.kept.len(), KEPT, "kept again in its place");
        nodes.keep(page(0), Node::empty());
        assert_eq!(
            nodes.kept.len(),
            (KEPT >> 1) + 1,
            "the older half crowded out"
        );
        assert!(nodes.get(page(0)).is_some(), "the newest stays");
        assert!(nodes.get(page(1)).is_some(), "one kept again lately stays");
        assert!(nodes.get(page(2)).is_none(), "one kept long ago goes");
        assert!(nodes.get(page(kept)).is_some(), "one kept lately stays");
    }
}
