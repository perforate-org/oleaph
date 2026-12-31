//! The trees of the shards that a split makes, which go along with their keys.
//!
//! A key's leaf holds nothing of the shard it is in. So the tree over the keys
//! that go is a part of the one there was, and the new shard need not hash its
//! keys again before it starts.

use std::collections::BTreeSet;
use std::sync::Arc;

use oleaph_crypto::merkle::Tree;
use oleaph_graph::{Roots as GraphRoots, Vgp};
use oleaph_shard::FieldedShard;
use oleaph_storage::{End, Fielded, PagedError, Span};

use super::cuts::Cuts;
use super::key_label;
use super::known::{Known, write_in};

/// The tree of all the keys that went as a shard split: those of one new
/// shard, or of several that one listing records.
#[derive(Debug, Clone)]
pub(crate) struct Offshoot {
    /// That of the keys as it was before the height that split the shard.
    tree: Tree,
    /// Those of the whole graph as they were then.
    graph: GraphRoots,
    /// The keys that changed since, in order.
    changed: Vec<(Vec<u8>, Known)>,
    /// The partitions of the graph that did.
    partitions: BTreeSet<Vgp>,
    /// Where the last checkpoint cut the tree of the keys.
    cuts: Cuts,
}

impl Offshoot {
    /// `trees`, that of the keys that went, and those of the whole graph, as
    /// they were before `changed` and `partitions` changed. The last checkpoint
    /// cut the tree at `cuts`.
    pub(super) fn new(
        (trees, cuts): ((Tree, GraphRoots), Cuts),
        changed: Vec<(Vec<u8>, Known)>,
        partitions: BTreeSet<Vgp>,
    ) -> Self {
        let (tree, graph) = trees;
        Self {
            tree,
            graph,
            changed,
            partitions,
            cuts,
        }
    }

    /// The trees of `state`, a shard the split made: each shard takes its own
    /// out once.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn sapling(&mut self, state: &FieldedShard) -> Result<Sapling, PagedError> {
        let (kv, shard) = (state.kv(), state.shard());
        let all = Fielded::labels();
        // Another that went as well has none of the keys between its first and
        // its last.
        let last = shard.keys().iter().last();
        let end = match last.as_ref().map(Span::end) {
            Some(End::Before(key)) => Some(key_label(key)),
            Some(End::Unbounded | _) | None => all.end().map(<[u8]>::to_vec),
        };
        let mut tree = self
            .tree
            .split_off(&key_label(shard.start()), end.as_deref());
        let mut written = Vec::new();
        let changed = self.changed.iter();
        for (key, known) in changed.filter(|(key, _)| shard.keys().contains(key)) {
            let digest = match known {
                Known::Digest(digest) => Some(*digest),
                Known::Gone => None,
                Known::Unread => kv.versions(key)?.map(|versions| versions.digest()),
            };
            written.push((key_label(key), digest));
        }
        write_in(&mut tree, &written, kv.fields())?;
        let mut graph = self.graph.clone();
        graph.update(state.graph(), self.partitions.iter().copied());
        Ok(Sapling(Some(Arc::new((tree, graph, self.cuts.apart())))))
    }
}

/// The trees over the keys and the graph of a new shard, if they went along
/// with them.
///
/// All that have the shard have the same, or can grow it: so one is as good as
/// another, or none.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sapling(Option<Arc<Trees>>);

/// The tree over the keys and those over the graph, and where the last
/// checkpoint cut the first.
type Trees = (Tree, GraphRoots, Cuts);

impl Sapling {
    /// The trees, and where the first was cut.
    pub(super) fn into_trees(self) -> Option<Trees> {
        self.0.map(Arc::unwrap_or_clone)
    }
}

impl PartialEq for Sapling {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Sapling {}
