//! For how long what a store comes to is right.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Something that is of one call alone, and that no other is to be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Own {
    Time = 2,
    Caller = 3,
    Chance = 4,
    Search = 5,
    Files = 6,
}

impl Own {
    const ALL: [Self; 5] = [
        Self::Time,
        Self::Caller,
        Self::Chance,
        Self::Search,
        Self::Files,
    ];

    /// What it is, as a developer is told.
    pub(crate) const fn says(self) -> &'static str {
        match self {
            Self::Time => "the time",
            Self::Caller => "who called",
            Self::Chance => "something random",
            Self::Search => "a search",
            Self::Files => "a file of Oleaph Storage",
        }
    }

    #[expect(clippy::as_conversions, reason = "each has its number")]
    const fn number(self) -> u8 {
        self as u8
    }
}

/// For how long something is right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stands {
    /// Until something that was read for it changes: so for other calls too.
    Lasting,
    /// For its call alone, as what the call had left is part of it.
    Fleeting,
    /// For its call alone, as this is part of it.
    Asked(Own),
}

/// For how long what a store comes to is right, by what it asked for so far.
#[derive(Debug, Clone, Default)]
pub(crate) struct Standing(Arc<AtomicU8>);

impl Standing {
    const LASTING: u8 = 0;
    const FLEETING: u8 = 1;

    /// It asked for `own`.
    pub(crate) fn asked(&self, own: Own) {
        let _before = self.0.fetch_max(own.number(), Ordering::Relaxed);
    }

    /// What the call had left is part of it.
    pub(crate) fn is_fleeting(&self) {
        let _before = self.0.fetch_max(Self::FLEETING, Ordering::Relaxed);
    }

    /// It is made of something that stands so.
    pub(crate) fn holds(&self, part: Stands) {
        match part {
            Stands::Lasting => {}
            Stands::Fleeting => self.is_fleeting(),
            Stands::Asked(own) => self.asked(own),
        }
    }

    /// How it is by now.
    pub(crate) fn now(&self) -> Stands {
        match self.0.load(Ordering::Relaxed) {
            Self::LASTING => Stands::Lasting,
            number => Own::ALL
                .into_iter()
                .find(|own| own.number() == number)
                .map_or(Stands::Fleeting, Stands::Asked),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Own, Standing, Stands};

    #[test]
    fn what_it_asked_for_is_told_before_what_it_had_left() {
        let standing = Standing::default();
        standing.holds(Stands::Lasting);
        assert_eq!(standing.now(), Stands::Lasting);
        standing.holds(Stands::Fleeting);
        assert_eq!(standing.now(), Stands::Fleeting);
        for own in Own::ALL {
            standing.holds(Stands::Asked(own));
            standing.is_fleeting();
            assert_eq!(standing.now(), Stands::Asked(own));
        }
    }
}
