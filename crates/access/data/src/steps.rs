//! The changes of one map's values, by the formats that they made.

use std::fmt;

use crate::format::Format;

/// Whether what a change made can be made what it was before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Way {
    Back,
    Forth,
}

/// The changes of one map's values.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Steps {
    /// The oldest format that is known.
    oldest: Format,
    /// The others, in order.
    changes: Vec<(Format, Way)>,
}

impl Steps {
    /// None since `oldest`.
    pub(crate) const fn since(oldest: Format) -> Self {
        Self {
            oldest,
            changes: Vec::new(),
        }
    }

    /// The oldest format that is known.
    pub(crate) const fn oldest(&self) -> Format {
        self.oldest
    }

    /// The same, and one that made `format`, as the one before it may have:
    /// then there is a way back from that if both have one.
    pub(crate) fn and(mut self, format: Format, way: Way) -> Self {
        match self.changes.last_mut() {
            Some((last, known)) if *last == format => {
                if way == Way::Forth {
                    *known = way;
                }
            }
            _ => self.changes.push((format, way)),
        }
        self
    }

    /// The one that new values are in.
    pub(crate) fn newest(&self) -> Format {
        self.changes
            .last()
            .map_or(self.oldest, |(format, _)| *format)
    }

    /// The oldest format that a new value can still be written in.
    pub(crate) fn writable(&self) -> Format {
        let mut lost = self.changes.iter().rev();
        lost.find(|(_, way)| *way == Way::Forth)
            .map_or(self.oldest, |(format, _)| *format)
    }

    /// The one of its formats that a value is in as the app writes `writing`.
    pub(crate) fn at(&self, writing: Format) -> Format {
        let mut made = self.changes.iter().rev();
        made.find(|(format, _)| *format <= writing)
            .map_or(self.oldest, |(format, _)| *format)
    }
}

/// The oldest, and those that a change made, a `!` after each that has no way
/// back.
impl fmt::Display for Steps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.oldest.fmt(f)?;
        self.changes.iter().try_for_each(|(format, way)| {
            let mark = if *way == Way::Forth { "!" } else { "" };
            write!(f, " {format}{mark}")
        })
    }
}
