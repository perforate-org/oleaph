//! How much of the graph is read at once.

/// The bytes that are read at once, about.
const BYTES: usize = 33_554_432;
/// How many vertices and edges are read first, when nothing says how much each has.
const FIRST: usize = 1024;
/// How many times as many are read next, at most: those to come may have more.
const FASTER: usize = 16;

/// How many vertices and edges are read at once. As it takes a trip to a shard to
/// read one or many, it is all where they are few, or have little.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Part(usize);

impl Default for Part {
    fn default() -> Self {
        Self(FIRST)
    }
}

impl Part {
    pub(super) const fn most(self) -> usize {
        self.0
    }

    /// The next one, after this took so many `bytes`.
    pub(super) fn after(self, bytes: usize) -> Self {
        let fit = self.0.saturating_mul(BYTES).checked_div(bytes);
        let fit = fit.unwrap_or(usize::MAX);
        Self(fit.clamp(1, self.0.saturating_mul(FASTER)))
    }
}

#[cfg(test)]
mod tests {
    use super::{BYTES, FIRST, Part};

    #[test]
    fn as_many_are_read_as_come_to_so_many_bytes() {
        let first = Part::default();
        assert_eq!(first.most(), FIRST);
        assert_eq!(first.after(BYTES), first);
        assert_eq!(first.after(2 * BYTES).most(), FIRST.div_euclid(2));
        assert_eq!(first.after(BYTES.div_euclid(4)).most(), 4 * FIRST);
        // Never many more at once, and never none.
        assert_eq!(first.after(1).most(), 16 * FIRST);
        assert_eq!(first.after(0).most(), 16 * FIRST);
        assert_eq!(Part(1).after(4 * BYTES), Part(1));
    }
}
