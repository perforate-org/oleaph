//! What a node hears from the leaders of all shards that it reads.

use std::collections::BTreeMap;
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::future::{Either, select};
use futures_util::stream::FuturesUnordered;
use oleaph_client::{Call, Heed, Live, MOST_LEFT, Read, Reply, Shards, What};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;
use oleaph_watches::{Heard, Holder, Number, Reign};
use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::ear::{Bell, Ear, Standing};

/// How long a leader waits for a change before it says that there was none.
const WITHIN: Duration = Duration::from_secs(3);

/// How long an ear of no use is kept. A leader forgets the node soon after.
const IDLE: Duration = Duration::from_secs(10);

/// How long to wait before a leader that did not answer is asked again.
const PAUSE: Duration = Duration::from_millis(100);

/// How long to wait before a leader is asked again for a moment at which a
/// transaction may still commit.
const OPEN: Duration = Duration::from_millis(5);

/// What a node hears from the leaders of `shards`.
#[derive(Debug)]
pub struct Ears<S> {
    shards: S,
    holder: Holder,
    numbers: AtomicU64,
    by_shard: Mutex<BTreeMap<ShardId, Arc<Ear>>>,
    /// Those that nobody listens with yet.
    new: Mutex<Vec<Arc<Ear>>>,
    has_new: Notify,
}

/// A watch that the leader of a shard was asked for, and is told to give up
/// once this is dropped.
#[derive(Debug)]
pub(crate) struct Watch {
    ear: Arc<Ear>,
    number: Number,
}

impl Watch {
    /// Whether what it looks at stands at `moment`.
    pub(crate) fn standing(&self, moment: Deadline) -> Standing {
        self.ear.standing(self.number, moment)
    }

    /// The leader watches it in `reign`.
    pub(crate) fn placed(&self, reign: Reign) {
        self.ear.placed(self.number, reign);
    }

    /// What it looks at changed since it was read.
    pub(crate) fn changed(&self) {
        self.ear.changed(self.number);
    }

    /// The first moment at which that may read otherwise, once it is known.
    pub(crate) fn end(&self) -> Option<Deadline> {
        self.ear.end(self.number)
    }

    /// The last moment at which it is known to stand.
    pub(crate) fn through(&self) -> Deadline {
        self.ear.through(self.number)
    }

    /// The last moment of which its leader told all.
    pub(crate) fn quiet(&self) -> Deadline {
        self.ear.quiet()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.ear.leave(self.number);
    }
}

impl<S: Shards> Ears<S> {
    /// Those that hear from the leaders of `shards`, of nothing yet.
    ///
    /// # Errors
    ///
    /// When the system gives no random number to go by.
    pub fn new(shards: S) -> io::Result<Self> {
        let mut name = [0; 16];
        getrandom::fill(&mut name).map_err(io::Error::other)?;
        Ok(Self {
            shards,
            holder: Holder::new(u128::from_le_bytes(name)),
            numbers: AtomicU64::new(0),
            by_shard: Mutex::default(),
            new: Mutex::default(),
            has_new: Notify::new(),
        })
    }

    /// The shards they hear from.
    pub const fn shards(&self) -> &S {
        &self.shards
    }

    /// Listens, for as long as it is polled. Without it what changed is heard
    /// only when somebody asks for a moment.
    pub async fn listen(&self) {
        let mut listening = FuturesUnordered::new();
        loop {
            let new = std::mem::take(&mut *self.new.lock());
            listening.extend(new.into_iter().map(|ear| self.listen_to(ear)));
            let added = pin!(self.has_new.notified());
            if listening.is_empty() {
                added.await;
            } else {
                let _either = select(added, listening.next()).await;
            }
        }
    }

    /// Asks the leader of the shard of `ear` for changes until that is of no
    /// use.
    async fn listen_to(&self, ear: Arc<Ear>) {
        while !self.retires(&ear) {
            let heed = |heard| Heed::new(heard, Deadline::ZERO).waiting(WITHIN);
            if !self.ask(&ear, heed).await {
                self.shards.pause(PAUSE).await;
            }
        }
    }

    /// Whether `ear` is of no use, and forgotten.
    fn retires(&self, ear: &Ear) -> bool {
        let mut ears = self.by_shard.lock();
        let is_idle = ear.is_idle(IDLE, self.shards.now());
        if is_idle {
            let _ear = ears.remove(&ear.shard());
        }
        is_idle
    }

    /// Asks the leader for changes, with what `heed` makes of those that were
    /// heard: whether it answered.
    async fn ask(&self, ear: &Ear, heed: impl FnOnce((Reign, Heard)) -> Heed + Send) -> bool {
        let question = ear.ask(MOST_LEFT);
        let turn = question.turn();
        let (heard, left) = question.into_parts();
        let heed = heed(heard).leaving(left);
        let asked = Call::Live(Box::new(Live::heed(self.holder, heed)));
        if let Some(Reply::Told(told)) = self.shards.call(ear.shard(), asked).await
            && let (reign, What::Changes(changes)) = told.into_parts()
        {
            ear.hear(turn, reign, &changes);
            true
        } else {
            ear.missed(self.shards.now());
            false
        }
    }

    /// Asks the leader until it told whether what `watch` looks at stands at
    /// `moment`.
    pub(crate) async fn hear(&self, watch: &Watch, moment: Deadline) {
        let ear = &watch.ear;
        let _turn = ear.turn().await;
        while watch.standing(moment) == Standing::Unheard {
            let is_answered = self.ask(ear, |heard| Heed::new(heard, moment)).await;
            let pause = if is_answered { OPEN } else { PAUSE };
            if watch.standing(moment) == Standing::Unheard {
                self.shards.pause(pause).await;
            }
        }
    }

    /// Reads `read` on `shard`, as of the moment of it, and has it watched:
    /// what is said of it rings `bell`.
    pub(crate) async fn read(
        &self,
        shard: ShardId,
        read: Read,
        bell: &Arc<Bell>,
    ) -> (Watch, Option<Reply>) {
        let number = Number::new(self.numbers.fetch_add(1, Ordering::Relaxed));
        let watch = Watch {
            ear: self.expect(shard, (number, read.moment()), bell),
            number,
        };
        let asked = Call::Live(Box::new(Live::read(self.holder, number, read)));
        let reply = self.shards.call(shard, asked).await;
        (watch, reply)
    }

    /// The ear of `shard`, which is to hear of `number`, read as of `made`.
    fn expect(
        &self,
        shard: ShardId,
        (number, made): (Number, Deadline),
        bell: &Arc<Bell>,
    ) -> Arc<Ear> {
        let mut ears = self.by_shard.lock();
        let ear = ears.entry(shard).or_insert_with(|| self.added(shard));
        let ear = Arc::clone(ear);
        // Before the lock is gone: nobody retires it.
        ear.expect(number, made, bell);
        drop(ears);
        ear
    }

    /// A new ear, of `shard`, to be listened with.
    fn added(&self, shard: ShardId) -> Arc<Ear> {
        let ear = Arc::new(Ear::new(shard, self.shards.now()));
        self.new.lock().push(Arc::clone(&ear));
        self.has_new.notify_one();
        ear
    }

    /// Waits until `listener` is woken, or `length` passed.
    pub(crate) async fn wait(&self, listener: &Notify, length: Duration) {
        let woken = pin!(listener.notified());
        let passed = pin!(self.shards.pause(length));
        match select(woken, passed).await {
            Either::Left(((), _)) | Either::Right(((), _)) => {}
        }
    }
}
