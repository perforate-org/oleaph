//! Drawing a plot anew from the parts of it that a write leaves alone.
//!
//! A key written changes the hashes above it, and no others. So a subtree
//! that no such key belongs in goes in as one part, by the hash it had: as
//! large a one as the last sketch of the plot has, or else a group of its
//! page. Only what is left of a group is drawn leaf by leaf.

use std::iter::Peekable;
use std::ops::Range;

use oleaph_crypto::merkle::{Digest, Drawn, Known, Part, Sketch, Stand};

use crate::FieldError;
use crate::page::Page;

/// A key, with the digest of what it holds, or none for one that holds
/// nothing.
pub(super) type Change<'k> = (&'k [u8], Option<Digest>);

/// Leaves of a page side by side, less some that are gone.
#[derive(Debug, Clone)]
pub(super) struct Kept<'p, 'a> {
    page: &'p Page,
    places: Range<usize>,
    /// The places of those gone, in order.
    gone: &'a [usize],
}

impl<'p, 'a> Kept<'p, 'a> {
    /// The leaves of `page` at `places`, less those at the places `gone`.
    pub(super) const fn new(page: &'p Page, places: Range<usize>, gone: &'a [usize]) -> Self {
        Self { page, places, gone }
    }

    /// Those at `places`, all among its own.
    fn within(&self, places: Range<usize>) -> Self {
        let from = self.gone.partition_point(|gone| *gone < places.start);
        let to = self.gone.partition_point(|gone| *gone < places.end);
        let gone = self.gone.get(from..to).unwrap_or_default();
        Self::new(self.page, places, gone)
    }

    /// Steps over those gone at its start.
    fn skip(&mut self) {
        while let Some((_, after)) = self.gone.split_first().filter(|_| self.is_gone()) {
            self.gone = after;
            self.places.start = self.places.start.saturating_add(1);
        }
    }

    /// Whether its first is gone.
    fn is_gone(&self) -> bool {
        self.gone.first() == Some(&self.places.start)
    }

    /// Steps over its first leaf if that is the one of `key`.
    fn pass(&mut self, key: &[u8]) {
        self.skip();
        let first = self.page.leaf(self.places.start);
        if first.is_some_and(|(of, _)| of == key) {
            self.places.start = self.places.start.saturating_add(1);
        }
    }

    /// Takes the first `count` leaves off, one at least.
    fn take(&mut self, count: usize) -> Option<Self> {
        self.skip();
        let mut end = self.places.start.checked_add(count)?;
        for gone in self.gone {
            if *gone >= end {
                break;
            }
            end = end.checked_add(1)?;
        }
        let taken = self.within(self.places.start..end);
        self.gone = self.gone.get(taken.gone.len()..)?;
        self.places.start = end;
        Some(taken)
    }

    /// The subtree of them all, whose hash is `hash`. Neither the first nor
    /// the last is gone.
    fn stand(&self, hash: Digest) -> Option<Stand<'p>> {
        let (first, _) = self.page.leaf(self.places.start)?;
        let (last, _) = self.page.leaf(self.places.end.checked_sub(1)?)?;
        let leaves = self.places.len().checked_sub(self.gone.len())?;
        Some(Stand::known((first, last), leaves, hash))
    }

    /// What it has of each group of the page, with the hash of the group if
    /// that is all.
    fn groups(&self) -> impl Iterator<Item = (Self, Option<Digest>)> {
        let groups = self.page.groups(self.places.clone());
        groups.map(|(group, hash)| {
            let start = group.start.max(self.places.start);
            let own = self.within(start..group.end.min(self.places.end));
            let is_all = own.places == group && own.gone.is_empty();
            (own, is_all.then_some(hash))
        })
    }

    /// Each of them as a part, and its key.
    fn leaves(&self) -> impl Iterator<Item = (&'p [u8], Drawn<'p>)> {
        let places = self.places.clone().filter(|at| !self.gone.contains(at));
        places.filter_map(|at| {
            let (key, held) = self.page.leaf(at)?;
            let digest = held.digest(self.page.naming());
            Some((key, Drawn::Rest(Stand::leaf(key, digest))))
        })
    }
}

