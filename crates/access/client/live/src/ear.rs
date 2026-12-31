//! What a node heard from one that watches what it read on a shard: its leader,
//! or a member of its committee.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::Duration;

use oleaph_client::{Applied, Changes, Heed, Voice};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Version};
use oleaph_watches::{Heard, Number, Reign};
use parking_lot::Mutex;
use tokio::sync::Notify;

/// How long a leader may be out of reach before what it watched is taken to
/// have changed: what was read there may be on another shard by now.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);

/// How many times it is asked whether what was read is still so, while a
/// transaction may have changed it.
const MOST_LOOKS: usize = 8;

/// What was heard of a leader that never told anything.
const NONE_HEARD: (Reign, Heard) = (Reign::new(0), Heard::new(0));

/// Somebody who is told that something changed.
pub trait Hears: fmt::Debug + Send + Sync {
    /// What they mind may be another now. They are not to wait here.
    fn changed(&self);
}

impl Hears for Notify {
    fn changed(&self) {
        self.notify_one();
    }
}

/// Rings for whoever follows an answer.
#[derive(Debug, Default)]
pub(crate) struct Bell(Mutex<Vec<Weak<dyn Hears>>>);

impl Bell {
    /// One that rings for `hears`.
    pub(crate) fn of(hears: Weak<dyn Hears>) -> Self {
        Self(Mutex::new(vec![hears]))
    }

    /// Rings `listener` too from now on, as long as there is one.
    pub(crate) fn add(&self, listener: &Arc<Notify>) {
        let mut listeners = self.0.lock();
        listeners.retain(|other| other.strong_count() > 0);
        let listener = Arc::downgrade(listener);
        listeners.push(listener);
    }

    /// Wakes each listener, or has it not fall asleep.
    pub(crate) fn ring(&self) {
        let listeners: Vec<_> = self.0.lock().iter().filter_map(Weak::upgrade).collect();
        for listener in listeners {
            listener.changed();
        }
    }
}

/// Whether what was read stands at a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// It does.
    Stands,
    /// It may not.
    Over,
    /// The leader has not said so far.
    Unheard,
}

/// What the leader of one shard told, and is to be told.
#[derive(Debug)]
pub(crate) struct Ear {
    shard: ShardId,
    voice: Voice,
    heard: Mutex<State>,
    /// Held by whoever asks the leader for a moment, so that the others ask
    /// for theirs only if that did not tell them as well.
    asking: tokio::sync::Mutex<()>,
    /// The same, of those that ask whether something is still so.
    looking: tokio::sync::Mutex<()>,
}

#[derive(Debug)]
struct State {
    /// The reign that the leader told last, the words of it that were heard,
    /// and the moment up to which there are no others.
    reign: Option<(Reign, Heard)>,
    quiet: Deadline,
    /// How many times the leader was asked, and which of these told of the
    /// reign first.
    asked: Turn,
    told: Turn,
    /// The last question that was answered, and what had applied by then.
    latest: (Turn, Applied),
    watches: BTreeMap<Number, Watch>,
    /// Those of `watches` that another reign than the last told has.
    elsewhere: BTreeSet<Number>,
    /// What the leader need not watch any more, and does not know yet.
    left: Vec<Number>,
    /// Since when the leader has not answered.
    silent: Option<Deadline>,
    /// When it was of use last.
    used: Deadline,
}

/// The place of a question to a leader among all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) struct Turn(u64);

#[derive(Debug)]
struct Watch {
    /// When it was read as of.
    made: Deadline,
    /// The reign that watches it, and the last question asked before that
    /// was known; `None` before.
    placed: Option<(Reign, Turn)>,
    /// The first moment at which it may read otherwise, once there is one.
    end: Option<Deadline>,
    bell: Arc<Bell>,
}

impl Watch {
    /// Ends it at `end`, if it did not before.
    fn end(&mut self, end: Deadline) {
        let end = end.max(self.made.next());
        self.end = Some(self.end.map_or(end, |before| before.min(end)));
    }
}

/// What to ask the leader.
#[derive(Debug)]
pub(crate) struct Question<'ear> {
    ear: &'ear Ear,
    turn: Turn,
    heard: (Reign, Heard),
    left: Vec<Number>,
}

