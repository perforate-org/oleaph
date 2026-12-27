//! What a column of a table becomes.

use super::Column;
use super::condition::Condition;

/// A column as it is and as it is to be, with the conditions that say
/// something else once it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alteration {
    before: Face,
    after: Face,
}

/// One side of an alteration.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Face {
    column: Column,
    conditions: Vec<Condition>,
}

impl Alteration {
    /// The one in which the first of two columns is to be the second, and no
    /// condition says anything else of it.
    #[must_use]
    pub fn new([before, after]: [Column; 2]) -> Self {
        let plain = |column| Face {
            column,
            conditions: Vec::new(),
        };
        Self {
            before: plain(before),
            after: plain(after),
        }
    }

    /// It, where the first of each two `conditions` is to be the second as well.
    pub(crate) fn saying(mut self, conditions: Vec<[Condition; 2]>) -> Self {
        for [before, after] in conditions {
            self.before.conditions.push(before);
            self.after.conditions.push(after);
        }
        self
    }

    /// The one that takes it back.
    #[must_use]
    pub fn back(&self) -> Self {
        Self {
            before: self.after.clone(),
            after: self.before.clone(),
        }
    }

    /// The column as it is.
    #[must_use]
    pub const fn before(&self) -> &Column {
        &self.before.column
    }

    /// The column as it is to be.
    #[must_use]
    pub const fn after(&self) -> &Column {
        &self.after.column
    }

    /// The conditions that are to be in place of those of the same names.
    pub(super) fn conditions(&self) -> &[Condition] {
        &self.after.conditions
    }
}
