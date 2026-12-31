//! Questions, and how they are answered now.

use std::collections::HashMap;
use std::hash::Hash;
use std::io;
use std::pin::pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::{Either, select};
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use oleaph_client::Shards;
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::ear::{Bell, Standing};
use crate::ears::{Ears, Watch};
use crate::listening::{Listening, Noted, Watched};
use crate::rest::{Once, Rest};

/// How long an answer is good for that rests on something nobody watches.
const UNWATCHED: Duration = Duration::from_secs(5);

/// How many times as long as it took to answer a question nobody asks it
/// again: a tenth of the time at most goes into one.
const REST: u32 = 9;

/// The longest that is.
const MOST_REST: Duration = Duration::from_secs(60);

/// How long to wait before a question is asked again that could not be
/// answered, at first; each time doubles it, up to [`MOST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(50);

const MOST_PAUSE: Duration = Duration::from_secs(5);

/// Answers questions by what some shards hold.
pub trait Source<S>: Send + Sync {
    /// A question, with whoever asks it if that changes the answer: those that
    /// are equal share the answer.
    type Ask: Clone + Eq + Hash + Send + Sync;
    /// An answer, or why there is none, if that is what the listener is to
    /// see: an equal one is not told again.
    type Answer: PartialEq + Send + Sync;

    /// The answer to `ask` by what `shards` hold, which are read as of one
    /// moment. It rests on what is read there, and on nothing else.
    ///
    /// # Errors
    ///
    /// [`Unfound`] when it is to be asked again.
    fn answer(
        &self,
        ask: &Self::Ask,
        shards: &Listening<'_, S>,
    ) -> impl Future<Output = Result<Found<Self::Answer>, Unfound>> + Send;
}

/// An answer that a [`Source`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Found<A> {
    /// The answer.
    pub answer: A,
    /// How long it is good for though nothing that it rests on changes, if not
    /// forever.
    pub within: Option<Duration>,
}

impl<A> Found<A> {
    /// `answer`, which is good for as long as what it rests on.
    #[must_use]
    pub const fn new(answer: A) -> Self {
        Self {
            answer,
            within: None,
        }
    }

    /// The same, for no longer than `within`.
    #[must_use]
    pub fn within(self, within: Duration) -> Self {
        Self {
            within: Some(within),
            ..self
        }
    }
}

/// A question that could not be answered for now: no leader answered, or too
/// much changed meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the question could not be answered for now")]
#[non_exhaustive]
pub struct Unfound;

impl Unfound {
    /// It.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Default for Unfound {
    fn default() -> Self {
        Self::new()
    }
}

/// Keeps the answers of questions that somebody follows.
#[derive(Debug)]
pub struct Keeper<S, Q: Source<S>> {
    shards: S,
    ears: Ears,
    source: Q,
    kept: Mutex<AllKept<Q::Ask, Q::Answer>>,
}

/// Each question that somebody follows.
type AllKept<K, A> = HashMap<K, Weak<Kept<K, A>>>;

impl<S: Shards, Q: Source<S>> Keeper<S, Q> {
    /// Keeps those that `source` answers by what `shards` hold.
    ///
    /// # Errors
    ///
    /// When the system gives no random number to be known to the leaders by.
    pub fn new(shards: S, source: Q) -> io::Result<Self> {
        Ok(Self {
            shards,
            ears: Ears::new()?,
            source,
            kept: Mutex::default(),
        })
    }

    /// Hears what changes, for as long as it is polled. Without it a session
    /// hears of that only as it follows one more question.
    pub async fn listen(&self) {
        self.ears.listen(&self.shards).await;
    }

    /// What answers the questions.
    pub const fn source(&self) -> &Q {
        &self.source
    }

    /// What `reads` reads now, and what that rests on, if a change of any of
    /// it is told of and none was since.
    pub async fn once<R: Once<S>>(&self, reads: &R) -> (R::Found, Option<Rest>) {
        let bell = Arc::default();
        let listening = Listening::new((&self.shards, &self.ears), self.now(), &bell);
        let found = reads.read(&listening).await;
        let Some(rest) = Rest::of(listening.into_noted()) else {
            return (found, None);
        };
        let remains = self.remains(&rest).await;
        (found, remains.then_some(rest))
    }

