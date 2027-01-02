//! How much of the graph is read at once.

use std::num::NonZeroUsize;

/// The bytes that are read at once, about.
const BYTES: usize = 33_554_432;
/// The most bytes of records that are read at once, unless one alone has more.
const MOST: usize = 67_108_864;
/// How many vertices and edges are read first, when nothing says how much each has.
const FIRST: NonZeroUsize = NonZeroUsize::new(1024).unwrap();
/// How many times as many are read next, at most: those to come may have more.
const FASTER: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// How many vertices and edges are read at once. As it takes a trip to a shard to
/// read one or many, it is all where they are few, or have little.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Part(NonZeroUsize);

impl Default for Part {
    fn default() -> Self {
        Self(FIRST)
    }
}

impl Part {
    pub(super) const fn most(self) -> NonZeroUsize {
        self.0
    }

    /// How many bytes it may come to.
    pub(super) const fn bytes(self) -> usize {
        if self.0.get() == 1 { usize::MAX } else { MOST }
    }

    /// It anew, as it came to more than that.
    pub(super) fn less(self) -> Self {
        let less = self.0.get().checked_div(FASTER.get());
        Self(
            less.and_then(NonZeroUsize::new)
                .unwrap_or(NonZeroUsize::MIN),
        )
    }

    /// The next one, after this took so many `bytes`.
    pub(super) fn after(self, bytes: usize) -> Self {
        let fit = self.0.get().saturating_mul(BYTES).checked_div(bytes);
        let most = self.0.saturating_mul(FASTER);
        let fit = fit.map_or(most, |fit| {
            NonZeroUsize::new(fit).unwrap_or(NonZeroUsize::MIN)
        });
        Self(fit.min(most))
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::{BYTES, FIRST, Part};

    #[test]
    fn as_many_are_read_as_come_to_so_many_bytes() {
        let first = Part::default();
        let after = |bytes| first.after(bytes).most().get();
        assert_eq!(first.most(), FIRST);
        assert_eq!(first.after(BYTES), first);
        assert_eq!(after(2 * BYTES), 512);
        assert_eq!(after(BYTES.div_euclid(4)), 4096);
        assert_eq!((first.bytes(), first.less().most().get()), (2 * BYTES, 64));
        // Never many more at once, and never none.
        assert_eq!(after(1), 16_384);
        assert_eq!(after(0), 16_384);
        let one = Part(NonZeroUsize::MIN);
        assert_eq!(one.after(4 * BYTES), one);
        let few = Part(NonZeroUsize::new(15).unwrap());
        assert_eq!((few.less(), one.less()), (one, one));
        assert_eq!(one.bytes(), usize::MAX, "one is read whatever it has");
    }
}
