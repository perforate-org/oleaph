//! A keyspace in memory, for tests: no shards, every command at once.

use std::collections::BTreeMap;

use std::convert::Infallible;

use oleaph_client::{Error, Page};
use oleaph_storage::{Abort, Answer, KvOp, Script, WriteBatch};
use parking_lot::Mutex;

use crate::keyspace::Keyspace;

/// Keys in memory, paged two at a time, on one shard or, split at a
/// key, on two.
#[derive(Default)]
pub(crate) struct Memory {
    keys: Mutex<BTreeMap<Vec<u8>, Vec<u8>>>,
    split: Option<Vec<u8>>,
}

impl Memory {
    /// Keys on two shards, the second from `at` on.
    pub(crate) fn split(at: &[u8]) -> Self {
        Self {
            split: Some(at.to_vec()),
            ..Self::default()
        }
    }

    fn apply(&self, batch: &WriteBatch) {
        let mut held = self.keys.lock();
        for op in batch.ops() {
            match op {
                KvOp::Put { key, value } => {
                    let _old = held.insert(key.clone(), value.clone());
                }
                KvOp::Delete { key } => {
                    let _old = held.remove(key);
                }
                _ => panic!("no other op"),
            }
        }
        drop(held);
    }

    /// Every key and its value.
    pub(crate) fn keys(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        self.keys.lock().clone()
    }
}

impl Keyspace for Memory {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.keys.lock().get(key).cloned())
    }

    async fn get_all(&self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let held = self.keys.lock();
        let values = keys.iter().map(|key| held.get(key).cloned()).collect();
        drop(held);
        Ok(values)
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.apply(&batch);
        Ok(())
    }

    async fn run(&self, script: Script) -> Result<Vec<Answer>, Error> {
        let sides = script
            .ops()
            .iter()
            .map(|op| self.split.as_deref().is_some_and(|at| op.key() >= at));
        if sides.clone().any(|side| side) && sides.clone().any(|side| !side) {
            return Err(Error::Scattered);
        }
        let held = self.keys();
        let ran: Result<_, Infallible> = script.run(|key| Ok(held.get(key).cloned()));
        let Ok(ran) = ran;
        let (batch, answers) = ran.map_err(|failure| Error::Refused(Abort::Failed(failure)))?;
        self.apply(&batch);
        Ok(answers)
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = self
            .keys
            .lock()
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
