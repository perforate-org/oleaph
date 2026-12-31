//! A keyspace in memory, for tests: no shards, every command at once, on
//! a clock the test moves.

use std::collections::{BTreeMap, BTreeSet};

use std::convert::Infallible;
use std::sync::{Arc, Weak};
use std::time::Duration;

use oleaph_client::{Error, Indexed, Indexing, Page, Ranked, Ranking, Watched};
use oleaph_live::Hears;
use oleaph_shard::ShardId;
use oleaph_statements::Times;
use oleaph_storage::{
    Abort, Allowance, Answer, Call, Deadline, Failure, Kept, KeyValue, KvOp, Lifetime, Quota,
    Script, Span, Stale, Version, Watch, WriteBatch, group,
};
use parking_lot::Mutex;

use crate::keyspace::{Cluster, Keyspace, Minding, Telling};
use crate::part;

/// A value and how long it lives.
type Held = (Vec<u8>, Lifetime);

/// What comes between a command's watching its keys and its script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Crossing {
    /// Another client writes the keys watched, as they are.
    Write,
    /// The shard does not answer the script, and does not run it.
    Silence,
}

/// Keys in memory, with their lifetimes, paged two at a time, on one
/// shard or, split at a key, on two.
#[derive(Default)]
pub(crate) struct Memory {
    keys: Mutex<BTreeMap<Vec<u8>, Held>>,
    /// The moment, in milliseconds, commands run and reads look at.
    now: Mutex<u64>,
    split: Option<Vec<u8>>,
    /// How many times commands reached the keys: each read, write and
    /// script, as each would be a round to a shard.
    rounds: Mutex<usize>,
    /// How many of those rounds ran a script.
    scripts: Mutex<usize>,
    /// The version of the last write, and the version each key was last
    /// written at, for scripts that watch keys.
    written: Mutex<(u64, BTreeMap<Vec<u8>, u64>)>,
    /// The cluster its gateway is a node of, if any.
    cluster: Option<Arc<Cluster>>,
    /// What comes before the next script that watches keys, once.
    crossing: Mutex<Option<Crossing>>,
    /// What commands ran on the keys, together with those of the same name.
    ran: Mutex<Vec<(&'static str, Times)>>,
    /// How they are told, unless by their names.
    telling: Option<Telling>,
    /// Who hears of the first change of keys that begin so, while the last is
    /// kept, or nobody can.
    minded: Option<Mutex<Vec<Minded>>>,
}

type Minded = (Vec<u8>, Weak<dyn Hears>, Weak<()>);

impl Memory {
    /// What commands ran since this was last asked.
    pub(crate) fn counted(&self) -> Vec<(&'static str, Times)> {
        std::mem::take(&mut *self.ran.lock())
    }

    /// Keys, of whose commands the values are told.
    pub(crate) fn revealing() -> Self {
        Self {
            telling: Some(Telling::Values),
            ..Self::default()
        }
    }

    /// Keys of whose changes it can tell.
    pub(crate) fn telling_changes() -> Self {
        Self {
            minded: Some(Mutex::default()),
            ..Self::default()
        }
    }

    /// How many keys are minded.
    pub(crate) fn minded(&self) -> usize {
        let minded = self.minded.as_ref().map(Mutex::lock);
        let is_kept = |(_, _, kept): &&Minded| kept.strong_count() > 0;
        minded.map_or(0, |minded| minded.iter().filter(is_kept).count())
    }

    /// Tells those who mind any of `keys`.
    fn tell<'key>(&self, keys: impl Iterator<Item = &'key [u8]>) {
        let keys: Vec<_> = keys.collect();
        let Some(minded) = &self.minded else {
            return;
        };
        let is_minded = |(prefix, _, kept): &mut Minded| {
            kept.strong_count() > 0 && keys.iter().any(|key| key.starts_with(prefix))
        };
        let told: Vec<_> = minded.lock().extract_if(.., is_minded).collect();
        for hears in told.iter().filter_map(|(_, hears, _)| hears.upgrade()) {
            hears.changed();
        }
    }

    /// Keys on two shards, the second from the Redis key named `at` on.
    pub(crate) fn split(at: &[u8]) -> Self {
        Self {
            split: Some(group::Slot::of(at).start().to_vec()),
            ..Self::default()
        }
    }

    /// Keys served by a gateway of `cluster`.
    pub(crate) fn clustered(cluster: Cluster) -> Self {
        Self {
            cluster: Some(Arc::new(cluster)),
            ..Self::default()
        }
    }

