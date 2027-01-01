//! What one listener follows.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_client::Shards;
use oleaph_storage::Deadline;
use tokio::sync::Notify;

use crate::answered::{Keeper, Kept, Run, Source};

/// How often a listener is told that its answers stand, while they do.
const BEAT: Duration = Duration::from_secs(5);

/// How soon it is looked again whether they do, when no leader has said so
/// since the listener was told.
const LATE: Duration = Duration::from_millis(500);

/// The questions that one listener follows, by the names `K` it gave them.
pub struct Session<S, Q: Source<S>, K> {
    keeper: Arc<Keeper<S, Q>>,
    follows: BTreeMap<K, Followed<Q::Ask, Q::Answer>>,
    /// Woken once one of them may have another answer.
    listener: Arc<Notify>,
    /// The moment of what it was told last.
    told: Deadline,
    /// When that was.
    at: Deadline,
    /// Since when the listener asks for answers that it was not told of in time:
    /// those of then or later are for it.
    late: Option<Deadline>,
}

struct Followed<Q, A> {
    kept: Arc<Kept<Q, A>>,
    /// The answer that it was told last.
    told: Option<Arc<Run<A>>>,
}

impl<Q, A: PartialEq> Followed<Q, A> {
    /// Whether the listener is to be told of `run`, as it was told another
    /// answer last.
    fn tell(&mut self, run: Arc<Run<A>>) -> bool {
        let former = self.told.as_ref();
        let is_told = former.is_some_and(|former| former.answer() == run.answer());
        self.told = Some(run);
        !is_told
    }
}

/// What a listener is told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct News<K> {
    /// The moment of which it is: every answer that the listener has stands
    /// then, once it has these.
    pub moment: Deadline,
    /// Those that are others than it was told before. While there is none, it
    /// hears so from time to time.
    pub changed: Vec<K>,
}

impl<K> News<K> {
    /// That those of `changed` are others, all of them as of `moment`.
    #[must_use]
    pub const fn new(moment: Deadline, changed: Vec<K>) -> Self {
        Self { moment, changed }
    }
}

impl<S: Shards + Send, Q: Source<S>, K: Clone + Ord + Send + Sync> Session<S, Q, K> {
    /// One that follows nothing, of what `keeper` keeps.
    #[must_use]
    pub fn new(keeper: Arc<Keeper<S, Q>>) -> Self {
        Self {
            keeper,
            follows: BTreeMap::new(),
            listener: Arc::default(),
            told: Deadline::ZERO,
            at: Deadline::ZERO,
            late: None,
        }
    }

    /// Follows `ask` from now on, as `name`: not the question that it was the
    /// name of, if it was another.
    pub fn follow(&mut self, name: K, ask: Q::Ask) {
        let is_same = |followed: &Followed<_, _>| *followed.kept.ask() == ask;
        if !self.follows.get(&name).is_some_and(is_same) {
            let kept = self.keeper.follow(ask, &self.listener);
            let _former = self.follows.insert(name, Followed { kept, told: None });
        }
    }

    /// Follows `ask` from now on in place of the question that `name` is of:
    /// the listener takes the two for one, and is told only of an answer that
    /// is not equal to the last.
    pub fn exchange(&mut self, name: &K, ask: Q::Ask) {
        if let Some(followed) = self.follows.get_mut(name) {
            followed.kept = self.keeper.follow(ask, &self.listener);
        }
    }

    /// Follows `name` no longer.
    pub fn leave(&mut self, name: &K) {
        let _former = self.follows.remove(name);
    }

