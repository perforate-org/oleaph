//! Tasks of which some have to wait for others.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::num::NonZeroUsize;
use std::sync::Mutex;

use super::{lock, split};

/// Which of some tasks wait for which, all of them for earlier ones.
#[derive(Debug, Clone, Default)]
pub struct Turns {
    /// By task, those that wait for it.
    followers: Vec<Vec<usize>>,
    /// By task, how many it waits for.
    waits: Vec<usize>,
    /// By task, how many one after another come to it, with itself.
    depths: Vec<usize>,
}

impl Turns {
    /// Adds the next task, which waits for each of `earlier`, and gives its
    /// place. Those that are not there yet it does not wait for.
    pub fn add(&mut self, earlier: impl IntoIterator<Item = usize>) -> usize {
        let place = self.waits.len();
        let mut waits = 0_usize;
        let mut depth = 0;
        for one in earlier {
            let Some(followers) = self.followers.get_mut(one) else {
                continue;
            };
            followers.push(place);
            waits = waits.saturating_add(1);
            depth = depth.max(self.depths.get(one).copied().unwrap_or_default());
        }
        self.followers.push(Vec::new());
        self.waits.push(waits);
        self.depths.push(depth.saturating_add(1));
        place
    }

    /// How many tasks need not wait for the longest of the rows in which each
    /// waits for the one before.
    #[must_use]
    pub fn beside(&self) -> usize {
        let longest = self.depths.iter().max().copied().unwrap_or(0);
        self.waits.len().saturating_sub(longest)
    }

    /// Runs each of the tasks by its place, in up to `hands` threads with this
    /// one, once those it waits for ran: what each came to, in order. Where
    /// one comes to `None`, those that wait for it do not run.
    pub fn run<R: Send>(
        self,
        hands: NonZeroUsize,
        run: impl Fn(usize) -> Option<R> + Sync,
    ) -> Vec<Option<R>> {
        let mut came: Vec<Option<R>> = Vec::new();
        came.resize_with(self.waits.len(), || None);
        let ready = self.waits.iter().enumerate();
        let ready = ready.filter_map(|(place, waits)| (*waits == 0).then_some(place));
        let board = Mutex::new(Board {
            ready: ready.collect(),
            waits: self.waits,
        });
        let next = || lock(&board).ready.pop_front();
        let workers = vec![(); hands.get()];
        // One that finds none ready is done: whoever still runs one takes
        // those that wait for it.
        let Ok(done) = split(workers, hands, |()| {
            let mut done = Vec::new();
            while let Some(place) = next() {
                let result = run(place);
                let released = result.as_ref().and_then(|_| self.followers.get(place));
                lock(&board).end(released.map_or(&[], Vec::as_slice));
                done.push((place, result));
            }
            Ok::<_, Infallible>(done)
        });
        for (place, result) in done.into_iter().flatten() {
            if let Some(slot) = came.get_mut(place) {
                *slot = result;
            }
        }
        came
    }
}

/// Where some threads are with tasks they run together.
struct Board {
    /// Those to run next.
    ready: VecDeque<usize>,
    /// By task, how many it still waits for.
    waits: Vec<usize>,
}

impl Board {
    /// One that ran is done, for which each of `released` waited.
    fn end(&mut self, released: &[usize]) {
        for follower in released {
            let Some(waits) = self.waits.get_mut(*follower) else {
                continue;
            };
            *waits = waits.saturating_sub(1);
            if *waits == 0 {
                self.ready.push_back(*follower);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::Mutex;

    use super::Turns;
    use crate::fixture::alone;

    fn hands(hands: usize) -> NonZeroUsize {
        NonZeroUsize::new(hands).unwrap()
    }

    #[test]
    fn each_runs_once_those_it_waits_for_ran() {
        let _alone = alone();
        for many in 1..5 {
            let mut turns = Turns::default();
            let earlier = |place: usize| [place.checked_sub(3), place.checked_sub(7)];
            for place in 0..60 {
                assert_eq!(turns.add(earlier(place).into_iter().flatten()), place);
            }
            assert_eq!(turns.beside(), 40, "one in three waits in a row");
            let ran = Mutex::new(Vec::new());
            let came = turns.run(hands(many), |place| {
                let before = ran.lock().unwrap().clone();
                let waited = earlier(place).into_iter().flatten();
                assert!(waited.into_iter().all(|one| before.contains(&one)));
                ran.lock().unwrap().push(place);
                Some(place)
            });
            assert_eq!(came, (0..60).map(Some).collect::<Vec<_>>());
            assert_eq!(ran.into_inner().unwrap().len(), 60, "each once");
        }
    }

    #[test]
    fn those_that_wait_for_one_that_came_to_nothing_do_not_run() {
        let _alone = alone();
        for many in 1..4 {
            let mut turns = Turns::default();
            // The third waits for both, the fourth for the third, the last for
            // one that is not there.
            for earlier in [vec![], vec![], vec![0, 1], vec![2], vec![9]] {
                let _place = turns.add(earlier);
            }
            let came = turns.run(hands(many), |place| (place != 1).then_some(place));
            assert_eq!(came, [Some(0), None, None, None, Some(4)]);
        }
        assert_eq!(Turns::default().beside(), 0);
        assert!(Turns::default().run(hands(2), Some).is_empty());
    }
}