impl Question<'_> {
    /// What `made` makes of the words that were heard, with the watches to
    /// give up.
    pub(crate) fn heed(&self, made: impl FnOnce((Reign, Heard)) -> Heed) -> Heed {
        made(self.heard).leaving(self.left.clone())
    }

    /// The leader answered with `changes`, of `reign`.
    pub(crate) fn answered(mut self, reign: Reign, changes: &Changes) {
        self.left.clear();
        let rung = self.ear.heard.lock().hear((self.turn, reign), changes);
        ring(&rung);
    }
}

impl Drop for Question<'_> {
    /// Without an answer, the leader may not know what to give up.
    fn drop(&mut self) {
        if !self.left.is_empty() {
            self.ear.heard.lock().left.append(&mut self.left);
        }
    }
}

/// A watch that one was asked for, who is told to give it up once this is
/// dropped.
#[derive(Debug)]
pub(crate) struct Post {
    ear: Arc<Ear>,
    number: Number,
}

impl Post {
    /// What `ear` hears of `number`.
    pub(crate) const fn new(ear: Arc<Ear>, number: Number) -> Self {
        Self { ear, number }
    }

    /// Who watches.
    pub(crate) fn voice(&self) -> Voice {
        self.ear.voice
    }

    /// See [`Ear::settle`].
    pub(crate) async fn settle<'post, F>(
        &'post self,
        moment: Deadline,
        asks: impl Fn(&'post Ear) -> F + Send + Sync,
    ) where
        F: Future<Output = ()> + Send,
    {
        let ear = &*self.ear;
        ear.settle(self.number, moment, || asks(ear)).await;
    }

    /// See [`Ear::remains`].
    pub(crate) async fn remains<'post, F>(
        &'post self,
        asks: impl Fn(&'post Ear, Option<Deadline>) -> F + Send + Sync,
    ) -> bool
    where
        F: Future<Output = bool> + Send,
    {
        let ear = &*self.ear;
        ear.remains(self.number, |past| asks(ear, past)).await
    }

    /// See [`Ear::placed`].
    pub(crate) fn placed(&self, reign: Reign) {
        self.ear.placed(self.number, reign);
    }

    /// See [`Ear::changed`].
    pub(crate) fn changed(&self) {
        self.ear.changed(self.number);
    }

    /// See [`Ear::standing`].
    pub(crate) fn standing(&self, moment: Deadline) -> Standing {
        self.ear.standing(self.number, moment)
    }

    /// See [`Ear::end`].
    pub(crate) fn end(&self) -> Option<Deadline> {
        self.ear.end(self.number)
    }

    /// See [`Ear::through`].
    pub(crate) fn through(&self) -> Deadline {
        self.ear.through(self.number)
    }

    /// See [`Ear::quiet`].
    pub(crate) fn quiet(&self) -> Deadline {
        self.ear.quiet()
    }
}

impl Drop for Post {
    fn drop(&mut self) {
        self.ear.leave(self.number);
    }
}

impl Ear {
    pub(crate) fn new((shard, voice): (ShardId, Voice), now: Deadline) -> Self {
        let state = State {
            reign: None,
            quiet: Deadline::ZERO,
            asked: Turn::default(),
            told: Turn::default(),
            latest: (Turn::default(), Applied::Through(Version::ZERO)),
            watches: BTreeMap::new(),
            elsewhere: BTreeSet::new(),
            left: Vec::new(),
            silent: None,
            used: now,
        };
        Self {
            shard,
            voice,
            heard: Mutex::new(state),
            asking: tokio::sync::Mutex::new(()),
            looking: tokio::sync::Mutex::new(()),
        }
    }

    pub(crate) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Who is heard.
    pub(crate) const fn voice(&self) -> Voice {
        self.voice
    }

    /// Asks the leader, as `asks` does each time, until it told whether what
    /// `number` looks at stands at `moment`: once the others that ask for a
    /// moment are done, which may have been told that as well.
    pub(crate) async fn settle<F>(
        &self,
        number: Number,
        moment: Deadline,
        asks: impl Fn() -> F + Send,
    ) where
        F: Future<Output = ()> + Send,
    {
        let _turn = self.asking.lock().await;
        while self.standing(number, moment) == Standing::Unheard {
            asks().await;
        }
    }