    /// How many questions it follows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.follows.len()
    }

    /// Whether it follows none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.follows.is_empty()
    }

    /// The answer to `name` that it was told last, if it was told one.
    #[must_use]
    pub fn answer(&self, name: &K) -> Option<&Q::Answer> {
        let told = self.follows.get(name)?.told.as_ref()?;
        Some(told.answer())
    }

    /// What the listener is to be told next: it waits until there is
    /// something. A listener that is slow to ask misses the answers between,
    /// not the last, and is told those of now. Nothing is lost if it is dropped
    /// before it is done.
    pub async fn next(&mut self) -> News<K> {
        let begun = self.keeper.now();
        // The first change that it was not told of may be long ago. Whoever gives
        // up and asks again goes on to wait for the same moment: a later one each
        // time might never be told of.
        let is_late = self.end().is_some_and(|end| end <= begun);
        self.late = self.late.or_else(|| is_late.then_some(begun));
        loop {
            let now = self.keeper.now();
            let moment = self
                .late
                .map_or_else(|| self.moment(now), |late| self.quiet(late).unwrap_or(late));
            let (moment, runs) = self.standing(self.told.max(moment)).await;
            self.late = None;
            let runs = self.follows.values_mut().zip(runs);
            let changed =
                runs.filter_map(|(followed, (name, run))| followed.tell(run).then_some(name));
            let changed: Vec<K> = changed.collect();
            // What leaders told by themselves is a little old already: it is
            // not waited for until they told of now.
            let looked = self.keeper.now();
            let is_due = looked.since(self.at) >= BEAT && moment > self.told;
            if !changed.is_empty() || is_due {
                self.told = self.told.max(moment);
                self.at = looked;
                return News::new(moment, changed);
            }
            self.wait().await;
        }
    }

    /// The first moment at which one of its answers may be another, once that is
    /// known.
    fn end(&self) -> Option<Deadline> {
        let runs = self.follows.values();
        let runs = runs.filter_map(|followed| followed.told.as_ref());
        runs.filter_map(|run| run.end()).min()
    }

    /// The moment to look at its answers as of: one of which leaders told all
    /// already, if there is one, or `now`.
    fn moment(&self, now: Deadline) -> Deadline {
        let runs = self.follows.values().map(|followed| followed.told.as_ref());
        let Some(runs) = runs
            .collect::<Option<Vec<_>>>()
            .filter(|runs| !runs.is_empty())
        else {
            return now;
        };
        let ends = runs.iter().filter_map(|run| run.end());
        let through = runs.iter().map(|run| run.through()).min();
        ends.filter(|end| *end <= now).max().map_or_else(
            || through.map_or(now, |through| through.min(now)),
            // When a leader did not say since when, it may have been at any
            // moment until now.
            |end| self.quiet(end).unwrap_or(now),
        )
    }

    /// The last moment of which leaders told all, if it is not before `least`.
    fn quiet(&self, least: Deadline) -> Option<Deadline> {
        let runs = self.follows.values();
        let runs = runs.filter_map(|followed| followed.told.as_ref());
        let quiet = runs.map(|run| run.quiet()).max();
        quiet.filter(|quiet| *quiet >= least)
    }

    /// An answer to each question, all of which stand at one moment, `moment`
    /// or a later one.
    async fn standing(&self, moment: Deadline) -> (Deadline, Vec<(K, Arc<Run<Q::Answer>>)>) {
        let mut moment = moment;
        loop {
            let runs = self.follows.iter().map(|(name, followed)| async {
                let run = self.keeper.at(&followed.kept, moment).await;
                (name.clone(), run)
            });
            let runs = join_all(runs).await;
            let newest = runs.iter().map(|(_, run)| run.made()).max();
            match newest.filter(|newest| *newest > moment) {
                Some(newest) => moment = newest,
                None => return (moment, runs),
            }
        }
    }

    /// Waits until an answer may be another, or it is time to say that none
    /// is.
    async fn wait(&self) {
        let now = self.keeper.now();
        let beat = BEAT.saturating_sub(now.since(self.at)).max(LATE);
        let length = self.end().map_or(beat, |end| end.since(now).min(beat));
        self.keeper.wait(&self.listener, length).await;
    }
}

impl<S, Q: Source<S>, K> std::fmt::Debug for Session<S, Q, K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("follows", &self.follows.len())
            .field("told", &self.told)
            .finish_non_exhaustive()
    }
}
