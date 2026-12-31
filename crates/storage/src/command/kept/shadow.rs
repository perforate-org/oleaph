//! The requests that a new version is tried on before anybody gets it: some
//! of those that the version before it answered.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::across::Deadline;
use crate::command::app::Resident;
use crate::command::call::Call;
use crate::command::install::Candidate;

/// One in how many requests is taken, where they come often.
const ONE_IN: u64 = 20;
/// How many milliseconds after the last one taken the next is, where they
/// come seldom.
const SELDOM: u64 = 1_000;
/// How many wait at most: each holds what its request sent.
const WAITING: usize = 8;
/// Of how many apps some wait at most.
const MOST: usize = 64;

/// A request that a version answered, for the one that is to replace it to be
/// tried on.
#[derive(Debug, Clone)]
pub struct Shadowing {
    candidate: Candidate,
    call: Call,
    at: Deadline,
}

impl Shadowing {
    /// `call`, which was answered at `at` while `candidate` was to be tried.
    pub(crate) fn new(candidate: Candidate, call: &Call, at: Deadline) -> Self {
        Self {
            candidate,
            call: call.clone(),
            at,
        }
    }

    /// The version to try, and how far it was.
    pub(crate) const fn candidate(&self) -> Candidate {
        self.candidate
    }

    /// The call of the app's HTTP handler.
    #[must_use]
    pub const fn call(&self) -> &Call {
        &self.call
    }

    /// When it was answered.
    #[must_use]
    pub const fn at(&self) -> Deadline {
        self.at
    }
}

/// How a request is run once more, with all that comes of it dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "these are all that the comparison of two versions takes"
)]
pub enum Trying {
    /// By the version that answered it.
    Before,
    /// By the new version.
    After,
    /// By the new version, which is counted to have failed whoever asked if
    /// it fails.
    AfterForGood,
}

/// The requests of a shard's apps that wait for a new version to be tried on.
/// Its copies share them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shadows(Arc<Mutex<Samples>>);

/// The samples of the apps, which take turns.
#[derive(Debug, Default)]
struct Samples {
    each: BTreeMap<Resident, Sample>,
    /// The app whose request was the last to be tried on.
    last: Option<Resident>,
}

impl Samples {
    fn offer(&mut self, app: Resident, one: Shadowing) {
        if self.each.len() >= MOST && !self.each.contains_key(&app) {
            self.each.retain(|_, sample| !sample.is_idle());
        }
        if self.each.len() < MOST || self.each.contains_key(&app) {
            self.each.entry(app).or_default().offer(one);
        }
    }

    /// Drops those of `app`.
    fn forget(&mut self, app: &Resident) {
        let _gone = self.each.remove(app);
    }

    /// One of the first app after the last that has any, or else of the first.
    fn next(&mut self) -> Option<Shadowing> {
        let after = self.last.take().map_or(Unbounded, Excluded);
        let later = self.each.range_mut((after, Unbounded));
        let mut found = later.into_iter().find_map(taken);
        if found.is_none() {
            found = self.each.iter_mut().find_map(taken);
        }
        let (app, one) = found?;
        self.last = Some(app);
        Some(one)
    }
}

/// The request of `app` that waited the longest in `sample`, and whose it is.
fn taken((app, sample): (&Resident, &mut Sample)) -> Option<(Resident, Shadowing)> {
    Some((app.clone(), sample.next()?))
}

/// They are no part of the state that they lie in.
impl PartialEq for Shadows {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Shadows {}

impl Shadows {
    /// Takes `one`, a request of `app`, if it is its turn and there is room.
    pub(crate) fn offer(&self, app: Resident, one: Shadowing) {
        self.0.lock().offer(app, one);
    }

    /// One that waits, the longest of its app's, which then waits no more.
    pub(crate) fn next(&self) -> Option<Shadowing> {
        self.0.lock().next()
    }

    /// Forgets those of `app`, which is gone.
    pub(crate) fn forget(&self, app: &Resident) {
        self.0.lock().forget(app);
    }
}

/// Which of an app's requests are taken, and those that wait to be tried.
#[derive(Debug, Default)]
struct Sample {
    /// How many were passed over since the last one taken.
    passed: u64,
    last: Option<Deadline>,
    waiting: VecDeque<Shadowing>,
}

impl Sample {
    fn offer(&mut self, one: Shadowing) {
        let waited = |last: Deadline| one.at.millis().saturating_sub(last.millis()) >= SELDOM;
        self.passed = self.passed.saturating_add(1);
        if self.waiting.len() >= WAITING || (self.passed < ONE_IN && !self.last.is_none_or(waited))
        {
            return;
        }
        self.passed = 0;
        self.last = Some(one.at);
        self.waiting.push_back(one);
    }