    /// Whether what `number` looks at is what it was, by whoever tells that
    /// once this is called. It is asked as `asks` does, which says whether it
    /// answered: once for all who come before that. It is given the moment by
    /// which something may have applied that the last answer did not tell of,
    /// if there is one.
    pub(crate) async fn remains<F>(
        &self,
        number: Number,
        asks: impl Fn(Option<Deadline>) -> F + Send,
    ) -> bool
    where
        F: Future<Output = bool> + Send,
    {
        let came = self.heard.lock().asked;
        let _turn = self.looking.lock().await;
        for _ in 0..MOST_LOOKS {
            let (latest, is_kept) = self.heard.lock().since(came, number);
            if !is_kept {
                return false;
            }
            let past = match latest {
                Some(Applied::Through(_)) => return true,
                Some(Applied::Open(past)) => Some(past),
                Some(_) | None => None,
            };
            if !asks(past).await {
                return false;
            }
        }
        false
    }

    /// Hears of `number` from now on, which is about to be read as of `made`;
    /// `bell` rings once it may read otherwise.
    pub(crate) fn expect(&self, number: Number, made: Deadline, bell: &Arc<Bell>) {
        let mut state = self.heard.lock();
        let watch = Watch {
            made,
            placed: None,
            end: None,
            bell: Arc::clone(bell),
        };
        let _none = state.watches.insert(number, watch);
    }

    /// The leader watches `number` in `reign`.
    pub(crate) fn placed(&self, number: Number, reign: Reign) {
        let mut state = self.heard.lock();
        let asked = state.asked;
        let is_elsewhere = state.reign.is_none_or(|(last, _)| last != reign);
        if let Some(watch) = state.watches.get_mut(&number) {
            watch.placed = Some((reign, asked));
            if is_elsewhere {
                let _new = state.elsewhere.insert(number);
            }
        }
    }

    /// `number` changed since it was read.
    pub(crate) fn changed(&self, number: Number) {
        if let Some(watch) = self.heard.lock().watches.get_mut(&number) {
            watch.end(Deadline::ZERO);
        }
    }

    /// `number` is of no use any more.
    pub(crate) fn leave(&self, number: Number) {
        let mut state = self.heard.lock();
        let _was = state.elsewhere.remove(&number);
        let _watch = state.watches.remove(&number);
        state.left.push(number);
    }

    /// Whether what `number` looked at stands at `moment`.
    pub(crate) fn standing(&self, number: Number, moment: Deadline) -> Standing {
        let state = self.heard.lock();
        let Some(watch) = state.watches.get(&number) else {
            return Standing::Over;
        };
        match watch.end {
            Some(end) if moment >= end => Standing::Over,
            Some(_) => Standing::Stands,
            None if state.through(watch) >= moment => Standing::Stands,
            None => Standing::Unheard,
        }
    }

    /// The first moment at which `number` may read otherwise, once it is
    /// known.
    pub(crate) fn end(&self, number: Number) -> Option<Deadline> {
        self.heard.lock().watches.get(&number)?.end
    }

    /// The last moment at which `number` is known to stand.
    pub(crate) fn through(&self, number: Number) -> Deadline {
        let state = self.heard.lock();
        state
            .watches
            .get(&number)
            .map_or(Deadline::ZERO, |watch| state.through(watch))
    }

    /// The last moment of which the leader told all.
    pub(crate) fn quiet(&self) -> Deadline {
        self.heard.lock().quiet
    }

    /// What to ask the leader next.
    pub(crate) fn ask(&self, most_left: usize) -> Question<'_> {
        let mut state = self.heard.lock();
        state.asked = Turn(state.asked.0.saturating_add(1));
        let kept = state.left.len().saturating_sub(most_left);
        Question {
            ear: self,
            turn: state.asked,
            heard: state.reign.unwrap_or(NONE_HEARD),
            left: state.left.split_off(kept),
        }
    }

    /// The leader did not answer at `now`. What it watched is over once that
    /// lasted.
    pub(crate) fn missed(&self, now: Deadline) {
        let rung = self.heard.lock().miss(now);
        ring(&rung);
    }

    /// Whether it has been of no use for `long` at `now`.
    pub(crate) fn is_idle(&self, long: Duration, now: Deadline) -> bool {
        let mut state = self.heard.lock();
        // One that is on its way may turn out to be watched by others.
        if state.watches.values().any(|watch| watch.placed.is_some()) {
            state.used = state.used.max(now);
        }
        state.watches.is_empty() && now.since(state.used) >= long
    }
}

