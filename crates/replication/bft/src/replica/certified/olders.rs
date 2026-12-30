//! The versions before the newest of the keys written often, and those that a
//! state forgot.

use std::collections::BTreeMap;

use oleaph_crypto::merkle::Digest;
use oleaph_storage::{Forgotten, History, Older};

/// The [`Older`] versions of the keys that hold many, by key: a write to one
/// hashes what it changes alone.
#[derive(Debug, Clone, Default)]
pub(super) struct Olders(BTreeMap<Vec<u8>, Older>);

impl Olders {
    /// Those of `key`, if it holds many.
    pub(super) fn get(&self, key: &[u8]) -> Option<&Older> {
        self.0.get(key)
    }

    /// The digest of the leaf of `key`, whose versions are `history` now.
    pub(super) fn follow(&mut self, key: &[u8], history: &History<'_>) -> Digest {
        let older = self.0.entry(key.to_vec()).or_default();
        history.leaf(older).digest()
    }

    /// Lets go of those of `key`, if there are any.
    pub(super) fn drop(&mut self, key: &[u8]) {
        let _gone = self.0.remove(key);
    }

    /// Lets go of those of the keys from `at` on.
    pub(super) fn part(&mut self, at: &[u8]) {
        let _gone = self.0.split_off(at);
    }

    /// Lets go of all.
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

/// The versions that a state forgot as it applied the height after one, by
/// key.
#[derive(Debug, Clone, Default)]
pub(super) struct Lost(BTreeMap<Vec<u8>, Vec<Forgotten>>);

impl Lost {
    /// Takes in `more`, forgotten after those it has.
    pub(super) fn extend(&mut self, more: Vec<(Vec<u8>, Forgotten)>) {
        for (key, forgotten) in more {
            self.0.entry(key).or_default().push(forgotten);
        }
    }

    /// Those of `key`, oldest first.
    pub(super) fn of(&self, key: &[u8]) -> &[Forgotten] {
        self.0.get(key).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Command, KvState, Version, WriteBatch};

    use super::Olders;

    #[test]
    fn what_is_let_go_is_held_no_more() {
        let mut kv = KvState::default();
        for at in 1..=3 {
            let batch = WriteBatch::new().put("a", [at]).put("b", [at]);
            let command = Command::Kv(batch);
            let _applied = kv.apply(Version::new(u64::from(at)), command);
        }
        let mut olders = Olders::default();
        for key in [b"a", b"b"] {
            let _leaf = olders.follow(key, &kv.versions(key).unwrap().unwrap());
        }
        let held = |all: &Olders| [b"a", b"b"].map(|key| all.get(key).is_some());
        assert_eq!(held(&olders), [true, true]);
        olders.drop(b"a");
        assert_eq!(held(&olders), [false, true]);
        let _leaf = olders.follow(b"a", &kv.versions(b"a").unwrap().unwrap());
        olders.part(b"b");
        assert_eq!(held(&olders), [true, false]);
        olders.clear();
        assert_eq!(held(&olders), [false, false]);
    }
}
