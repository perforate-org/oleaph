//! How much is done at once.

use oleaph_shares::Portion;

/// Room for work: so many pieces of it, which hold so many bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Room {
    pieces: usize,
    bytes: usize,
}

impl Room {
    /// Room for `pieces`, which hold `bytes` together.
    #[must_use]
    pub const fn new(pieces: usize, bytes: usize) -> Self {
        Self { pieces, bytes }
    }

    /// Whether it is none.
    pub(crate) const fn is_none(self) -> bool {
        self.pieces == 0 && self.bytes == 0
    }

    /// As much of it as there is in `most`.
    pub(crate) fn within(self, most: Self) -> Self {
        Self::new(self.pieces.min(most.pieces), self.bytes.min(most.bytes))
    }

    pub(crate) const fn plus(self, more: Self) -> Self {
        Self::new(
            self.pieces.saturating_add(more.pieces),
            self.bytes.saturating_add(more.bytes),
        )
    }

    /// What is left without `less`; `None` if there is not so much.
    pub(crate) fn minus(self, less: Self) -> Option<Self> {
        let pieces = self.pieces.checked_sub(less.pieces)?;
        Some(Self::new(pieces, self.bytes.checked_sub(less.bytes)?))
    }

    /// Whether one that may hold `portion` may hold it with `left` left.
    pub(crate) fn is_within(self, portion: Portion, left: Self) -> bool {
        self.pieces <= portion.of(left.pieces) && self.bytes <= portion.of(left.bytes)
    }

    /// How many thousandths of `most` it is, of whichever it has more of: at
    /// least one.
    pub(crate) fn share_of(self, most: Self) -> u64 {
        let thousandths = |part: usize, whole: usize| {
            let share = part.saturating_mul(1000).checked_div(whole);
            share.unwrap_or(0)
        };
        let share = thousandths(self.pieces, most.pieces).max(thousandths(self.bytes, most.bytes));
        u64::try_from(share).unwrap_or(u64::MAX).max(1)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shares::Portion;

    use super::Room;

    #[test]
    fn room_is_of_both() {
        let most = Room::new(4, 100);
        assert_eq!(most.minus(Room::new(1, 60)), Some(Room::new(3, 40)));
        assert_eq!(most.minus(Room::new(1, 101)), None);
        assert_eq!(most.minus(Room::new(5, 0)), None);
        assert_eq!(Room::new(1, 60).plus(Room::new(3, 40)), most);
        assert_eq!(Room::new(9, 60).within(most), Room::new(4, 60));
        assert_eq!(Room::new(1, 600).within(most), Room::new(1, 100));
        assert!(Room::default().is_none());
        assert!(!Room::new(1, 0).is_none() && !Room::new(0, 1).is_none());
    }

    #[test]
    fn one_holds_a_portion_of_both() {
        let left = Room::new(2, 50);
        assert!(Room::new(2, 50).is_within(Portion::Same, left));
        assert!(!Room::new(3, 50).is_within(Portion::Same, left));
        assert!(!Room::new(2, 51).is_within(Portion::Same, left));
    }

    #[test]
    fn a_share_is_of_whichever_there_is_more_of() {
        let most = Room::new(4, 100);
        assert_eq!(Room::new(1, 10).share_of(most), 250);
        assert_eq!(Room::new(1, 50).share_of(most), 500);
        assert_eq!(Room::new(1, 0).share_of(Room::new(4000, 0)), 1, "some");
    }
}