/// The parts of a plot drawn anew, as few as can be found without a hash.
#[derive(Debug)]
pub(super) struct Drawing<'n, W: Iterator<Item = Change<'n>>> {
    /// What is written and still to be drawn, keys in order.
    written: Peekable<W>,
    parts: Vec<Drawn<'n>>,
    /// How many leaves the parts have.
    count: usize,
}

impl<'n, W: Iterator<Item = Change<'n>>> Drawing<'n, W> {
    /// Nothing yet, with `written`, keys in order, to go over all that
    /// comes.
    pub(super) fn new(written: W) -> Self {
        Self {
            written: written.peekable(),
            parts: Vec::with_capacity(32),
            count: 0,
        }
    }

    /// All parts, with the rest of what is written.
    pub(super) fn finish(mut self) -> Vec<Drawn<'n>> {
        self.write(|_| true);
        self.parts
    }

    /// Draws `part` next, and says at which place its leaves start.
    fn push(&mut self, part: Drawn<'n>) -> usize {
        let start = self.count;
        self.count = start.saturating_add(part.leaves());
        self.parts.push(part);
        start
    }

    /// Draws what is written next, as long as `is_next` takes the key.
    fn write(&mut self, is_next: impl Fn(&[u8]) -> bool) {
        while let Some((key, digest)) = self.written.next_if(|(key, _)| is_next(key)) {
            if let Some(digest) = digest {
                let _start = self.push(Drawn::Leaf(key, digest));
            }
        }
    }

    /// Draws `part`, the leaf of `key`, next, and says its place: none when
    /// `key` is written, and that to be drawn instead, before what comes next.
    fn leaf(&mut self, (key, part): (&[u8], Drawn<'n>)) -> Option<usize> {
        self.write(|written| written < key);
        let is_same = |written: &Change<'_>| written.0 == key;
        let is_written = self.written.peek().is_some_and(is_same);
        (!is_written).then(|| self.push(part))
    }

    /// Draws a subtree next, and says at which place its leaves start: none
    /// when a key written belongs in it, and it is still to be drawn.
    fn whole(&mut self, stand: Stand<'n>) -> Option<usize> {
        let (reach, first, last) = (stand.reach(), stand.first(), stand.last());
        self.write(|key| key.cmp(first).is_lt() && !reach.takes(key));
        let is_in = |(key, _): &Change<'_>| *key <= last || reach.takes(key);
        if self.written.peek().is_some_and(is_in) {
            return None;
        }
        Some(self.push(Drawn::Rest(stand)))
    }

    /// Draws each of `leaves` next, as [`Drawing::leaf`] does.
    fn singly<'k>(&mut self, leaves: impl Iterator<Item = (&'k [u8], Drawn<'n>)>) {
        for leaf in leaves {
            let _place = self.leaf(leaf);
        }
    }

    /// Draws `kept` next, by the groups of the page.
    pub(super) fn leaves(&mut self, kept: &Kept<'n, '_>) -> Result<(), FieldError> {
        for (own, hash) in kept.groups() {
            let stand = hash.map(|hash| own.stand(hash).ok_or(FieldError::Note));
            let whole = stand.transpose()?.and_then(|stand| self.whole(stand));
            if whole.is_none() {
                self.singly(own.leaves());
            }
        }
        Ok(())
    }

    /// Draws a part of the last sketch next, and says at which place its
    /// leaves start: none when one of them is written. `kept` is what the
    /// plot has of its page from there on.
    fn part(
        &mut self,
        part: Part<'n>,
        kept: &mut Kept<'n, '_>,
    ) -> Result<Option<usize>, FieldError> {
        match part {
            Part::Leaf(key, digest) => {
                kept.pass(key);
                Ok(self.leaf((key, Drawn::Leaf(key, digest))))
            }
            Part::Rest { leaves, hash } => {
                let own = kept.take(leaves).ok_or(FieldError::Note)?;
                let whole = self.whole(own.stand(hash).ok_or(FieldError::Note)?);
                if whole.is_none() {
                    self.leaves(&own)?;
                }
                Ok(whole)
            }
            _ => Err(FieldError::Note),
        }
    }

    /// Draws all of `sketch`, the last one of a plot that has `kept` of its
    /// page. It says of which runs of leaves that tells the hash.
    pub(super) fn sketch(
        &mut self,
        sketch: &Sketch<'n>,
        kept: &mut Kept<'n, '_>,
    ) -> Result<Vec<Known>, FieldError> {
        let (mut start, mut moved) = (0_usize, Moved::default());
        for part in sketch.parts() {
            let end = start.saturating_add(part.leaves());
            if let Some(now) = self.part(part, kept)? {
                moved.push(start..end, now);
            }
            start = end;
        }
        let known = sketch.shown().into_iter();
        Ok(known.filter_map(|known| moved.run(known)).collect())
    }
}

