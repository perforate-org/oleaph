//! What a node hears from those that watch what it read, on all shards.

mod contests;
mod doubts;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::mem;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::future::select;
use futures_util::stream::FuturesUnordered;
use oleaph_client::{
    Attended, Findings, Heed, Kept, Live, MOST_LEFT, Read, Reply, Shards, Told, Trusting, Voice,
    What,
};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Reads};
use oleaph_watches::{Heard, Holder, Number, Placed, Reign};
use parking_lot::Mutex;
use tokio::sync::Notify;

use self::contests::Contests;
use self::doubts::Doubts;
use crate::ear::{Bell, Ear, PATIENCE, Post, Standing};

/// How long whoever watches waits for a change before it says that there was
/// none.
const WITHIN: Duration = Duration::from_secs(3);

/// How long an ear of no use is kept. Whoever it hears forgets the node soon
/// after.
const IDLE: Duration = Duration::from_secs(10);

/// How far a member may be behind. It counts as one that does not answer once it
/// is further, so an answer stands for 20 seconds at most without it: as long
/// as one that nobody follows may be old.
pub(crate) const BEHIND: Duration = Duration::from_secs(15);

/// How long to wait before one that did not answer is asked again.
const PAUSE: Duration = Duration::from_millis(100);

/// How long to wait before one is asked again for a moment at which a
/// transaction may still commit.
const OPEN: Duration = Duration::from_millis(5);

/// What a node hears from those that watch what it read.
#[derive(Debug)]
pub(crate) struct Ears {
    holder: Holder,
    numbers: AtomicU64,
    by_shard: Mutex<BTreeMap<ShardId, Sides>>,
    /// Those that nobody listens with yet.
    new: Mutex<Vec<Arc<Ear>>>,
    has_new: Notify,
    doubts: Doubts,
    contests: Arc<Contests>,
}

/// What is heard of one shard.
#[derive(Debug, Default)]
struct Sides {
    ears: BTreeMap<Voice, Arc<Ear>>,
    /// The reads that are on their way, each as of when, and what rings once
    /// it may read otherwise: nobody knows yet who watches them.
    reading: BTreeMap<Number, (Deadline, Arc<Bell>)>,
}

/// What was read is watched by each of these: by its leader, or by as many
/// members as one honest one takes. So it is the same only once all of them say
/// so, and may be another once one does.
#[derive(Debug)]
pub(crate) struct Watch {
    posts: Vec<Post>,
    contests: Arc<Contests>,
}

impl Watch {
    /// Whether what it looks at stands at `moment`.
    pub(crate) fn standing(&self, moment: Deadline) -> Standing {
        let mut all = Standing::Stands;
        for post in &self.posts {
            match post.standing(moment) {
                Standing::Stands => {}
                Standing::Over => return Standing::Over,
                Standing::Unheard => all = Standing::Unheard,
            }
        }
        all
    }

    /// The first moment at which that may read otherwise, once it is known.
    pub(crate) fn end(&self) -> Option<Deadline> {
        self.posts.iter().filter_map(Post::end).min()
    }

    /// The last moment at which it is known to stand.
    pub(crate) fn through(&self) -> Deadline {
        let through = self.posts.iter().map(Post::through).min();
        through.unwrap_or(Deadline::ZERO)
    }

    /// The last moment of which those who watch told all.
    pub(crate) fn quiet(&self) -> Deadline {
        let quiet = self.posts.iter().map(Post::quiet).min();
        quiet.unwrap_or(Deadline::ZERO)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.contests.take(mem::take(&mut self.posts));
    }
}

/// What a read came to.
#[derive(Debug)]
pub(crate) enum Came {
    /// This, which `watch` watches, if somebody does. Some of it may be gone
    /// at `until` though nothing changes.
    Found {
        findings: Findings,
        until: Option<Deadline>,
        watch: Option<Watch>,
    },
    /// It found nothing out, and this says why.
    Nothing(Reply),
}

/// A read on its way.
#[derive(Debug)]
struct Reading<'ears> {
    ears: &'ears Ears,
    shard: ShardId,
    number: Number,
    /// Of those that hear of the shard, the ones that go on to hear of this.
    kept: Vec<Arc<Ear>>,
}

impl Reading<'_> {
    /// Those of `voices` watch what was read, `now`: what each is asked for.
    fn watched_by(&mut self, voices: impl Iterator<Item = Voice>, now: Deadline) -> Vec<Arc<Ear>> {
        let mut all = self.ears.by_shard.lock();
        let sides = all.entry(self.shard).or_default();
        for voice in voices {
            let ear = sides.ears.entry(voice).or_insert_with(|| {
                let ear = self.ears.added((self.shard, voice), now);
                // Whatever is said of them comes after this.
                let reading = sides.reading.iter();
                reading.for_each(|(number, (made, bell))| ear.expect(*number, *made, bell));
                ear
            });
            self.kept.push(Arc::clone(ear));
        }
        drop(all);
        self.kept.clone()
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut all = self.ears.by_shard.lock();
        if let Some(sides) = all.get_mut(&self.shard) {
            let _read = sides.reading.remove(&self.number);
            let is_kept = |ear: &Arc<Ear>| self.kept.iter().any(|kept| Arc::ptr_eq(kept, ear));
            for ear in sides.ears.values().filter(|ear| !is_kept(ear)) {
                ear.leave(self.number);
            }
            if sides.is_empty() {
                let _none = all.remove(&self.shard);
            }
        }
    }
}

