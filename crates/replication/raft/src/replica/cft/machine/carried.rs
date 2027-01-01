//! What a replica carries from entry to entry of its log besides the shard's
//! state: it says how the next ones apply.

use oleaph_codec::DecodeError;
use oleaph_levels::{Course, Level, Release};
use oleaph_storage::Deadline;

use super::gates::Gates;
use crate::replica::cft::pledge::Pledge;

/// See the [module](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Carried {
    course: Course,
    /// The writes on the fast path it applied, and those it withholds.
    gates: Gates,
    /// How far the shard's leaders may answer.
    pledge: Pledge,
}

impl Carried {
    /// Of a shard that begins on `course`, and had no entry.
    pub(crate) const fn new(course: Course) -> Self {
        Self::from_parts(course, Gates::new(), Pledge::new())
    }

    pub(super) const fn from_parts(course: Course, gates: Gates, pledge: Pledge) -> Self {
        Self {
            course,
            gates,
            pledge,
        }
    }

    /// Of the shard that a split, stamped with `moment`, makes of this one.
    pub(crate) fn parted(&self, moment: Deadline) -> Self {
        Self::from_parts(self.course, Gates::new(), self.pledge.parted(moment))
    }

    /// Takes `next`, unless it is none to take from here, as a replica of
    /// `release`: the course the shard is on then.
    ///
    /// # Errors
    ///
    /// When `release` cannot go on by it. The course stays as it was, and no
    /// later entry may apply.
    pub(crate) fn take(&mut self, next: Course, release: Release) -> Result<Course, DecodeError> {
        let course = self.course.taking(next);
        release.follow(course)?;
        self.course = course;
        Ok(course)
    }

    /// The course the shard is on.
    pub(crate) const fn course(&self) -> Course {
        self.course
    }

    /// The level by which the next entry is read and applies.
    pub(crate) const fn level(&self) -> Level {
        self.course.level()
    }

    pub(crate) const fn gates(&self) -> &Gates {
        &self.gates
    }

    pub(crate) const fn gates_mut(&mut self) -> &mut Gates {
        &mut self.gates
    }

    pub(crate) const fn pledge(&self) -> Pledge {
        self.pledge
    }

    pub(crate) const fn pledge_mut(&mut self) -> &mut Pledge {
        &mut self.pledge
    }
}
