//! A keyspace in memory, for tests: no shards, every command at once.

use std::collections::BTreeMap;

use oleaph_client::{Error, Next, Page};
use oleaph_storage::{KvOp, WriteBatch};
use parking_lot::Mutex;

use crate::keyspace::Keyspace;

/// Keys in memory, paged two at a time.
#[derive(Default)]
pub(crate) struct Memory {
    keys: Mutex<BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl Memory {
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
        Ok(())
    }

    async fn change<T: Send>(
        &self,
        key: &[u8],
        mut change: impl FnMut(Option<&[u8]>) -> (Next, T) + Send,
    ) -> Result<T, Error> {
        let mut held = self.keys.lock();
        let (next, answer) = change(held.get(key).map(Vec::as_slice));
        match next {
            Next::Keep => {}
            Next::Put(value) => {
                let _old = held.insert(key.to_vec(), value);
            }
            Next::Delete => {
                let _old = held.remove(key);
            }
            _ => panic!("no other change"),
        }
        drop(held);
        Ok(answer)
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