impl Sides {
    fn is_empty(&self) -> bool {
        self.ears.is_empty() && self.reading.is_empty()
    }
}

impl Ears {
    /// Those that hear of nothing yet.
    ///
    /// # Errors
    ///
    /// When the system gives no random number to go by.
    pub(crate) fn new() -> io::Result<Self> {
        let mut name = [0; 16];
        getrandom::fill(&mut name).map_err(io::Error::other)?;
        Ok(Self {
            holder: Holder::new(u128::from_le_bytes(name)),
            numbers: AtomicU64::new(0),
            by_shard: Mutex::default(),
            new: Mutex::default(),
            has_new: Notify::new(),
            doubts: Doubts::default(),
            contests: Arc::default(),
        })
    }

    /// Listens to those that watch on `shards`, for as long as it is polled.
    /// Without it what changed is heard only as somebody asks for a moment
    /// ([`Self::hear`]).
    pub(crate) async fn listen(&self, shards: &impl Shards) {
        let mut listening = FuturesUnordered::new();
        loop {
            let new = mem::take(&mut *self.new.lock());
            listening.extend(new.into_iter().map(|ear| self.listen_to(shards, ear)));
            let added = pin!(self.has_new.notified());
            if listening.is_empty() {
                added.await;
            } else {
                let _either = select(added, listening.next()).await;
            }
        }
    }

    /// Asks whom `ear` hears for changes until that is of no use.
    async fn listen_to(&self, shards: &impl Shards, ear: Arc<Ear>) {
        while !self.retires(&ear, shards.now()) {
            let past = match ear.voice() {
                Voice::Leader => Deadline::ZERO,
                // One that is behind the others does not know what changed: it
                // does not answer then.
                Voice::Member(_) | _ => shards.now().ago(BEHIND),
            };
            let heed = |heard| Heed::new(heard, past).waiting(WITHIN);
            if !self.ask(shards, &ear, heed).await {
                shards.pause(PAUSE).await;
            }
            self.contests.settle(&self.doubts, shards.now());
        }
    }

    /// Whether `ear` is of no use at `now`, and forgotten.
    fn retires(&self, ear: &Ear, now: Deadline) -> bool {
        let mut all = self.by_shard.lock();
        let is_idle = ear.is_idle(IDLE, now);
        if is_idle && let Some(sides) = all.get_mut(&ear.shard()) {
            let _ear = sides.ears.remove(&ear.voice());
            if sides.is_empty() {
                let _none = all.remove(&ear.shard());
            }
        }
        is_idle
    }

    /// Asks whom `ear` hears for changes, with what `heed` makes of those that
    /// were heard: whether it answered.
    async fn ask(
        &self,
        shards: &impl Shards,
        ear: &Ear,
        heed: impl FnOnce((Reign, Heard)) -> Heed + Send,
    ) -> bool {
        let question = ear.ask(MOST_LEFT);
        let heed = question.heed(heed);
        let live = Live::heed(self.holder, heed);
        let nobody = BTreeSet::new();
        let trusting = match ear.voice() {
            Voice::Member(node) => Trusting::Member(node),
            Voice::Leader | _ => Trusting::Shard(&nobody),
        };
        let attended = shards.attend(ear.shard(), live, trusting).await;
        if let Some(Attended::By(mut told)) = attended
            && let Some((_, told)) = told.pop()
            && let (reign, What::Changes(changes)) = told.into_parts()
        {
            question.answered(reign, &changes);
            true
        } else {
            drop(question);
            ear.missed(shards.now());
            false
        }
    }

    /// Asks those that watch what `watch` looks at until all of them told
    /// whether it stands at `moment`, or one that it does not.
    pub(crate) async fn hear(&self, shards: &impl Shards, watch: &Watch, moment: Deadline) {
        let unheard = watch.posts.iter();
        let unheard = unheard.filter(|post| post.standing(moment) == Standing::Unheard);
        let hearing = unheard.map(|post| self.hear_from(shards, post, moment));
        let mut hearing = hearing.collect::<FuturesUnordered<_>>();
        while watch.standing(moment) == Standing::Unheard {
            let Some(()) = hearing.next().await else {
                return;
            };
        }
    }