    /// Whether none waits.
    fn is_idle(&self) -> bool {
        self.waiting.is_empty()
    }

    fn next(&mut self) -> Option<Shadowing> {
        self.waiting.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_cohort::{Cohort, Share};

    use super::*;
    use crate::command::app::AppName;
    use crate::command::body::Digest;
    use crate::span::Prefix;

    fn shop() -> AppName {
        "shop".parse().unwrap()
    }

    fn own(app: &str) -> Resident {
        Resident::new(None, &app.parse().unwrap())
    }

    fn asked(at: u64) -> Shadowing {
        let two = Candidate::new(Digest::component(b"two"), Cohort::new(3, Share::NOBODY));
        let call = Call::app(shop(), Vec::new(), Vec::new(), Vec::new());
        Shadowing::new(two, &call, Deadline::from_millis(at))
    }

    /// When the requests asked at `times`, in milliseconds, that are taken to
    /// be tried on were asked, where each is tried at once.
    fn sampled(times: impl IntoIterator<Item = u64>) -> Vec<u64> {
        let shadows = Shadows::default();
        let sampled = times.into_iter().filter_map(|at| {
            shadows.offer(own("shop"), asked(at));
            let taken = shadows.next()?;
            assert!(shadows.next().is_none(), "it is told once");
            Some(taken.at().millis())
        });
        sampled.collect()
    }

    //= docs/apps.md#in-the-shadow
    //# One request in 20 is tried, and at least one a second when there are
    //# fewer.
    #[test]
    fn some_requests_are_taken_to_be_tried_on() {
        let often = sampled(5_000..5_050);
        assert_eq!(often, [5_000, 5_020, 5_040], "one in twenty");
        let seldom = sampled([0, 999, 1_000, 1_500, 2_000]);
        assert_eq!(seldom, [0, 1_000, 2_000], "one a second at least");
    }

    #[test]
    fn few_requests_wait_to_be_tried_on() {
        let shadows = Shadows::default();
        for at in 1..=9 {
            shadows.offer(own("shop"), asked(at * 1_000));
        }
        shadows.offer(own("blog"), asked(1));
        shadows.forget(&own("blog"));
        let copy = shadows.clone();
        let waited = std::iter::from_fn(|| copy.next());
        let waited: Vec<_> = waited.take(10).map(|taken| taken.at().millis()).collect();
        assert_eq!(waited, (1..=8).map(|at| at * 1_000).collect::<Vec<_>>());
        assert!(shadows.next().is_none(), "copies share them");
        assert_eq!(shadows, Shadows::default());
    }

    #[test]
    fn an_app_of_which_none_waits_is_kept_in_mind_while_there_is_room() {
        let shadows = Shadows::default();
        shadows.offer(own("shop"), asked(5_000));
        assert!(shadows.next().is_some());
        shadows.offer(own("blog"), asked(5_001));
        assert!(shadows.next().is_some());
        shadows.offer(own("shop"), asked(5_002));
        assert!(shadows.next().is_none(), "one was just taken");
    }

    #[test]
    fn apps_take_turns_and_are_only_so_many() {
        let shadows = Shadows::default();
        let of = |number: u64| {
            let area = Prefix::new(number.to_be_bytes());
            Resident::new(Some(&area), &shop())
        };
        for at in [1, 1_001, 2_001] {
            shadows.offer(of(1), asked(at));
        }
        shadows.offer(of(2), asked(5));
        let times = std::iter::from_fn(|| shadows.next()).take(9);
        let times: Vec<_> = times.map(|taken| taken.at().millis()).collect();
        assert_eq!(times, [1, 5, 1_001, 2_001]);

        for number in 1..=64 {
            shadows.offer(of(number), asked(9_000));
        }
        shadows.offer(of(65), asked(9_000));
        let waiting = std::iter::from_fn(|| shadows.next()).take(99).count();
        assert_eq!(waiting, 64, "none of the last");
        shadows.offer(of(65), asked(9_000));
        assert!(shadows.next().is_some(), "none of the others waits");
    }
}