    /// Moves the clock on by `millis`.
    pub(crate) fn wait(&self, millis: u64) {
        let before = self.live();
        {
            let mut now = self.now.lock();
            *now = now.saturating_add(millis);
        }
        let after = self.live();
        let gone = before.keys().filter(|key| !after.contains_key(*key));
        self.tell(gone.map(Vec::as_slice));
    }

    /// Has `crossing` come before the next script that watches keys.
    pub(crate) fn cross(&self, crossing: Crossing) {
        *self.crossing.lock() = Some(crossing);
    }

    /// How many times commands reached the keys so far.
    pub(crate) fn rounds(&self) -> usize {
        *self.rounds.lock()
    }

    /// How many scripts commands ran so far.
    pub(crate) fn scripts(&self) -> usize {
        *self.scripts.lock()
    }

    fn round(&self) {
        let mut rounds = self.rounds.lock();
        *rounds = rounds.saturating_add(1);
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(*self.now.lock())
    }

    /// Notes that one command wrote `keys`.
    fn note<'key>(&self, keys: impl Iterator<Item = &'key [u8]>) {
        let mut written = self.written.lock();
        let (version, at) = &mut *written;
        *version = version.saturating_add(1);
        at.extend(keys.map(|key| (key.to_vec(), *version)));
        drop(written);
    }

    fn apply(&self, batch: &WriteBatch) {
        self.write_down(batch);
        self.note(batch.ops().iter().map(KvOp::key));
        self.tell(batch.ops().iter().map(KvOp::key));
    }

    fn write_down(&self, batch: &WriteBatch) {
        let mut held = self.keys.lock();
        for op in batch.ops() {
            match op {
                KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => {
                    let _old = held.insert(key.clone(), (value.clone(), *lifetime));
                }
                KvOp::Delete { key } => {
                    let _old = held.remove(key);
                }
                _ => panic!("no other op"),
            }
        }
        drop(held);
    }

    /// The first key `watch` watches that was written after it.
    fn stale(&self, watch: &Watch) -> Option<Stale> {
        let written = self.written.lock();
        watch.keys().iter().find_map(|key| {
            let version = written.1.get(key).copied().unwrap_or(0);
            (version > watch.at().get()).then(|| Stale::Written {
                key: key.clone(),
                version: Version::new(version),
            })
        })
    }

    /// [`Error::Scattered`] unless `keys` all lie on one side of the split.
    fn one_side<'key>(&self, keys: impl Iterator<Item = &'key [u8]>) -> Result<(), Error> {
        let sides: BTreeSet<ShardId> = keys.map(|key| self.side(key)).collect();
        if sides.len() > 1 {
            return Err(Error::Scattered);
        }
        Ok(())
    }

    /// The shard `key` lies on: the first, or the second past the split.
    fn side(&self, key: &[u8]) -> ShardId {
        let past = self.split.as_deref().is_some_and(|at| key >= at);
        ShardId::new(if past { 2 } else { 1 })
    }

    /// Every Redis key that holds a string, and the string, as they are
    /// now.
    pub(crate) fn keys(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        self.live()
            .into_iter()
            .filter_map(|(key, value)| Some((part::named(&key)?.0, value)))
            .collect()
    }

    /// Every key of the keyspace that lives now, and its value.
    fn live(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let now = self.now();
        self.keys
            .lock()
            .iter()
            .filter(|(_, (_, lifetime))| lifetime.lives_at(now))
            .map(|(key, (value, _))| (key.clone(), value.clone()))
            .collect()
    }
}

/// That a script failed so.
const fn failed(failure: Failure) -> Error {
    Error::Refused(Abort::Failed(failure))
}

impl Keyspace for Memory {
    fn telling(&self) -> Telling {
        self.telling.unwrap_or(Telling::Names)
    }

    fn ran(&self, name: &'static str, times: &Times) {
        self.ran.lock().push((name, times.clone()));
    }

    fn shard(&self, key: &[u8]) -> Option<ShardId> {
        Some(self.side(key))
    }

    async fn mind(&self, name: &[u8], hears: Weak<dyn Hears>) -> Option<Minding> {
        self.round();
        let kept = Arc::new(());
        let minded = (group::prefix(name), hears, Arc::downgrade(&kept));
        self.minded.as_ref()?.lock().push(minded);
        Some(Box::new(kept))
    }

    fn time(&self) -> Duration {
        Duration::from_millis(*self.now.lock())
    }

    fn cluster(&self) -> Option<Arc<Cluster>> {
        self.cluster.clone()
    }

