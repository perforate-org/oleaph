//! How encoded commands are read.

use std::fmt;

/// How the commands of a shard are read, and what they do: part of the shard's
/// state, so that replicas of two releases do each alike
/// (`specs/levels/README.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Level(u32);

impl Level {
    /// The first there is.
    pub const FIRST: Self = Self(1);

    /// The level that is `number`, unless none is.
    #[must_use]
    pub const fn new(number: u32) -> Option<Self> {
        if number < Self::FIRST.0 {
            return None;
        }
        Some(Self(number))
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The one after it.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "level {}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::Level;

    #[test]
    fn levels_count_from_the_first() {
        assert_eq!(Level::new(0), None);
        assert_eq!(Level::new(1), Some(Level::FIRST));
        let second = Level::FIRST.next();
        assert_eq!(
            (second.get(), second.to_string()),
            (2, "level 2".to_owned())
        );
        assert!(Level::FIRST < second);
    }
}
