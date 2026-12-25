//! The versions before the newest of the keys written often, and those that a
//! state forgot.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_crypto::merkle::Digest;
use oleaph_storage::{Forgotten, History, Older};

/// The [`Older`] versions of the keys that hold many, by key: a write to one
/// hashes what it changes alone. Clones share them until one changes.
#[derive(Debug, Clone, Default)]
pub(super) struct Olders(Arc<BTreeMap<Vec<u8>, Arc<Older>>>);

impl Olders {
    /// Those of `key`, if it holds many.
    pub(super) fn get(&self, key: &[u8]) -> Option<&Older> {
        self.0.get(key).map(|older| &**older)
    }

    /// The digest of the leaf of `key`, whose versions are `history` now.
    pub(super) fn follow(&mut self, key: &[u8], history: &History<'_>) -> Digest {
        let olders = Arc::make_mut(&mut self.0);
        let older = Arc::make_mut(olders.entry(key.to_vec()).or_default());
        older.follow(history);
        history.leaf(older).digest()
    }

    /// Lets go of those of `key`, if there are any.
    pub(super) fn drop(&mut self, key: &[u8]) {
        if self.0.contains_key(key) {
            let _gone = Arc::make_mut(&mut self.0).remove(key);
        }
    }

    /// Lets go of all.
    pub(super) fn clear(&mut self) {
        self.0 = Arc::default();
    }
}

/// The versions that a state forgot as it applied the height after one, by
/// key. Clones share them.
#[derive(Debug, Clone, Default)]
pub(super) struct Lost(Arc<BTreeMap<Vec<u8>, Vec<Forgotten>>>);

impl Lost {
    /// Takes in `more`, forgotten after those it has.
    pub(super) fn extend(&mut self, more: Vec<(Vec<u8>, Forgotten)>) {
        if more.is_empty() {
            return;
        }
        let lost = Arc::make_mut(&mut self.0);
        for (key, forgotten) in more {
            lost.entry(key).or_default().push(forgotten);
        }
    }

    /// Those of `key`, oldest first.
    pub(super) fn of(&self, key: &[u8]) -> &[Forgotten] {
        self.0.get(key).map_or(&[], Vec::as_slice)
    }
}
