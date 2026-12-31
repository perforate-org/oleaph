//! How much of what the keys hold one answer may carry.
//!
//! A few bytes can ask for as much as a shard holds: a thousand reads of one
//! long value, say. So who asks may say how many bytes it has room for, and
//! what comes to more is not gathered: it is counted, and refused with its
//! size ([`Failure::TooMuch`]), so that the caller can make that much room
//! and ask again.

use crate::outcome::{Answer, Failure};

/// The most bytes of values that one answer may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Quota(u64);

impl Quota {
    /// As much as one message between nodes carries: no more could be told
    /// anyway.
    pub const MOST: Self = Self(1_073_741_824);

    /// What a value counts for beside its bytes: about what the memory that
    /// holds it takes, or many short ones would take far more than they
    /// count.
    const EACH: u64 = 32;

    /// At most `bytes`, and never more than [`Quota::MOST`].
    #[must_use]
    pub const fn of(bytes: u64) -> Self {
        match bytes.checked_sub(Self::MOST.0) {
            None => Self(bytes),
            Some(_) => Self::MOST,
        }
    }

    /// The bytes.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.0
    }

    /// What a value of `length` counts for.
    #[must_use]
    pub fn weigh(length: usize) -> u64 {
        u64::try_from(length)
            .unwrap_or(u64::MAX)
            .saturating_add(Self::EACH)
    }

    /// Nothing gathered yet, within it.
    #[must_use]
    pub const fn gather<T>(self) -> Within<T> {
        Within {
            quota: self,
            bytes: 0,
            kept: Vec::new(),
        }
    }
}

impl Default for Quota {
    fn default() -> Self {
        Self::MOST
    }
}

/// What was gathered within a [`Quota`]: once it comes to more, only its size
/// is kept.
#[derive(Debug)]
pub struct Within<T> {
    quota: Quota,
    bytes: u64,
    kept: Vec<T>,
}

impl<T> Within<T> {
    /// Counts a value of `length` more ([`Quota::weigh`]), and gathers what
    /// `item` makes of it if all still fits.
    pub fn add(&mut self, length: usize, item: impl FnOnce() -> T) {
        self.bytes = self.bytes.saturating_add(Quota::weigh(length));
        if self.bytes <= self.quota.0 {
            self.kept.push(item());
        } else {
            self.kept = Vec::new();
        }
    }

    /// How many bytes were counted.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// All that was gathered.
    ///
    /// # Errors
    ///
    /// [`Failure::TooMuch`] when it came to more than the quota.
    pub fn all(self) -> Result<Vec<T>, Failure> {
        if self.bytes <= self.quota.0 {
            Ok(self.kept)
        } else {
            Err(Failure::TooMuch(self.bytes))
        }
    }
}

impl Answer {
    /// Whether it tells a value, 1 or 0, in place of the value.
    pub(crate) fn whether(self) -> Self {
        if let Self::Value(value) = self {
            Self::Integer(value.map_or(0, |_| 1))
        } else {
            self
        }
    }

    /// How many bytes of values it carries.
    #[must_use]
    pub fn carries(&self) -> usize {
        match self {
            Self::Value(value) => value.as_ref().map_or(0, Vec::len),
            Self::Values(values) => values.iter().fold(0, |bytes, value| {
                let each = usize::try_from(Quota::weigh(value.len())).unwrap_or(usize::MAX);
                bytes.saturating_add(each)
            }),
            Self::Integer(_) | Self::Lifetime { .. } => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Quota;
    use crate::outcome::{Answer, Failure};

    #[test]
    fn what_fits_is_gathered_and_what_does_not_is_measured() {
        let mut two = Quota::of(69).gather();
        two.add(2, || 'a');
        two.add(3, || 'b');
        assert_eq!(two.bytes(), 2 + 3 + 2 * 32);
        assert_eq!(two.all(), Ok(vec!['a', 'b']));

        let mut many = Quota::of(69).gather();
        for _ in 0..3 {
            many.add(3, || 'a');
        }
        assert_eq!(
            many.all(),
            Err(Failure::TooMuch(3 * 35)),
            "all of them counted"
        );
    }

    #[test]
    fn no_quota_is_beyond_what_a_message_carries() {
        assert_eq!(Quota::of(7).bytes(), 7);
        assert_eq!(Quota::of(u64::MAX), Quota::MOST);
        assert_eq!(Quota::default(), Quota::MOST);
        assert_eq!(Quota::MOST.bytes(), 1 << 30);
    }

    #[test]
    fn an_answer_carries_the_values_it_tells() {
        assert_eq!(Answer::Value(Some(vec![0; 3])).carries(), 3);
        assert_eq!(
            Answer::Values(vec![vec![0; 3], vec![0; 4]]).carries(),
            7 + 2 * 32
        );
        assert_eq!(Answer::Value(None).carries(), 0);
        assert_eq!(Answer::Integer(9).carries(), 0);
    }
}
