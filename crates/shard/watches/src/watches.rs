//! The watches of a shard, by who asked for them.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{BuildHasher as _, RandomState};
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

use oleaph_graph::{Spot, Spots};
use oleaph_storage::{Deadline, Noted, Span, Version};
use parking_lot::{Mutex, MutexGuard};
use tokio::sync::Notify;

use crate::index::{Index, WatchId};
use crate::reads::Reads;
use crate::recent::{Recent, Touch, Versions};
use crate::results::{Made, Name, Results};
use crate::underway::{Underway, Whose};

/// About how many bytes the watches of a shard take at most.
const MOST_BYTES: usize = 67_108_864;

/// How long a shard watches for a node that it does not hear from.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

/// Who has a shard watch: a node, for as long as it runs. It draws its name
/// at random when it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Holder(u128);

impl Holder {
    /// The holder named `name`.
    #[must_use]
    pub const fn new(name: u128) -> Self {
        Self(name)
    }

    /// Its name.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }
}

/// One watch of a holder's, which numbers them itself and uses no number
/// twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Number(u64);

impl Number {
    /// The watch numbered `number`.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The time that a replica has watched for a holder without a break.
///
/// Two replicas, or one before and after it forgot the holder, never tell the
/// same: what was watched in another reign is not watched any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Reign(u64);

impl Reign {
    /// The reign told as `reign`.
    #[must_use]
    pub const fn new(reign: u64) -> Self {
        Self(reign)
    }

    /// How it is told.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// How many of the words of a reign a holder has heard, from the first on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Heard(u64);

impl Heard {
    /// The first `count`.
    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// How many.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// That what a watch looks at may have changed: the shard watches it no
/// longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Word {
    /// Which watch.
    pub number: Number,
    /// The moment from which it may read otherwise.
    pub moment: Deadline,
}

impl Word {
    /// That what `number` looks at may read otherwise from `moment` on.
    #[must_use]
    pub const fn new(number: Number, moment: Deadline) -> Self {
        Self { number, moment }
    }
}

/// What a replica has to say to a holder.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Words {
    /// Since when it watches for it.
    pub reign: Reign,
    /// Those that it has not heard, as far as the replica knows.
    pub words: Vec<Word>,
    /// How many it has heard once it has these.
    pub heard: Heard,
}

impl Words {
    /// `words` of `reign`, after which `heard` are heard.
    #[must_use]
    pub const fn new(reign: Reign, words: Vec<Word>, heard: Heard) -> Self {
        Self {
            reign,
            words,
            heard,
        }
    }
}

/// What came of a request to watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Placed {
    /// It is watched.
    Watching,
    /// It may have changed since it was read, so it is not.
    Changed,
    /// It is not: the shard watches as much as it can.
    Full,
}

/// Which versions of a shard a read saw.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Seen<S> {
    /// It saw all up to this one.
    pub at: Version,
    /// The newest there was when it read.
    pub newest: Version,
    /// Tells whether it saw one.
    pub sees: S,
}

impl<S: Fn(Version) -> bool> Seen<S> {
    /// All up to `at`, and those between it and `newest` that `sees` says.
    pub const fn new(at: Version, newest: Version, sees: S) -> Self {
        Self { at, newest, sees }
    }
}

/// Whether a result is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keeping {
    /// It is, or a later one of the same name.
    Kept,
    /// It is not: some of what it was made from changed since, or nobody can
    /// tell.
    Changed,
    /// It is not: it takes more than one result may.
    TooLarge,
}

/// What a replica watches, and for whom, and the results that it keeps for as
/// long as what they were made from does not change.
#[derive(Debug, Default)]
pub struct Watches {
    inner: Mutex<Inner>,
    /// The results that calls work out now.
    underway: Arc<Underway>,
}

#[derive(Debug, Default)]
struct Inner {
    holders: HashMap<Holder, Held>,
    watches: HashMap<WatchId, Watch>,
    keys: Index<Box<[u8]>>,
    spots: Index<Spot>,
    recent: Recent,
    applied: Applied,
    results: Results,
    /// When someone last asked for a result that there was none of, and is
    /// making it: what changes from then on is noted, to tell whether it may
    /// be kept.
    awaited: Option<Deadline>,
    /// About how many bytes the watches take.
    size: usize,
    /// How many reigns and watches there have been.
    counted: u64,
    reigns: RandomState,
}

/// What a replica applied since it watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Applied {
    /// Nothing: its state is what it began with.
    #[default]
    Nothing,
    /// All up to this, the newest.
    Up(Version),
    /// Its state became another, whose version it was not told.
    Unknown,
}