    /// Whether what `rest` is of still reads the same: whoever asks misses no
    /// change that was answered before.
    pub async fn remains(&self, rest: &Rest) -> bool {
        rest.remains((&self.shards, &self.ears)).await
    }

    /// The time by the clock of the shards.
    pub(crate) fn now(&self) -> Deadline {
        self.shards.now()
    }

    /// Waits until `listener` is woken, or `length` passed.
    pub(crate) async fn wait(&self, listener: &Notify, length: Duration) {
        let woken = pin!(listener.notified());
        let passed = pin!(self.shards.pause(length));
        match select(woken, passed).await {
            Either::Left(((), _)) | Either::Right(((), _)) => {}
        }
    }

    /// What is kept of `ask`, for `listener` to be woken once it changed.
    pub(crate) fn follow(
        &self,
        ask: Q::Ask,
        listener: &Arc<Notify>,
    ) -> Arc<Kept<Q::Ask, Q::Answer>> {
        let kept = kept_of(&mut self.kept.lock(), ask);
        kept.bell.add(listener);
        kept
    }

    /// An answer of `kept` that stands at `moment`, or, if somebody was told
    /// of a newer one, that: what it rests on stood when it was made.
    pub(crate) async fn at(
        &self,
        kept: &Kept<Q::Ask, Q::Answer>,
        moment: Deadline,
    ) -> Arc<Run<Q::Answer>> {
        loop {
            let newest = kept.newest();
            if let Some(newest) = &newest
                && self.stands(newest, moment).await
            {
                return Arc::clone(newest);
            }
            let _turn = kept.turn.lock().await;
            // Somebody else may have asked it meanwhile.
            if !is_same(newest.as_ref(), kept.newest().as_ref()) {
                continue;
            }
            let run = self.run(kept, moment, newest.as_deref()).await;
            *kept.newest.lock() = Some(Arc::clone(&run));
            return run;
        }
    }

    /// Whether `run` stands at `moment`, by what the leaders say that it rests
    /// on.
    async fn stands(&self, run: &Run<Q::Answer>, moment: Deadline) -> bool {
        if run.until.is_some_and(|until| moment >= until) {
            return false;
        }
        let watches = run.watches.iter();
        let mut unheard = Vec::new();
        for watch in watches {
            match watch.standing(moment) {
                Standing::Stands => {}
                Standing::Over => return false,
                Standing::Unheard => unheard.push(watch),
            }
        }
        let hearing = unheard
            .iter()
            .map(|watch| self.ears.hear(&self.shards, watch, moment));
        let mut hearing = hearing.collect::<FuturesUnordered<_>>();
        while hearing.next().await.is_some() {}
        unheard
            .iter()
            .all(|watch| watch.standing(moment) == Standing::Stands)
    }

    /// Asks the question of `kept` as of `moment`, or later when it is not to
    /// be asked again so soon after `last`.
    async fn run(
        &self,
        kept: &Kept<Q::Ask, Q::Answer>,
        moment: Deadline,
        last: Option<&Run<Q::Answer>>,
    ) -> Arc<Run<Q::Answer>> {
        let shards = &self.shards;
        let mut moment = moment;
        if let Some(last) = last {
            let rest = last.rested.since(shards.now());
            if !rest.is_zero() {
                shards.pause(rest).await;
                moment = moment.max(shards.now());
            }
        }
        let mut pause = FIRST_PAUSE;
        loop {
            let begun = shards.now();
            let listening = Listening::new((shards, &self.ears), moment, &kept.bell);
            let found = self.source.answer(&kept.ask, &listening).await;
            if let Ok(found) = found {
                let took = (begun, shards.now());
                return Arc::new(Run::new(found, moment, listening.into_noted(), took));
            }
            drop(listening);
            shards.pause(pause).await;
            pause = pause.saturating_mul(2).min(MOST_PAUSE);
            moment = moment.max(shards.now());
        }
    }
}

