//! The nodes that stand for vertices of other graphs, by the vertex.
//!
//! Where neighbors do not lie together, a graph has more ghosts than vertices:
//! an edge out of a shard has one at its end, so what each takes is kept
//! small. Which vertex a node stands for is known by the node already
//! ([`Dense`]), so only the nodes are kept here, 4 bytes each and one that
//! tells most others apart, by a hash of the vertex.
//!
//! They lie in tables of a few hundred, which copies share until one of them
//! changes one. As more come, one table after another is halved, in turn
//! (linear hashing: Litwin, 1980), so that no change moves more than a
//! table's nodes, however many there are.

use std::hash::BuildHasher as _;
use std::sync::Arc;

use hashbrown::{DefaultHashBuilder, HashTable};
use lara_graph::NodeId;

use crate::id::{GlobalVertexId, number};
use crate::partitions::memory::Aside;
use crate::partitions::tract::dense::Dense;

/// How many tables a page has.
const EACH: usize = 1 << 8;

/// How many nodes a table has when all have as many: those halved have fewer,
/// and those not halved yet up to twice as many.
const FULL: usize = 200;

/// Some of the nodes.
type Table = HashTable<NodeId>;

/// Tables one after another, which copies share.
#[derive(Debug, Clone, Default)]
struct Page(Vec<Arc<Table>>);

/// The nodes that stand for vertices, by the vertex.
///
/// It is told which vertex a node stands for each time: one it holds must
/// still stand for the vertex it did when it came.
#[derive(Debug, Clone, Default)]
pub(super) struct Ghosts {
    /// The tables, all pages but the last full. There is none until a node
    /// comes.
    pages: Aside<Arc<Page>>,
    /// How many tables there are.
    tables: usize,
    /// How many nodes there are.
    count: usize,
    hasher: DefaultHashBuilder,
}

/// The one of `tables` tables that what has `hash` is in.
fn table_of(hash: u64, tables: usize) -> usize {
    // A table goes by the lowest bits of a hash, and by the highest.
    let hash = usize::try_from(hash >> u32::BITS).unwrap_or(usize::MAX);
    let round = tables.next_power_of_two();
    let at = hash.rem_euclid(round);
    // Not halved yet in this round.
    if at < tables {
        at
    } else {
        at.saturating_sub(round.div_euclid(2))
    }
}

/// The page of table `at`, and its place there.
const fn place(at: usize) -> (usize, usize) {
    (at.div_euclid(EACH), at.rem_euclid(EACH))
}

/// The hash of what `node` stands for, as `vertices` say.
fn hash_of(hasher: &DefaultHashBuilder, node: NodeId, vertices: &Dense<GlobalVertexId>) -> u64 {
    let vertex = vertices.get(number(node));
    vertex.map_or(0, |vertex| hasher.hash_one(vertex.to_bits()))
}

/// A table of `nodes`, each with its hash.
fn table(nodes: Vec<(u64, NodeId)>) -> Table {
    let mut table = Table::with_capacity(nodes.len());
    for (hash, node) in nodes {
        // There is room for each, so none is asked for its hash again.
        let _it = table.insert_unique(hash, node, |_| 0);
    }
    table
}

impl Ghosts {
    fn hash(&self, vertex: GlobalVertexId) -> u64 {
        self.hasher.hash_one(vertex.to_bits())
    }

    /// The table `at`, to change.
    fn table_mut(&mut self, at: usize) -> Option<&mut Table> {
        let (page, within) = place(at);
        let table = Arc::make_mut(self.pages.get_mut(page)?).0.get_mut(within)?;
        Some(Arc::make_mut(table))
    }

    /// The node that stands for `vertex`, where each stands for what
    /// `vertices` say.
    pub(super) fn get(
        &self,
        vertex: GlobalVertexId,
        vertices: &Dense<GlobalVertexId>,
    ) -> Option<NodeId> {
        let hash = self.hash(vertex);
        let (page, within) = place(table_of(hash, self.tables));
        let table = self.pages.get(page)?.0.get(within)?;
        let is_it = |node: &NodeId| vertices.get(number(*node)) == Some(vertex);
        table.find(hash, is_it).copied()
    }

    /// Has `node` stand for `vertex`, which none does, and which `vertices` say
    /// already.
    pub(super) fn insert(
        &mut self,
        vertex: GlobalVertexId,
        node: NodeId,
        vertices: &Dense<GlobalVertexId>,
    ) {
        if self.count >= self.tables.saturating_mul(FULL) {
            self.halve(vertices);
        }
        let hash = self.hash(vertex);
        let hasher = self.hasher.clone();
        if let Some(table) = self.table_mut(table_of(hash, self.tables)) {
            let _it = table.insert_unique(hash, node, |held| hash_of(&hasher, *held, vertices));
            self.count = self.count.saturating_add(1);
        }
    }