    /// Asks whoever has `post` until it told whether what it watches stands at
    /// `moment`. A member that never tells may lie: others are to say it.
    async fn hear_from(&self, shards: &impl Shards, post: &Post, moment: Deadline) {
        let begun = &OnceLock::new();
        let asks = |ear| async move {
            let since = *begun.get_or_init(|| shards.now());
            let heed = |heard| Heed::new(heard, moment);
            let is_answered = self.ask(shards, ear, heed).await;
            let pause = if is_answered { OPEN } else { PAUSE };
            let is_late = shards.now().since(since) >= PATIENCE;
            let is_unheard = post.standing(moment) == Standing::Unheard;
            // What one watches that does not answer is over by itself.
            let is_evasive = is_late && (is_unheard || !is_answered);
            if is_evasive && post.voice() != Voice::Leader {
                self.evaded(post, shards.now());
            } else if is_unheard {
                shards.pause(pause).await;
            }
        };
        post.settle(moment, asks).await;
    }

    /// Whether what `watch` looks at is what it was, by the word of all who
    /// watch it, given once this is called: no change that was answered by
    /// then is missed.
    pub(crate) async fn remains(&self, shards: &impl Shards, watch: &Watch) -> bool {
        let posts = watch.posts.iter();
        let mut all = posts
            .map(|post| self.remains_at(shards, post))
            .collect::<FuturesUnordered<_>>();
        while let Some(remains) = all.next().await {
            if !remains {
                return false;
            }
        }
        true
    }

    /// The same, by the word of whoever has `post`. A member that does not
    /// answer is not waited for again.
    async fn remains_at(&self, shards: &impl Shards, post: &Post) -> bool {
        let asks = |ear, past: Option<Deadline>| async move {
            if past.is_some() {
                shards.pause(OPEN).await;
            }
            let heed = |heard| Heed::applied(heard, past);
            let is_answered = self.ask(shards, ear, heed).await;
            if !is_answered && post.voice() != Voice::Leader {
                self.evaded(post, shards.now());
            }
            is_answered
        };
        post.remains(asks).await
    }

    /// Whoever has `post` did not tell by `now` whether what it watches stands.
    fn evaded(&self, post: &Post, now: Deadline) {
        self.doubts.evades(post.voice(), now);
        post.changed();
    }

    /// Reads `read` on `shard`, as of the moment of it, by the word of those
    /// that `reads` says, who watch it from then on: what is said of it rings
    /// `bell`. `None` when they did not answer.
    pub(crate) async fn read(
        &self,
        shards: &impl Shards,
        (shard, read, reads): (ShardId, Read, Reads),
        bell: &Arc<Bell>,
    ) -> Option<Came> {
        let now = shards.now();
        self.contests.settle(&self.doubts, now);
        let doubted = self.doubts.last(now);
        let trusting = match reads {
            Reads::OneNode => Trusting::Beside,
            Reads::Agreed | _ => Trusting::Shard(&doubted),
        };
        let number = Number::new(self.numbers.fetch_add(1, Ordering::Relaxed));
        let mut reading = self.begun(shard, number, (read.moment(), bell));
        let live = Live::read(self.holder, number, read);
        let told = match shards.attend(shard, live, trusting).await? {
            Attended::By(told) => told,
            Attended::Unwatched(reply) => return Some(Came::Nothing(reply)),
            _ => return None,
        };
        let ears = reading.watched_by(told.iter().map(|(voice, _)| *voice), shards.now());
        let posts = ears.into_iter().map(|ear| Post::new(ear, number));
        let watch = Watch {
            posts: posts.collect(),
            contests: Arc::clone(&self.contests),
        };
        Some(kept(watch, told))
    }

    /// Hears of `number`, which is about to be read on `shard`, as of `made`.
    fn begun(
        &self,
        shard: ShardId,
        number: Number,
        (made, bell): (Deadline, &Arc<Bell>),
    ) -> Reading<'_> {
        let mut all = self.by_shard.lock();
        let sides = all.entry(shard).or_default();
        let _new = sides.reading.insert(number, (made, Arc::clone(bell)));
        for ear in sides.ears.values() {
            ear.expect(number, made, bell);
        }
        drop(all);
        Reading {
            ears: self,
            shard,
            number,
            kept: Vec::new(),
        }
    }

    /// A new ear, of `place`, to be listened with.
    fn added(&self, place: (ShardId, Voice), now: Deadline) -> Arc<Ear> {
        let ear = Arc::new(Ear::new(place, now));
        self.new.lock().push(Arc::clone(&ear));
        self.has_new.notify_one();
        ear
    }
}

/// What `all` that have the posts of `watch` told, each in turn.
fn kept(watch: Watch, all: Vec<(Voice, Told)>) -> Came {
    let nothing = || Came::Nothing(Reply::Failed("nothing was found".to_owned()));
    let mut found = None;
    let mut watch = Some(watch);
    for (at, (_, told)) in all.into_iter().enumerate() {
        let (reign, What::Kept(said)) = told.into_parts() else {
            return nothing();
        };
        if let Some(post) = watch.as_ref().and_then(|watch| watch.posts.get(at)) {
            match said.placed {
                Placed::Watching => post.placed(reign),
                Placed::Changed => post.changed(),
                Placed::Full | _ => watch = None,
            }
        }
        found = Some(said);
    }
    found.map_or_else(
        nothing,
        |Kept {
             until, findings, ..
         }| Came::Found {
            findings,
            until,
            watch,
        },
    )
}

#[cfg(test)]
mod tests;
