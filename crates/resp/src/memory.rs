//! A keyspace in memory, for tests: no shards, every command at once, on
//! a clock the test moves.

use std::collections::BTreeMap;

use std::convert::Infallible;

use oleaph_client::{Error, Page};
use oleaph_storage::{Abort, Answer, Deadline, KvOp, Lifetime, Script, WriteBatch};
use parking_lot::Mutex;

use crate::keyspace::Keyspace;

/// A value and how long it lives.
type Held = (Vec<u8>, Lifetime);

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
}

impl Memory {
    /// Keys on two shards, the second from `at` on.
    pub(crate) fn split(at: &[u8]) -> Self {
        Self {
            split: Some(at.to_vec()),
            ..Self::default()
        }
    }

    /// Moves the clock on by `millis`.
    pub(crate) fn wait(&self, millis: u64) {
        let mut now = self.now.lock();
        *now = now.saturating_add(millis);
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
        Deadline::new(*self.now.lock())
    }

    fn apply(&self, batch: &WriteBatch) {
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

    /// Every key and its value, as they are now.
    pub(crate) fn keys(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let now = self.now();
        self.keys
            .lock()
            .iter()
            .filter(|(_, (_, lifetime))| lifetime.lives_at(now))
            .map(|(key, (value, _))| (key.clone(), value.clone()))
            .collect()
    }
}

impl Keyspace for Memory {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        self.round();
        Ok(self.keys().get(key).cloned())
    }

    async fn get_all(&self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.round();
        let held = self.keys();
        Ok(keys.iter().map(|key| held.get(key).cloned()).collect())
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.round();
        self.apply(&batch);
        Ok(())
    }

    async fn run(&self, script: Script) -> Result<Vec<Answer>, Error> {
        self.round();
        {
            let mut scripts = self.scripts.lock();
            *scripts = scripts.saturating_add(1);
        }
        let sides = script
            .ops()
            .iter()
            .map(|op| self.split.as_deref().is_some_and(|at| op.key() >= at));
        if sides.clone().any(|side| side) && sides.clone().any(|side| !side) {
            return Err(Error::Scattered);
        }
        let held = self.keys.lock().clone();
        let ran: Result<_, Infallible> = script.run(self.now(), |key| Ok(held.get(key).cloned()));
        let Ok(ran) = ran;
        let (batch, answers) = ran.map_err(|failure| Error::Refused(Abort::Failed(failure)))?;
        self.apply(&batch);
        Ok(answers)
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = self
            .keys()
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
}
