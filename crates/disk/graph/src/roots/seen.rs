//! The memories of partitions as a Merkle tree over their pages last saw them, to
//! tell which pages changed since.

use std::collections::BTreeMap;

use crate::partitions::memory::{PAGE, SharedMemory};
use crate::partitions::sheet::Sheet;

/// The memories of partitions as a tree over them last saw them: a copy of each
/// one's memory, which shares the pages of the graph it was taken from,
/// to tell the pages that changed since.
#[derive(Debug, Clone, Default)]
pub(crate) struct Seen(BTreeMap<Sheet, SharedMemory>);

impl Seen {
    /// How many pages `now` has, `sheet` as it is now, and `None`
    /// for `None`, once `page` has had each of its pages, by number, that may
    /// differ from what this saw: every page that is not the same page in
    /// both, as [`SharedMemory::shares`] tells. A page this does not name is
    /// the same in both, or past the count.
    pub(crate) fn changes(
        &self,
        sheet: Sheet,
        now: Option<&SharedMemory>,
        mut page: impl FnMut(u32, &[u8; PAGE]),
    ) -> Option<u32> {
        let now = now?;
        let empty = SharedMemory::default();
        let then = self.0.get(&sheet).unwrap_or(&empty);
        let count = u32::try_from(now.pages()).ok()?;
        for index in now.unshared(then) {
            if let (Ok(number), Some(bytes)) = (u32::try_from(index), now.page(index)) {
                page(number, bytes);
            }
        }
        Some(count)
    }

    /// Sees `sheet` as `now`, or not at all for `None`.
    pub(crate) fn catch_up(&mut self, sheet: Sheet, now: Option<&SharedMemory>) {
        match now {
            Some(memory) => drop(self.0.insert(sheet, memory.clone())),
            None => drop(self.0.remove(&sheet)),
        }
    }

    /// Has what it saw as `from` be what it saw as `to`.
    pub(crate) fn rename(&mut self, from: Sheet, to: Sheet) {
        if let Some(memory) = self.0.remove(&from) {
            let _none = self.0.insert(to, memory);
        }
    }

    /// Of those that `gone` holds of, the one that shares the most pages with
    /// `memory`, if any does.
    pub(crate) fn nearest(
        &self,
        memory: &SharedMemory,
        gone: impl Fn(Sheet) -> bool,
    ) -> Option<Sheet> {
        let gone = self.0.iter().filter(|(sheet, _)| gone(**sheet));
        memory.nearest(gone.map(|(sheet, of)| (*sheet, of)))
    }

    /// Sees none any more but the memories that `keep` holds of.
    pub(crate) fn retain(&mut self, keep: impl Fn(Sheet) -> bool) {
        self.0.retain(|sheet, _| keep(*sheet));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::Change;
    use crate::id::{Tract, Vgp};
    use crate::partitions::Partitions;
    use crate::partitions::sheet::Layer;

    /// The graph of partition `vgp`.
    const fn own(vgp: u32) -> Sheet {
        Sheet::new(Tract::of(Vgp::new(vgp)), Layer::Own)
    }

    /// Adds a vertex to partition `vgp`, which goes in a tract of its own.
    fn add(partitions: &mut Partitions, vgp: u32) {
        partitions.cover(Vec::new());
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
        let count = seen.changes(own(vgp), now.memory(own(vgp)), |page, _| {
            pages.push(page);
        });
        (count, pages)
    }

    #[test]
    fn a_copy_caught_up_names_no_page_and_a_write_names_its_pages() {
        let mut graph = Partitions::default();
        // Enough that one more takes no more memory.
        for _ in 0..3 {
            add(&mut graph, 3);
        }
        let (count, all) = changes(&Seen::default(), &graph, 3);
        assert_eq!(
            count.and_then(|count| usize::try_from(count).ok()),
            Some(all.len()),
            "every page is new to none"
        );

        let mut seen = Seen::default();
        seen.catch_up(own(3), graph.memory(own(3)));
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
        seen.catch_up(own(5), graph.memory(own(5)));
        graph.release(&Tract::of(Vgp::new(5)).vgps()).unwrap();
        assert_eq!(changes(&seen, &graph, 5), (None, Vec::new()), "gone");
        seen.catch_up(own(5), graph.memory(own(5)));
        assert!(!seen.0.contains_key(&own(5)), "let go too");
    }

    #[test]
    fn a_partition_no_longer_seen_is_new_when_it_comes_again() {
        let mut graph = Partitions::default();
        let mut seen = Seen::default();
        for vgp in [5, 6] {
            add(&mut graph, vgp);
            seen.catch_up(own(vgp), graph.memory(own(vgp)));
        }
        seen.retain(|sheet| sheet == own(6));
        assert!(!changes(&seen, &graph, 5).1.is_empty(), "all of it");
        assert!(changes(&seen, &graph, 6).1.is_empty(), "none of it");
    }

    #[test]
    fn what_was_cut_is_seen_as_what_it_was_cut_from() {
        let mut graph = Partitions::default();
        for vgp in [5, 6] {
            add(&mut graph, vgp);
        }
        let mut seen = Seen::default();
        for vgp in [5, 6] {
            seen.catch_up(own(vgp), graph.memory(own(vgp)));
        }
        add(&mut graph, 6);
        let six = graph.memory(own(6)).unwrap();
        assert_eq!(seen.nearest(six, |_| true), Some(own(6)), "its own pages");
        assert_eq!(
            seen.nearest(six, |sheet| sheet == own(5)),
            None,
            "shares none"
        );
        seen.rename(own(6), own(7));
        assert!(!seen.0.contains_key(&own(6)), "no longer that");
        assert!(seen.0.contains_key(&own(7)), "but this");
        seen.rename(own(6), own(8));
        assert!(!seen.0.contains_key(&own(8)), "it saw none");
    }
}