/// What a replica has of a holder.
#[derive(Debug)]
struct Held {
    reign: Reign,
    watches: BTreeMap<Number, WatchId>,
    words: VecDeque<Word>,
    /// How many words came before these.
    heard: Heard,
    /// When it was heard from last.
    last: Deadline,
    bell: Arc<Notify>,
}

#[derive(Debug)]
struct Watch {
    holder: Holder,
    number: Number,
    reads: Reads,
}

impl Watch {
    /// About how many bytes it takes, in the indexes too.
    fn size(&self) -> usize {
        size_of::<Self>().saturating_add(self.reads.room())
    }
}

impl Watches {
    /// Watches for `holder` from now on: what applies after this is compared
    /// with what it asks to be watched. A read whose answer is to be watched
    /// begins after it.
    pub fn hold(&self, holder: Holder, now: Deadline) -> Reign {
        self.inner.lock().held(holder, now).reign
    }

    /// Watches for `holder`, as its `number`, what was read as `seen` tells,
    /// unless some of it changed since. `reign` is what [`Self::hold`] said
    /// before the read.
    pub fn place(
        &self,
        (holder, reign): (Holder, Reign),
        (number, reads): (Number, Reads),
        seen: &Seen<impl Fn(Version) -> bool>,
    ) -> Placed {
        self.inner.lock().place(
            (holder, reign),
            Watch {
                holder,
                number,
                reads,
            },
            seen,
        )
    }

    /// Stops watching what `holder` numbered `numbers`.
    pub fn leave(&self, holder: Holder, numbers: &[Number]) {
        self.inner.lock().leave(holder, numbers);
    }

    /// What `holder`, which heard `heard` of the words of `reign`, has not
    /// heard yet: none may be left.
    pub fn words(&self, holder: Holder, (reign, heard): (Reign, Heard), now: Deadline) -> Words {
        let mut inner = self.inner.lock();
        let held = inner.held(holder, now);
        if held.reign == reign {
            held.hears(heard);
        }
        let words = held.words.iter().copied().collect();
        let told = Words::new(held.reign, words, held.said());
        drop(inner);
        told
    }

    /// What rings once there is a word for `holder` that there was not.
    pub fn bell(&self, holder: Holder, now: Deadline) -> Arc<Notify> {
        Arc::clone(&self.inner.lock().held(holder, now).bell)
    }

    /// The result of `name` that is kept, for one that sees all up to the
    /// version `at` at the moment `now`. One who is told `None` makes it
    /// and has it kept ([`Watches::keep`]).
    /// `seen` is told of one that is found, and what it was made from.
    pub(crate) fn kept(
        &self,
        name: &Name,
        (at, now): (Version, Deadline),
        seen: impl FnOnce(&Reads, &Made),
    ) -> Option<Made> {
        self.inner.lock().kept(name, (at, now), seen)
    }

    /// Who works out the result of `name`, of which there is none, when a call
    /// wants it that sees the version and the moment `seen`.
    pub(crate) fn whose(&self, name: &Name, seen: (Version, Deadline)) -> Whose {
        self.underway.whose(name, seen)
    }

    /// Keeps `made` as the result of `name`, made from `reads`, until some of
    /// that changes.
    pub(crate) fn keep(&self, (name, made): (Name, Made), reads: Arc<Reads>) -> Keeping {
        self.inner.lock().keep((name, made), reads)
    }

    /// Begins to note what `version`, the newest, changes; `None` while there
    /// is no one to tell.
    pub fn noting(&self, version: Version) -> Option<Noting<'_>> {
        self.noting_all(version..=version)
    }

    /// Begins to note what some versions change together, the newest, as
    /// [`Self::noting`] does of one. Whoever read as of some of them only is
    /// taken not to have seen what they changed.
    pub fn noting_all(&self, versions: RangeInclusive<Version>) -> Option<Noting<'_>> {
        let mut inner = self.inner.lock();
        inner.begin(&versions)?;
        Some(Noting {
            inner,
            versions,
            changed: Vec::new(),
        })
    }

    /// About how many bytes the results take.
    #[cfg(test)]
    pub(crate) fn taken(&self) -> usize {
        self.inner.lock().results.taken()
    }

    /// Watches nothing any more, for anyone: the state became another.
    pub fn lose(&self) {
        self.inner.lock().lose();
        self.underway.lose();
    }
}

impl Held {
    /// Forgets the words that were heard, of which there are `heard`.
    fn hears(&mut self, heard: Heard) {
        let more = heard.0.saturating_sub(self.heard.0);
        let more = usize::try_from(more).unwrap_or(usize::MAX);
        let more = more.min(self.words.len());
        let _heard = self.words.drain(..more).count();
        self.heard = Heard(self.heard.0.saturating_add(widened(more)));
    }

    /// How many words there have been.
    fn said(&self) -> Heard {
        Heard(self.heard.0.saturating_add(widened(self.words.len())))
    }
}