    /// Takes the node that stands for `vertex` away, which `vertices` still
    /// say.
    pub(super) fn remove(
        &mut self,
        vertex: GlobalVertexId,
        vertices: &Dense<GlobalVertexId>,
    ) -> Option<NodeId> {
        let node = self.get(vertex, vertices)?;
        let hash = self.hash(vertex);
        let table = self.table_mut(table_of(hash, self.tables))?;
        let found = table.find_entry(hash, |held| *held == node).ok()?;
        let (gone, _) = found.remove();
        self.count = self.count.saturating_sub(1);
        Some(gone)
    }

    /// Adds a table, with about half the nodes of the one whose turn it is.
    fn halve(&mut self, vertices: &Dense<GlobalVertexId>) {
        let added = self.tables;
        self.tables = added.saturating_add(1);
        let round = self.tables.next_power_of_two().div_euclid(2);
        let halved = added.saturating_sub(round);
        let whole = self.table_mut(halved).map(std::mem::take);
        let nodes = whole.unwrap_or_default();
        let hashed = nodes
            .into_iter()
            .map(|node| (hash_of(&self.hasher, node, vertices), node));
        let (stay, go): (Vec<_>, Vec<_>) =
            hashed.partition(|(hash, _)| table_of(*hash, self.tables) != added);
        if let Some(rest) = self.table_mut(halved) {
            *rest = table(stay);
        }
        let (page, _) = place(added);
        if self.pages.len() <= page {
            self.pages.push(Arc::default());
        }
        if let Some(last) = self.pages.last_mut() {
            Arc::make_mut(last).0.push(Arc::new(table(go)));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::collections::btree_map::Entry;

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::id::Vgp;

    fn vertex(id: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(id % 7), NodeId::new(id))
    }

    /// Ghosts, and what their nodes stand for.
    #[derive(Debug, Clone, Default)]
    struct Both {
        ghosts: Ghosts,
        vertices: Dense<GlobalVertexId>,
    }

    impl Both {
        fn insert(&mut self, id: u32, node: u32) {
            self.vertices.insert(node, vertex(id));
            let node = NodeId::new(node);
            self.ghosts.insert(vertex(id), node, &self.vertices);
        }

        fn get(&self, id: u32) -> Option<u32> {
            self.ghosts.get(vertex(id), &self.vertices).map(number)
        }

        fn remove(&mut self, id: u32) -> Option<u32> {
            let node = self.ghosts.remove(vertex(id), &self.vertices)?;
            self.vertices.remove(number(node));
            Some(number(node))
        }

        /// How many nodes each table has.
        fn tables(&self) -> Vec<usize> {
            let tables = self.ghosts.pages.iter().flat_map(|page| page.0.iter());
            tables.map(|table| table.len()).collect()
        }
    }

    /// A page of them, and half a page.
    const TABLES: usize = EACH + 128;

    #[test]
    fn a_table_is_halved_before_it_is_large() {
        let mut both = Both::default();
        let many = u32::try_from(FULL * TABLES).unwrap();
        for id in 0..many {
            both.insert(id, id);
        }
        let tables = both.tables();
        assert_eq!(tables.len(), TABLES);
        assert_eq!(both.ghosts.pages.len(), 2, "the tables of a page");
        let most = tables.iter().max().unwrap();
        // Those not halved yet have twice as many as the others, more or less.
        assert!(*most < FULL * 2, "{most} in one of {tables:?}");
        let halved = tables[0] + tables[EACH];
        let whole = tables[EACH - 1];
        assert!(halved.abs_diff(whole) * 2 < whole, "{halved} and {whole}");
        for id in 0..many {
            assert_eq!(both.get(id), Some(id));
        }
        assert_eq!(both.get(many), None);
    }

    #[test]
    fn none_that_went_makes_room_for_more_than_there_are() {
        let mut both = Both::default();
        for id in 0..u32::try_from(FULL * 4).unwrap() {
            both.insert(id, 0);
            assert_eq!(both.remove(id), Some(0));
        }
        assert_eq!(both.tables(), [0]);
    }

    proptest! {
        #[test]
        fn it_holds_what_a_map_does(
            changes in vec((0..900_u32, any::<bool>()), 0..3_000),
            at in 0..3_000_u32,
        ) {
            let mut both = Both::default();
            let mut model = BTreeMap::new();
            let mut before = (both.clone(), model.clone());
            for (turn, (id, comes)) in (0_u32..).zip(changes) {
                if turn == at {
                    before = (both.clone(), model.clone());
                }
                if !comes {
                    prop_assert_eq!(both.remove(id), model.remove(&id));
                } else if let Entry::Vacant(none) = model.entry(id) {
                    // Another node than it had, if it had one.
                    both.insert(id, turn);
                    let _node = none.insert(turn);
                }
            }
            for (held, said) in [(both, model), before] {
                prop_assert_eq!(held.tables().iter().sum::<usize>(), said.len());
                for id in 0..900 {
                    prop_assert_eq!(held.get(id), said.get(&id).copied());
                }
            }
        }
    }
}