/// Where leaves went from their places in a row: runs of them, each with
/// the place its first is at now.
#[derive(Debug, Default)]
struct Moved(Vec<(Range<usize>, usize)>);

impl Moved {
    /// `run`, which is after the last, starts at `now`.
    fn push(&mut self, run: Range<usize>, now: usize) {
        if let Some((last, start)) = self.0.last_mut()
            && last.end == run.start
            && start.checked_add(last.len()) == Some(now)
        {
            last.end = run.end;
        } else {
            self.0.push((run, now));
        }
    }

    /// Where `run` is now, if all of it is still side by side.
    fn run(&self, (run, hash): Known) -> Option<Known> {
        let at = self.0.partition_point(|(of, _)| of.end < run.end);
        let (of, now) = self.0.get(at).filter(|(of, _)| of.start <= run.start)?;
        let start = now.checked_add(run.start.checked_sub(of.start)?)?;
        Some((start..start.checked_add(run.len())?, hash))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::merkle::{Digest, Drawn, Sketch};

    use super::{Change, Drawing, Kept, Moved};
    use crate::FieldError;
    use crate::naming::Naming;
    use crate::page::{Held, Leaf, Page, encode};

    const NAMING: Naming = Naming::WHOLE;

    /// A page of 64 keys, in eight groups of eight.
    fn page() -> Page {
        let keys: Vec<[u8; 1]> = (0..128).step_by(2).map(|at| [at]).collect();
        let leaves: Vec<Leaf<'_>> = keys
            .iter()
            .map(|key| (&key[..], Held::Short(key)))
            .collect();
        let (bytes, _) = encode(&leaves, NAMING).unwrap();
        Page::decode(bytes, NAMING).unwrap()
    }

    /// How many leaves each part has.
    fn sizes(parts: &[Drawn<'_>]) -> Vec<usize> {
        parts.iter().map(Drawn::leaves).collect()
    }

    /// `key` with a new content.
    fn new(key: &'static [u8]) -> Change<'static> {
        (key, Some(Digest::of(b"new")))
    }

    #[test]
    fn a_group_that_nothing_is_written_to_stays_whole() {
        let page = page();
        let written: [Change<'_>; 3] = [new(&[2]), new(&[37]), (&[126], None)];
        let mut drawing = Drawing::new(written.into_iter());
        drawing.leaves(&Kept::new(&page, 0..64, &[])).unwrap();
        let sizes = sizes(&drawing.finish());
        let singles = |count| std::iter::repeat_n(1, count);
        let groups = |count| std::iter::repeat_n(8, count);
        let first = singles(8).chain(groups(1));
        let wanted = first.chain(singles(9)).chain(groups(4)).chain(singles(7));
        assert_eq!(sizes, wanted.collect::<Vec<_>>());
    }

    #[test]
    fn a_key_between_two_groups_leaves_both_whole() {
        let page = page();
        let mut drawing = Drawing::new([new(&[0]), new(&[15])].into_iter());
        drawing.leaves(&Kept::new(&page, 0..64, &[])).unwrap();
        let sizes = sizes(&drawing.finish());
        assert_eq!(sizes, [vec![1; 9], vec![8; 7]].concat());
    }

    #[test]
    fn only_groups_with_a_leaf_among_them_are_of_some_places() {
        let page = page();
        let ends = |places| {
            page.groups(places)
                .map(|(run, _)| run.end)
                .collect::<Vec<_>>()
        };
        assert_eq!(ends(0..8), [8]);
        assert_eq!(ends(7..17), [8, 16, 24]);
        assert_eq!(ends(56..64), [64]);
    }

    #[test]
    fn a_group_that_is_not_all_there_is_drawn_leaf_by_leaf() {
        let page = page();
        let mut drawing = Drawing::new(std::iter::empty());
        drawing.leaves(&Kept::new(&page, 4..29, &[9, 10])).unwrap();
        let sizes = sizes(&drawing.finish());
        assert_eq!(
            sizes,
            [vec![1; 4], vec![1; 6], vec![8], vec![1; 5]].concat()
        );
    }

    #[test]
    fn what_a_sketch_has_whole_stays_whole() {
        let page = page();
        let hot: [Change<'_>; 2] = [new(&[0]), new(&[2])];
        let mut drawing = Drawing::new(hot.into_iter());
        drawing.leaves(&Kept::new(&page, 0..64, &[])).unwrap();
        let (sketch, _) = Sketch::draw(&drawing.finish(), Vec::new()).unwrap();
        let of = |written: &[Change<'static>]| {
            let mut again = Drawing::new(written.iter().copied());
            let mut kept = Kept::new(&page, 0..64, &[]);
            let known = again.sketch(&sketch, &mut kept).unwrap();
            (sizes(&again.finish()), known.len())
        };
        assert_eq!(of(&[]), (vec![1, 1, 2, 4, 8, 16, 32], 1));
        // Below the largest: its other groups stay whole.
        let opened = [vec![1, 1, 2, 4, 8, 16, 8], vec![1; 8], vec![8, 8]].concat();
        assert_eq!(of(&[new(&[80])]), (opened, 1));
        // One of those shown before: the hash above both is another.
        assert_eq!(of(&[new(&[2])]), (vec![1, 1, 2, 4, 8, 16, 32], 0));
        // After all others, and in none of them.
        let after = (vec![1, 1, 2, 4, 8, 16, 32, 1], 1);
        assert_eq!(of(&[new(&[128])]), after);
    }

    #[test]
    fn a_sketch_of_more_leaves_than_the_page_has_is_an_error() {
        let page = page();
        let mut drawing = Drawing::new(std::iter::empty());
        drawing.leaves(&Kept::new(&page, 0..64, &[])).unwrap();
        let (sketch, _) = Sketch::draw(&drawing.finish(), Vec::new()).unwrap();
        let mut again = Drawing::new(std::iter::empty());
        let drawn = again.sketch(&sketch, &mut Kept::new(&page, 1..64, &[]));
        assert!(matches!(drawn, Err(FieldError::Note)), "{drawn:?}");
    }

    #[test]
    fn a_run_is_known_where_it_moved_as_one() {
        let mut moved = Moved::default();
        moved.push(0..2, 0);
        moved.push(2..3, 2);
        moved.push(4..6, 3);
        moved.push(6..9, 6);
        let hash = Digest::of(b"");
        let run = |run| moved.run((run, hash)).map(|(run, _)| run);
        assert_eq!(run(0..3), Some(0..3), "two side by side");
        assert_eq!(run(1..3), Some(1..3), "a part of them");
        assert_eq!(run(2..5), None, "one is gone");
        assert_eq!(run(4..6), Some(3..5), "moved");
        assert_eq!(run(5..6), Some(4..5), "a part, moved");
        assert_eq!(run(4..7), None, "one came between");
        assert_eq!(run(7..9), Some(7..9));
        assert_eq!(run(8..10), None, "past all");
    }
}
