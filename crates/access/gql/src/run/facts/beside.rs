//! Which of two times a query with changes beside it goes by: that before any
//! of these, or that since.

use std::mem;

/// What is known at the other of the two, beside what is gone by.
#[derive(Debug, Clone, Default)]
pub(super) enum Beside<T> {
    /// There is but one.
    #[default]
    Nothing,
    /// Since the changes: what is gone by is before them.
    Since(Box<T>),
    /// Before the changes: what is gone by is since.
    Before(Box<T>),
}

impl<T: Clone> Beside<T> {
    /// It, once `known`, what is gone by, is of the time before; that is now
    /// if there was but one.
    pub(super) fn look_back(self, known: &mut T) -> Self {
        match self {
            Self::Nothing => Self::Since(Box::new(known.clone())),
            Self::Before(mut before) => {
                mem::swap(known, &mut before);
                Self::Since(before)
            }
            Self::Since(_) => self,
        }
    }

    /// It, once `known`, what is gone by, is of the time since, which is told
    /// by `take_in` of what was read before.
    pub(super) fn catch_up(self, known: &mut T, take_in: impl FnOnce(&mut T, &T)) -> Self {
        match self {
            Self::Since(mut since) => {
                take_in(&mut since, known);
                mem::swap(known, &mut since);
                Self::Before(since)
            }
            Self::Nothing | Self::Before(_) => self,
        }
    }
}