fn widened(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

impl Inner {
    /// Begins `versions`, the newest from now on; `None` while there is no one
    /// to tell.
    fn begin(&mut self, versions: &Versions) -> Option<()> {
        self.applied = Applied::Up(*versions.end());
        (!self.is_unheard()).then(|| self.recent.begin(versions))
    }

    /// As [`Watches::lose`].
    fn lose(&mut self) {
        for held in self.holders.values() {
            held.bell.notify_one();
        }
        // Its reigns are hashed by other keys from here on.
        *self = Self {
            applied: Applied::Unknown,
            ..Self::default()
        };
    }

    /// As [`Watches::kept`].
    fn kept(
        &mut self,
        name: &Name,
        (at, now): (Version, Deadline),
        seen: impl FnOnce(&Reads, &Made),
    ) -> Option<Made> {
        let found = self.results.find(name, (at, now), seen);
        if found.is_none() {
            self.awaited = self.awaited.max(Some(now));
        }
        found
    }

    /// What it has of `holder`, heard from `now`.
    fn held(&mut self, holder: Holder, now: Deadline) -> &mut Held {
        self.expire(now);
        let (counted, reigns) = (&mut self.counted, &self.reigns);
        let held = self.holders.entry(holder).or_insert_with(|| {
            *counted = counted.wrapping_add(1);
            Held {
                reign: Reign(reigns.hash_one(*counted)),
                watches: BTreeMap::new(),
                words: VecDeque::new(),
                heard: Heard::default(),
                last: now,
                bell: Arc::default(),
            }
        });
        held.last = held.last.max(now);
        held
    }

    /// Forgets the holders that it has not heard from for long.
    fn expire(&mut self, now: Deadline) {
        let silent = |held: &Held| held.last.after(PATIENCE).has_passed(now);
        let gone = self.holders.extract_if(|_, held| silent(held));
        let gone: Vec<Held> = gone.map(|(_, held)| held).collect();
        for id in gone.iter().flat_map(|held| held.watches.values()) {
            let _watch = self.take(*id);
        }
        let is_over = |at: Deadline| at.after(PATIENCE).has_passed(now);
        if self.awaited.is_some_and(is_over) {
            self.awaited = None;
        }
        if self.is_unheard() {
            self.recent = Recent::default();
        }
    }

    fn place(
        &mut self,
        (holder, reign): (Holder, Reign),
        watch: Watch,
        seen: &Seen<impl Fn(Version) -> bool>,
    ) -> Placed {
        let size = watch.size();
        if self.size.saturating_add(size) > MOST_BYTES {
            return Placed::Full;
        }
        let held = self.holders.get_mut(&holder);
        let Some(held) = held.filter(|held| held.reign == reign) else {
            return Placed::Changed;
        };
        let is_known = self.recent.has_past(seen.at, seen.newest);
        if !is_known || self.recent.changed(&watch.reads, seen.at, &seen.sees) {
            return Placed::Changed;
        }
        self.counted = self.counted.wrapping_add(1);
        let id = WatchId::new(self.counted);
        let former = held.watches.insert(watch.number, id);
        self.keys.add(id, watch.reads.looked_keys());
        self.spots.add(id, watch.reads.looked_spots());
        self.size = self.size.saturating_add(size);
        let _new = self.watches.insert(id, watch);
        if let Some(former) = former {
            let _watch = self.take(former);
        }
        Placed::Watching
    }

    /// As [`Watches::leave`].
    fn leave(&mut self, holder: Holder, numbers: &[Number]) {
        for number in numbers {
            let held = self.holders.get_mut(&holder);
            if let Some(id) = held.and_then(|held| held.watches.remove(number)) {
                let _watch = self.take(id);
            }
        }
    }

    /// Whether there is no one to tell of a change.
    fn is_unheard(&self) -> bool {
        self.holders.is_empty() && self.results.is_empty() && self.awaited.is_none()
    }

    /// As [`Watches::keep`].
    fn keep(&mut self, (name, made): (Name, Made), reads: Arc<Reads>) -> Keeping {
        let Some(size) = Results::room(&name, &made, &reads) else {
            return Keeping::TooLarge;
        };
        let is_known = match self.applied {
            Applied::Nothing => true,
            Applied::Up(newest) => self.recent.has_past(made.at(), newest),
            Applied::Unknown => false,
        };
        if !is_known || self.recent.changed(&reads, made.at(), |_| false) {
            return Keeping::Changed;
        }
        if self.results.has_later(&name, &made) {
            return Keeping::Kept;
        }
        if let Some(former) = self.results.id(&name) {
            self.let_go(former);
        }
        while let Some(least) = self.results.crowded(&name, size) {
            self.let_go(least);
        }
        self.counted = self.counted.wrapping_add(1);
        let id = WatchId::new(self.counted);
        self.keys.add(id, reads.looked_keys());
        self.spots.add(id, reads.looked_spots());
        self.results.keep(id, (name, made), reads, size);
        Keeping::Kept
    }

    /// Lets go of the result `id`, if that is one.
    fn let_go(&mut self, id: WatchId) {
        if let Some(reads) = self.results.let_go(id) {
            self.keys.remove(id, reads.looked_keys());
            self.spots.remove(id, reads.looked_spots());
        }
    }

    /// Keeps that `versions`, the newest, changed what `touch` tells, and adds
    /// the watches that look at some of that to `changed`.
    fn touch(&mut self, versions: Versions, touch: Touch, changed: &mut Vec<WatchId>) {
        match &touch {
            Touch::Key(key) => self.keys.at(key, changed),
            Touch::Keys(keys) => self.keys.within(keys, changed),
            Touch::Spots(spots) => self.spots.within(spots, changed),
        }
        self.recent.push(versions, touch);
    }

    /// Takes the watch `id` out, but for what its holder knows of it.
    fn take(&mut self, id: WatchId) -> Option<Watch> {
        let watch = self.watches.remove(&id)?;
        self.keys.remove(id, watch.reads.looked_keys());
        self.spots.remove(id, watch.reads.looked_spots());
        self.size = self.size.saturating_sub(watch.size());
        Some(watch)
    }

    /// Lets go of the result `id`, or tells whoever has the watch `id` that what it looks at may read
    /// otherwise from `moment` on.
    fn tell(&mut self, id: WatchId, moment: Deadline) {
        self.let_go(id);
        let Some(watch) = self.take(id) else {
            return;
        };
        if let Some(held) = self.holders.get_mut(&watch.holder) {
            let _id = held.watches.remove(&watch.number);
            held.words.push_back(Word::new(watch.number, moment));
            held.bell.notify_one();
        }
    }
}

/// A replica that a node which keeps answers up to date may ask.
pub trait Watched {
    /// What this replica watches for such nodes; `None` when it cannot be
    /// asked to: its word alone is not to be believed.
    fn watches(&self) -> Option<Arc<Watches>> {
        None
    }
}

impl<T: Watched + ?Sized> Watched for Arc<T> {
    fn watches(&self) -> Option<Arc<Watches>> {
        T::watches(self)
    }
}

/// Notes what the newest versions change. Nothing is watched while there is one.
#[derive(Debug)]
pub struct Noting<'w> {
    inner: MutexGuard<'w, Inner>,
    versions: Versions,
    /// The watches that look at what changed, each once or more.
    changed: Vec<WatchId>,
}