/// What is kept of `ask` among `all`, from now on.
fn kept_of<K: Clone + Eq + Hash, A>(all: &mut AllKept<K, A>, ask: K) -> Arc<Kept<K, A>> {
    all.get(&ask).and_then(Weak::upgrade).unwrap_or_else(|| {
        all.retain(|_, kept| kept.strong_count() > 0);
        let kept = Arc::new(Kept::new(ask.clone()));
        let _former = all.insert(ask, Arc::downgrade(&kept));
        kept
    })
}

fn is_same<T>(one: Option<&Arc<T>>, other: Option<&Arc<T>>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => Arc::ptr_eq(one, other),
        (None, None) => true,
        _ => false,
    }
}

/// A question that somebody follows.
#[derive(Debug)]
pub(crate) struct Kept<K, A> {
    ask: K,
    bell: Arc<Bell>,
    newest: Mutex<Option<Arc<Run<A>>>>,
    /// Held by whoever has it answered again.
    turn: tokio::sync::Mutex<()>,
}

impl<K, A> Kept<K, A> {
    fn new(ask: K) -> Self {
        Self {
            ask,
            bell: Arc::default(),
            newest: Mutex::new(None),
            turn: tokio::sync::Mutex::new(()),
        }
    }

    pub(crate) const fn ask(&self) -> &K {
        &self.ask
    }

    fn newest(&self) -> Option<Arc<Run<A>>> {
        self.newest.lock().clone()
    }
}

/// An answer as of a moment, and what it rests on.
#[derive(Debug)]
pub(crate) struct Run<A> {
    made: Deadline,
    answer: A,
    watches: Vec<Watch>,
    /// The first moment at which it is not good any more, though nothing that
    /// is watched changes.
    until: Option<Deadline>,
    /// When it may be asked again.
    rested: Deadline,
}

impl<A> Run<A> {
    /// What was `found` as of `made`, which rests on what was `noted`. It took
    /// from `begun` to `ended`.
    fn new(
        found: Found<A>,
        made: Deadline,
        noted: Noted,
        (begun, ended): (Deadline, Deadline),
    ) -> Self {
        let (watches, extent, gone) = noted.into_parts();
        let unwatched = match extent {
            Watched::All => None,
            Watched::Some => Some(UNWATCHED),
        };
        let within = [found.within, unwatched].into_iter().flatten().min();
        let within = within.map(|within| made.after(within));
        let rest = ended.since(begun).saturating_mul(REST).min(MOST_REST);
        Self {
            made,
            answer: found.answer,
            watches,
            until: [gone, within].into_iter().flatten().min(),
            rested: ended.after(rest),
        }
    }

    pub(crate) const fn made(&self) -> Deadline {
        self.made
    }

    pub(crate) const fn answer(&self) -> &A {
        &self.answer
    }

    /// The first moment at which it may be another, once that is known.
    pub(crate) fn end(&self) -> Option<Deadline> {
        let ends = self.watches.iter();
        let ends = ends.filter_map(Watch::end);
        ends.chain(self.until).min()
    }

    /// The last moment at which it is known to stand.
    pub(crate) fn through(&self) -> Deadline {
        let through = self.watches.iter();
        let through = through.map(Watch::through);
        let until = self.until.map(Deadline::before);
        // One that rests on nothing stands forever.
        through.chain(until).min().unwrap_or(Deadline::MAX)
    }

    /// The last moment of which a leader told all that it rests on.
    pub(crate) fn quiet(&self) -> Deadline {
        let quiet = self.watches.iter().map(Watch::quiet);
        quiet.max().unwrap_or(self.made)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{AllKept, kept_of};

    #[test]
    fn what_nobody_follows_is_kept_no_longer() {
        let mut all = AllKept::<_, ()>::new();
        let one = kept_of(&mut all, "one");
        assert!(Arc::ptr_eq(&one, &kept_of(&mut all, "one")));
        let _two = kept_of(&mut all, "two");
        assert_eq!(all.len(), 2);
        drop(one);
        let _three = kept_of(&mut all, "three");
        assert_eq!(all.len(), 2, "the first is gone");
    }
}
