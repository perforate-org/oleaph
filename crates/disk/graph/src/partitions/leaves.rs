//! The partitions as the leaves of a Merkle tree: for each partition, how
//! many pages it has and each page's bytes, so a tree over the leaves
//! names every byte of the graph.

use lara_graph::low_level::LowLevel;

use crate::id::Vgp;
use crate::memory::{PAGE, SharedMemory};
use crate::partitions::Partitions;
use crate::partitions::chunks::Assembly;

/// A leaf of a tree over the partitions, as it is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Leaf<'a> {
    /// How many pages partition `vgp` has; `None` when it is not held.
    Pages {
        /// The partition.
        vgp: Vgp,
        /// Its pages.
        count: Option<u32>,
    },
    /// Page `page` of partition `vgp`; `None` when it has no such page.
    Page {
        /// The partition.
        vgp: Vgp,
        /// The page's number.
        page: u32,
        /// Its bytes.
        bytes: Option<&'a [u8; PAGE]>,
    },
}

impl Leaf<'_> {
    /// What names the leaf among the graph's: the partition, big-endian,
    /// then the page's number, big-endian, for a page. A partition's
    /// pages come after its count, in their order.
    #[must_use]
    pub fn name(&self) -> Vec<u8> {
        match *self {
            Self::Pages { vgp, .. } => vgp.get().to_be_bytes().to_vec(),
            Self::Page { vgp, page, .. } => {
                [&vgp.get().to_be_bytes()[..], &page.to_be_bytes()].concat()
            }
        }
    }

    /// What the leaf holds: the count of pages, little-endian, or the
    /// page's bytes; `None` when the partition or the page is gone.
    #[must_use]
    pub fn content(&self) -> Option<Vec<u8>> {
        match *self {
            Self::Pages { count, .. } => count.map(|count| count.to_le_bytes().to_vec()),
            Self::Page { bytes, .. } => bytes.map(|bytes| bytes.to_vec()),
        }
    }
}

/// The partitions as a tree over them last saw them: a copy, which
/// shares the pages of the graph it was taken from, to tell the leaves
/// that changed since.
#[derive(Debug, Clone, Default)]
pub struct Seen(Partitions);

impl Seen {
    /// Every leaf of every partition `now` holds.
    pub fn all(now: &Partitions, mut leaf: impl FnMut(Leaf<'_>)) {
        let none = Self::default();
        for vgp in now.held() {
            none.changes(now, vgp, &mut leaf);
        }
    }

    /// The leaves of partition `vgp` in `now` that may differ from what
    /// they were when this saw it: every page that is not the same page
    /// in both, as [`SharedMemory::shares`] tells, and the count of pages
    /// when it changed. A page this does not name is the same in both.
    pub fn changes(&self, now: &Partitions, vgp: Vgp, mut leaf: impl FnMut(Leaf<'_>)) {
        let (current, then) = (memory(now, vgp), memory(&self.0, vgp));
        let count = |memory: Option<&SharedMemory>| {
            memory.map(|memory| u32::try_from(memory.pages()).unwrap_or(u32::MAX))
        };
        let (pages, were) = (count(current), count(then));
        if pages != were {
            leaf(Leaf::Pages { vgp, count: pages });
        }
        let empty = SharedMemory::default();
        let (current, then) = (current.unwrap_or(&empty), then.unwrap_or(&empty));
        for page in 0..pages.max(were).unwrap_or(0) {
            let Ok(index) = usize::try_from(page) else {
                break;
            };
            if !current.shares(then, index) {
                leaf(Leaf::Page {
                    vgp,
                    page,
                    bytes: current.page(index),
                });
            }
        }
    }

    /// Sees partition `vgp` as `now` holds it, or not at all when `now`
    /// does not hold it.
    pub fn catch_up(&mut self, now: &Partitions, vgp: Vgp) {
        match now.held.get(&vgp) {
            Some(partition) => drop(self.0.held.insert(vgp, partition.clone())),
            None => drop(self.0.held.remove(&vgp)),
        }
    }

    /// Sees every partition as `now` holds them.
    #[must_use]
    pub fn of(now: &Partitions) -> Self {
        Self(Partitions {
            held: now.held.clone(),
            incoming: Assembly::default(),
        })
    }
}

/// The memory of `vgp`'s graph in `partitions`, if they hold it.
fn memory(partitions: &Partitions, vgp: Vgp) -> Option<&SharedMemory> {
    partitions
        .graph(vgp)
        .map(|graph| LowLevel::new(graph).memory())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::Change;

    fn add(partitions: &mut Partitions, vgp: u16) {
        let _applied = partitions
            .apply(&Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: Vec::new(),
            })
            .unwrap();
    }

    /// The leaves as owned values, to compare.
    fn listed(walk: impl FnOnce(&mut dyn FnMut(Leaf<'_>))) -> Vec<(u16, Option<u32>, Vec<u8>)> {
        let mut leaves = Vec::new();
        walk(&mut |leaf| {
            leaves.push(match leaf {
                Leaf::Pages { vgp, count } => (
                    vgp.get(),
                    None,
                    count.map_or_else(Vec::new, |count| count.to_le_bytes().to_vec()),
                ),
                Leaf::Page { vgp, page, bytes } => (
                    vgp.get(),
                    Some(page),
                    bytes.map_or_else(Vec::new, |bytes| bytes.to_vec()),
                ),
            });
        });
        leaves
    }

    #[test]
    fn a_copy_caught_up_names_no_leaf_and_a_write_names_its_pages() {
        let mut graph = Partitions::default();
        add(&mut graph, 3);
        let all = listed(|leaf| Seen::all(&graph, leaf));
        assert!(all.len() > 1, "a count and pages: {}", all.len());
        let fresh = listed(|leaf| Seen::default().changes(&graph, Vgp::new(3), leaf));
        assert_eq!(all, fresh, "all of a partition is new to none");

        let mut seen = Seen::default();
        seen.catch_up(&graph, Vgp::new(3));
        assert!(
            listed(|leaf| seen.changes(&graph, Vgp::new(3), leaf)).is_empty(),
            "caught up"
        );
        add(&mut graph, 3);
        let changed = listed(|leaf| seen.changes(&graph, Vgp::new(3), leaf));
        assert!(!changed.is_empty(), "a node added");
        assert!(
            changed.len() < all.len(),
            "only the pages it wrote: {changed:?}"
        );
        assert!(
            listed(|leaf| seen.changes(&graph, Vgp::new(4), leaf)).is_empty(),
            "another partition"
        );
    }

    #[test]
    fn a_partition_let_go_names_its_count_and_pages_gone() {
        let mut graph = Partitions::default();
        add(&mut graph, 5);
        let mut seen = Seen::of(&graph);
        let _released = graph.release(Vgp::new(5)).unwrap();
        let gone = listed(|leaf| seen.changes(&graph, Vgp::new(5), leaf));
        let pages = memory(&seen.0, Vgp::new(5)).unwrap().pages();
        assert_eq!(gone.len(), pages + 1, "the count and every page");
        assert!(
            gone.iter().all(|(_, _, bytes)| bytes.is_empty()),
            "all gone"
        );
        seen.catch_up(&graph, Vgp::new(5));
        assert!(seen.0.graph(Vgp::new(5)).is_none(), "let go too");
    }
}