impl Noting<'_> {
    /// Notes that it changed what `noted` tells, if that is some keys.
    pub fn noted(&mut self, noted: Noted<'_>) {
        match noted {
            Noted::Key(key, _) | Noted::Wrote(key) => self.key(key),
            Noted::Handed(span) => self.span(span),
            Noted::Forgot(..)
            | Noted::Took(..)
            | Noted::Txn(_)
            | Noted::Moment(_)
            | Noted::Partition(_)
            | Noted::Published(..)
            | Noted::Burned(_)
            | Noted::Logged(..)
            | _ => {}
        }
    }

    /// Notes that they wrote `key`.
    pub fn key(&mut self, key: &[u8]) {
        self.touch(Touch::Key(key.into()));
    }

    /// Notes that any key of `span` may be another.
    pub fn span(&mut self, span: &Span) {
        self.touch(Touch::Keys(span.into()));
    }

    /// Notes that it changed the graph at `spots`.
    pub fn spots(&mut self, spots: &Spots) {
        self.touch(Touch::Spots(spots.into()));
    }

    fn touch(&mut self, touch: Touch) {
        self.inner
            .touch(self.versions.clone(), touch, &mut self.changed);
    }

    /// Notes that it changed the graph at the spots `touched`, and is
    /// [`Noting::done`] at `moment`; or watches nothing any more if nobody can
    /// tell what it changed.
    pub fn settle(mut self, touched: Option<impl Iterator<Item = Spots>>, moment: Deadline) {
        if let Some(touched) = touched {
            touched.for_each(|spots| self.spots(&spots));
            self.done(moment);
        } else {
            self.inner.lose();
        }
    }

    /// Tells whoever has it watched. What the version changed reads as it
    /// left it from `moment` on.
    pub fn done(self, moment: Deadline) {
        let Self {
            mut inner, changed, ..
        } = self;
        for id in changed {
            inner.tell(id, moment);
        }
        inner.expire(moment);
    }
}

#[cfg(test)]
mod tests;
