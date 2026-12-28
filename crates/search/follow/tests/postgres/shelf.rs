//! Documents in memory, which outlive who follows.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use oleaph_follow::Sink;
use tokio::sync::watch;

#[derive(Default)]
struct Held {
    record: Option<String>,
    documents: BTreeMap<String, String>,
    /// How many documents were given or removed.
    changes: usize,
}

/// Documents in memory. It keeps none whose id is empty.
#[derive(Clone, Default)]
pub(crate) struct Shelf(Arc<Mutex<Held>>, watch::Sender<()>);

impl Shelf {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap()
    }

    pub(crate) fn documents(&self) -> BTreeMap<String, String> {
        self.held().documents.clone()
    }

    pub(crate) fn record(&self) -> Option<String> {
        self.held().record.clone()
    }

    pub(crate) fn changes(&self) -> usize {
        self.held().changes
    }

    /// Tells whenever documents changed.
    pub(crate) fn watch(&self) -> watch::Receiver<()> {
        self.1.subscribe()
    }

    /// Puts a document by hand.
    pub(crate) fn put(&self, id: &str, json: &str) {
        let _before = self.held().documents.insert(id.to_owned(), json.to_owned());
    }
}

impl Sink for Shelf {
    async fn load(&self) -> Result<Option<String>, String> {
        Ok(self.record())
    }

    async fn save(&self, record: String) -> Result<(), String> {
        self.held().record = Some(record);
        Ok(())
    }

    async fn stored(&self, ids: Vec<String>) -> Result<Vec<Option<String>>, String> {
        tokio::task::yield_now().await;
        let held = self.held();
        Ok(ids
            .iter()
            .map(|id| held.documents.get(id).cloned())
            .collect())
    }

    async fn apply(&self, changes: Vec<(String, Option<String>)>) -> Result<u64, String> {
        tokio::task::yield_now().await;
        let mut skipped = 0;
        for (id, document) in changes {
            let mut held = self.held();
            held.changes = held.changes.saturating_add(1);
            match document {
                Some(_) if id.is_empty() => skipped = 1,
                Some(document) => drop(held.documents.insert(id, document)),
                None => drop(held.documents.remove(&id)),
            }
        }
        self.1.send_replace(());
        Ok(skipped)
    }

    async fn ids(&self, after: Option<String>) -> Result<Vec<String>, String> {
        let documents = self.documents();
        let later = documents.keys().filter(|id| Some(*id) > after.as_ref());
        Ok(later.take(700).cloned().collect())
    }

    async fn clear(&self) -> Result<(), String> {
        self.held().documents.clear();
        self.1.send_replace(());
        Ok(())
    }
}
