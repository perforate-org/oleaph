//! How long a client goes on with what takes many steps, each of which others
//! may do meanwhile.

use std::ops::Range;
use std::time::Duration;

use oleaph_storage::Version;

use crate::shards::pauses::{Pauses, pauses};

/// The most steps in a row after which it has come no further.
pub(super) const MOST_STEPS: usize = 256;

/// How long to wait before a step.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pause(Duration);

impl Pause {
    pub(super) const fn length(self) -> Duration {
        self.0
    }
}

/// How long a client goes on while it comes no further. However many steps
/// it takes in all, it begins anew whenever it came further, so that what is
/// large is not given up halfway.
pub(super) struct Patience<T> {
    /// How far it came.
    came: Option<T>,
    steps: Range<usize>,
    pauses: Pauses,
}

impl<T: Clone + PartialEq> Patience<T> {
    pub(super) fn new() -> Self {
        Self::from(None)
    }

    fn from(came: Option<T>) -> Self {
        Self {
            came,
            steps: 0..MOST_STEPS,
            pauses: pauses(),
        }
    }

    /// Notes that it came as far as `now`.
    pub(super) fn sees(&mut self, now: &T) {
        if self.came.as_ref() != Some(now) {
            *self = Self::from(Some(now.clone()));
        }
    }

    /// How long to wait before the next step, after one that did something at
    /// version `at`, or nothing: not at all after the first. `None` once it is
    /// to give up.
    pub(super) fn next(&mut self, at: Option<&Version>) -> Option<Pause> {
        let _step = self.steps.next()?;
        match at {
            Some(_) => Some(Pause(Duration::ZERO)),
            None => self.pauses.next().map(Pause),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::iter;
    use std::time::Duration;

    use oleaph_storage::Version;

    use super::{MOST_STEPS, Patience, Pause};
    use crate::shards::pauses::{FIRST_PAUSE, pauses};

    /// How many steps follow, each after one that did something at `at`.
    fn steps(patience: &mut Patience<u8>, at: Option<&Version>) -> usize {
        iter::from_fn(|| patience.next(at))
            .take(2 * MOST_STEPS)
            .count()
    }

    #[test]
    fn it_gives_up_what_comes_no_further() {
        let waits = pauses().count();
        let mut patience = Patience::new();
        assert_eq!(steps(&mut patience, None), waits, "nothing is done");
        patience.sees(&1);
        assert_eq!(steps(&mut patience, None), waits, "nor any more");
        patience.sees(&1);
        assert_eq!(steps(&mut patience, None), 0, "it came no further");
        patience.sees(&2);
        let at = Version::ZERO;
        assert_eq!(steps(&mut patience, Some(&at)), MOST_STEPS, "in vain");
    }

    #[test]
    fn it_goes_on_as_long_as_it_comes_further() {
        let mut patience = Patience::new();
        for far in 0..2 * MOST_STEPS {
            patience.sees(&far);
            let waits = patience.next(None).map(Pause::length);
            assert_eq!(waits, Some(FIRST_PAUSE));
            let goes_on = patience.next(Some(&Version::ZERO)).map(Pause::length);
            assert_eq!(goes_on, Some(Duration::ZERO));
        }
    }
}