impl State {
    /// What to ring once `changes`, of `reign`, answered the question of
    /// `turn`.
    fn hear(&mut self, (turn, reign): (Turn, Reign), changes: &Changes) -> Vec<Arc<Bell>> {
        self.silent = None;
        let mut rung = Vec::new();
        match self.reign {
            Some((last, heard)) if last == reign => {
                self.reign = Some((last, heard.max(changes.heard)));
                self.quiet = self.quiet.max(changes.quiet);
            }
            // Its answer is older than what another leader told since.
            Some(_) if turn < self.told => return rung,
            last => {
                rung = self.leave_for(last.map(|(last, _)| last));
                self.reign = Some((reign, changes.heard));
                self.quiet = changes.quiet;
                self.told = turn;
            }
        }
        if turn > self.latest.0 {
            self.latest = (turn, changes.applied);
        }
        rung.extend(self.settle((reign, turn)));
        for word in &changes.words {
            if let Some(watch) = self.watches.get_mut(&word.number) {
                watch.end(word.moment);
                rung.push(Arc::clone(&watch.bell));
            }
        }
        rung
    }

    /// What had applied by the last question that was asked after `came` and
    /// answered, if there is one; and whether `number` is watched still, and
    /// nothing was told of it.
    fn since(&self, came: Turn, number: Number) -> (Option<Applied>, bool) {
        let (turn, applied) = self.latest;
        let last = self.reign.map(|(last, _)| last);
        let is_kept = self.watches.get(&number).is_some_and(|watch| {
            let placed = watch.placed.map(|(reign, _)| reign);
            watch.end.is_none() && placed.is_some() && (last.is_none() || placed == last)
        });
        ((turn > came).then_some(applied), is_kept)
    }

    /// What to ring when the leader did not answer at `now`.
    fn miss(&mut self, now: Deadline) -> Vec<Arc<Bell>> {
        let since = *self.silent.get_or_insert(now);
        if now.since(since) < PATIENCE {
            return Vec::new();
        }
        self.silent = None;
        let last = self.reign.take().map(|(last, _)| last);
        let mut rung = self.leave_for(last);
        for number in std::mem::take(&mut self.elsewhere) {
            if let Some(watch) = self.watches.get_mut(&number) {
                watch.end(Deadline::ZERO);
                rung.push(Arc::clone(&watch.bell));
            }
        }
        rung
    }

    /// The last moment at which `watch` is known to stand.
    fn through(&self, watch: &Watch) -> Deadline {
        let last = self.reign.map(|(last, _)| last);
        let is_told = watch.placed.map(|(reign, _)| reign) == last && last.is_some();
        let told = if is_told { self.quiet } else { Deadline::ZERO };
        let through = watch.made.max(told);
        watch.end.map_or(through, |end| end.before().min(through))
    }

    /// The reign is not `last` any more: the bells of those that it watched,
    /// which are over.
    fn leave_for(&mut self, last: Option<Reign>) -> Vec<Arc<Bell>> {
        let mut rung = Vec::new();
        for (number, watch) in &mut self.watches {
            let Some((reign, _)) = watch.placed else {
                continue;
            };
            if Some(reign) == last {
                watch.end(self.quiet.next());
                rung.push(Arc::clone(&watch.bell));
            } else {
                let _new = self.elsewhere.insert(*number);
            }
        }
        rung
    }

    /// Ends what was placed in another reign than `reign` before the question
    /// of `turn` was asked, whose leader told of `reign`.
    fn settle(&mut self, (reign, turn): (Reign, Turn)) -> Vec<Arc<Bell>> {
        let mut rung = Vec::new();
        let watches = &mut self.watches;
        self.elsewhere.retain(|number| {
            let Some(watch) = watches.get_mut(number) else {
                return false;
            };
            match watch.placed {
                Some((placed, _)) if placed == reign => false,
                Some((_, asked)) if asked < turn => {
                    watch.end(Deadline::ZERO);
                    rung.push(Arc::clone(&watch.bell));
                    false
                }
                Some(_) | None => true,
            }
        });
        rung
    }
}

fn ring(bells: &[Arc<Bell>]) {
    for bell in bells {
        bell.ring();
    }
}

#[cfg(test)]
mod tests;
