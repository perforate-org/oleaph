//! Which parts of its files the system is told to read ahead.

use std::ops::Range;

/// How many bytes between two blocks are read along with them, rather than
/// each for itself: a disk takes about as long for so few.
const GAP: u64 = 16 << 10;

/// The runs that `blocks`, each of a layer, are read in: those of a layer that
/// lie near each other in one.
pub(super) fn runs(
    mut blocks: Vec<(usize, Range<u64>)>,
) -> impl Iterator<Item = (usize, Range<u64>)> {
    blocks.retain(|(_, block)| !block.is_empty());
    blocks.sort_unstable_by_key(|(layer, block)| (*layer, block.start));
    let mut blocks = blocks.into_iter().peekable();
    std::iter::from_fn(move || {
        let (layer, mut run) = blocks.next()?;
        while let Some((_, next)) = blocks
            .next_if(|(other, next)| *other == layer && next.start <= run.end.saturating_add(GAP))
        {
            run.end = run.end.max(next.end);
        }
        Some((layer, run))
    })
}

#[cfg(test)]
mod tests {
    use super::{GAP, runs};

    #[test]
    fn blocks_near_each_other_are_read_in_one_run() {
        let far = 200 + GAP;
        let blocks = vec![
            (1, 0..100),
            (0, far + 1..far + 9),
            (0, 50..50),
            (0, 150..200),
            (0, 60..90),
            (2, far..far + 1),
            (2, 0..200),
        ];
        assert_eq!(
            runs(blocks).collect::<Vec<_>>(),
            [
                (0, 60..200),
                (0, far + 1..far + 9),
                (1, 0..100),
                (2, 0..far + 1),
            ]
        );
    }
}