    async fn get_all(&self, keys: &[Vec<u8>], quota: Quota) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.round();
        let held = self.live();
        let mut values = quota.gather();
        for key in keys {
            let value = held.get(key);
            values.add(value.map_or(0, Vec::len), || value.cloned());
        }
        values.all().map_err(failed)
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.round();
        self.apply(&batch);
        Ok(())
    }

    async fn run(&self, script: Script, quota: Quota) -> Result<Vec<Answer>, Error> {
        self.round();
        {
            let mut scripts = self.scripts.lock();
            *scripts = scripts.saturating_add(1);
        }
        self.one_side(script.keys())?;
        if let Some(watch) = script.watch()
            && let Some(stale) = self.stale(watch)
        {
            return Err(Error::Refused(Abort::Watched(stale)));
        }
        let mut held = self.keys.lock().clone();
        let ran: Result<_, Infallible> = script.within(quota).run(self.now(), &mut held);
        let Ok(ran) = ran;
        let (batch, answers) = ran.map_err(failed)?;
        self.apply(&batch);
        Ok(answers)
    }

    async fn call(&self, call: Call) -> Result<Vec<u8>, Error> {
        self.round();
        let mut held = self.keys.lock().clone();
        // Its scripts are Lua: their bodies lie among the keys.
        let ran: Result<_, Infallible> =
            Kept::new(None, Allowance::DEFAULT).run(&call, self.now(), &mut held);
        let Ok(ran) = ran;
        // Its scripts are Lua, which asks for no outcalls.
        let (reply, writes, _asked, stopped) = ran.map_err(Error::Refused)?.into_parts();
        if let Some(abort) = stopped {
            return Err(Error::Refused(abort));
        }
        self.apply(&writes);
        Ok(reply.into_bytes())
    }

    async fn run_watching(
        &self,
        script: Script,
        watched: Watched,
        quota: Quota,
    ) -> Result<Vec<Answer>, Error> {
        let keys = || watched.keys().chain(script.keys());
        self.one_side(keys())?;
        let side = keys().next().map_or(ShardId::FIRST, |key| self.side(key));
        let crossing = self.crossing.lock().take();
        match crossing {
            Some(Crossing::Write) => self.note(watched.keys()),
            Some(Crossing::Silence) => return Err(Error::Unanswered),
            None => {}
        }
        let watch = watched.on(side)?;
        self.run(script.watching(watch), quota).await
    }

    async fn watch(&self, keys: &[Vec<u8>], _quota: Quota) -> Result<Watched, Error> {
        self.round();
        self.one_side(keys.iter().map(Vec::as_slice))?;
        let side = keys.first().map_or(ShardId::FIRST, |key| self.side(key));
        let at = Version::new(self.written.lock().0);
        Ok(Watched::new(side, at, keys.iter().cloned()))
    }

    /// Returns at once: nothing writes while a test's one task waits.
    async fn blocked(&self, keys: &[Vec<u8>], _within: Duration) -> Result<(), Error> {
        self.round();
        self.one_side(keys.iter().map(Vec::as_slice))?;
        Ok(())
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = self
            .live()
            .range(start.to_vec()..)
            .take(3)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let next = if entries.len() == 3 {
            entries.pop().map(|(key, _)| key)
        } else {
            None
        };
        Ok(Page::new(entries, next))
    }

    async fn range(&self, span: &Span, quota: Quota) -> Result<Vec<KeyValue>, Error> {
        self.round();
        if self
            .split
            .as_deref()
            .is_some_and(|at| span.contains(at) && span.start() < at)
        {
            return Err(Error::Scattered);
        }
        let mut entries = quota.gather();
        for (key, value) in self.live() {
            if span.contains(&key) {
                entries.add(key.len().saturating_add(value.len()), || (key, value));
            }
        }
        entries.all().map_err(failed)
    }

    async fn rank(&self, ranking: &Ranking, quota: Quota) -> Result<Ranked, Error> {
        self.round();
        let (start, end) = ranking.span();
        self.one_side([start.as_slice(), end.as_slice()].into_iter())?;
        let Ok(ranked) = ranking.clone().within(quota).read(&self.live());
        if let Ranked::TooMuch(bytes) = ranked {
            return Err(failed(Failure::TooMuch(bytes)));
        }
        Ok(ranked)
    }

    async fn index(&self, indexing: &Indexing, quota: Quota) -> Result<Indexed, Error> {
        self.round();
        let (start, end) = indexing.span();
        self.one_side([start.as_slice(), end.as_slice()].into_iter())?;
        let Ok(indexed) = indexing.clone().within(quota).read(&self.live());
        if let Indexed::TooMuch(bytes) = indexed {
            return Err(failed(Failure::TooMuch(bytes)));
        }
        Ok(indexed)
    }
}
