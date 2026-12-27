//! The partitions as a Merkle tree over their pages last saw them, to
//! tell which pages changed since.

use std::collections::BTreeMap;

use lara_graph::low_level::LowLevel;

use crate::id::Vgp;
use crate::partitions::Partitions;
use crate::partitions::memory::{PAGE, SharedMemory};

/// The partitions as a tree over them last saw them: a copy of each
/// one's memory, which shares the pages of the graph it was taken from,
/// to tell the pages that changed since.
#[derive(Debug, Clone, Default)]
pub(crate) struct Seen(BTreeMap<Vgp, SharedMemory>);

impl Seen {
    /// How many pages partition `vgp` has in `now`, `None` when `now`
    /// does not hold it, once `page` has had each of its pages, by
    /// number, that may differ from what this saw: every page that is not
    /// the same page in both, as [`SharedMemory::shares`] tells. A page
    /// this does not name is the same in both, or past the count.
    pub(crate) fn changes(
        &self,
        now: &Partitions,
        vgp: Vgp,
        mut page: impl FnMut(u32, &[u8; PAGE]),
    ) -> Option<u32> {
        let current = memory(now, vgp)?;
        let empty = SharedMemory::default();
        let then = self.0.get(&vgp).unwrap_or(&empty);
        let count = u32::try_from(current.pages()).ok()?;
        for (number, index) in (0..count).zip(0..current.pages()) {
            if let Some(bytes) = current.page(index).filter(|_| !current.shares(then, index)) {
                page(number, bytes);
            }
        }
        Some(count)
    }

    /// Sees partition `vgp` as `now` holds it, or not at all when `now`
    /// does not hold it.
    pub(crate) fn catch_up(&mut self, now: &Partitions, vgp: Vgp) {
        match memory(now, vgp) {
            Some(memory) => drop(self.0.insert(vgp, memory.clone())),
            None => drop(self.0.remove(&vgp)),
        }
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

    /// The count `seen` tells of `vgp` in `now`, and the pages it names.
    fn changes(seen: &Seen, now: &Partitions, vgp: u16) -> (Option<u32>, Vec<u32>) {
        let mut pages = Vec::new();
        let count = seen.changes(now, Vgp::new(vgp), |page, _| pages.push(page));
        (count, pages)
    }

    #[test]
    fn a_copy_caught_up_names_no_page_and_a_write_names_its_pages() {
        let mut graph = Partitions::default();
        add(&mut graph, 3);
        let (count, all) = changes(&Seen::default(), &graph, 3);
        assert_eq!(
            count.and_then(|count| usize::try_from(count).ok()),
            Some(all.len()),
            "every page is new to none"
        );

        let mut seen = Seen::default();
        seen.catch_up(&graph, Vgp::new(3));
        assert_eq!(changes(&seen, &graph, 3), (count, Vec::new()), "caught up");
        add(&mut graph, 3);
        let (_, changed) = changes(&seen, &graph, 3);
        assert!(!changed.is_empty(), "a node added");
        assert!(
            changed.len() < all.len(),
            "only the pages it wrote: {changed:?}"
        );
        assert_eq!(
            changes(&seen, &graph, 4),
            (None, Vec::new()),
            "a partition not held"
        );
    }

    #[test]
    fn a_partition_let_go_has_no_count() {
        let mut graph = Partitions::default();
        add(&mut graph, 5);
        let mut seen = Seen::default();
        seen.catch_up(&graph, Vgp::new(5));
        let _released = graph.release(Vgp::new(5)).unwrap();
        assert_eq!(changes(&seen, &graph, 5), (None, Vec::new()), "gone");
        seen.catch_up(&graph, Vgp::new(5));
        assert!(!seen.0.contains_key(&Vgp::new(5)), "let go too");
    }
}
