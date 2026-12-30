//! The partitions as a Merkle tree over their pages last saw them, to
//! tell which pages changed since.

use std::collections::BTreeMap;

use crate::id::Vgp;
use crate::partitions::memory::{PAGE, SharedMemory};

/// The partitions as a tree over them last saw them: a copy of each
/// one's memory, which shares the pages of the graph it was taken from,
/// to tell the pages that changed since.
#[derive(Debug, Clone, Default)]
pub(crate) struct Seen(BTreeMap<Vgp, SharedMemory>);

impl Seen {
    /// How many pages `now` has, partition `vgp` as it is now, and `None`
    /// for `None`, once `page` has had each of its pages, by number, that may
    /// differ from what this saw: every page that is not the same page in
    /// both, as [`SharedMemory::shares`] tells. A page this does not name is
    /// the same in both, or past the count.
    pub(crate) fn changes(
        &self,
        vgp: Vgp,
        now: Option<&SharedMemory>,
        mut page: impl FnMut(u32, &[u8; PAGE]),
    ) -> Option<u32> {
        let now = now?;
        let empty = SharedMemory::default();
        let then = self.0.get(&vgp).unwrap_or(&empty);
        let count = u32::try_from(now.pages()).ok()?;
        for (number, index) in (0..count).zip(0..now.pages()) {
            if let Some(bytes) = now.page(index).filter(|_| !now.shares(then, index)) {
                page(number, bytes);
            }
        }
        Some(count)
    }

    /// Sees partition `vgp` as `now`, or not at all for `None`.
    pub(crate) fn catch_up(&mut self, vgp: Vgp, now: Option<&SharedMemory>) {
        match now {
            Some(memory) => drop(self.0.insert(vgp, memory.clone())),
            None => drop(self.0.remove(&vgp)),
        }
    }

    /// Sees none any more but the partitions that `keep` holds of.
    pub(crate) fn retain(&mut self, keep: impl Fn(Vgp) -> bool) {
        self.0.retain(|vgp, _| keep(*vgp));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::Change;
    use crate::partitions::Partitions;

    fn add(partitions: &mut Partitions, vgp: u32) {
        let _applied = partitions
            .apply(&Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: Vec::new(),
            })
            .unwrap();
    }

    /// The count `seen` tells of `vgp` in `now`, and the pages it names.
    fn changes(seen: &Seen, now: &Partitions, vgp: u32) -> (Option<u32>, Vec<u32>) {
        let mut pages = Vec::new();
        let count = seen.changes(Vgp::new(vgp), now.memory(Vgp::new(vgp)), |page, _| {
            pages.push(page);
        });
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
        seen.catch_up(Vgp::new(3), graph.memory(Vgp::new(3)));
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
        seen.catch_up(Vgp::new(5), graph.memory(Vgp::new(5)));
        let _released = graph.release(Vgp::new(5)).unwrap();
        assert_eq!(changes(&seen, &graph, 5), (None, Vec::new()), "gone");
        seen.catch_up(Vgp::new(5), graph.memory(Vgp::new(5)));
        assert!(!seen.0.contains_key(&Vgp::new(5)), "let go too");
    }

    #[test]
    fn a_partition_no_longer_seen_is_new_when_it_comes_again() {
        let mut graph = Partitions::default();
        let mut seen = Seen::default();
        for vgp in [5, 6] {
            add(&mut graph, vgp);
            seen.catch_up(Vgp::new(vgp), graph.memory(Vgp::new(vgp)));
        }
        seen.retain(|vgp| vgp == Vgp::new(6));
        assert!(!changes(&seen, &graph, 5).1.is_empty(), "all of it");
        assert!(changes(&seen, &graph, 6).1.is_empty(), "none of it");
    }
}
