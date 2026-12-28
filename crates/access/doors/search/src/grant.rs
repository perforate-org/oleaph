//! What a key was made for.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::key::{Key, KeyId, Lock, Names};

/// Something a key lets its holder do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Right {
    /// To search.
    Search,
    /// To put, read and remove documents, and so to make indexes.
    Documents,
    /// Everything, and nothing less than all indexes: to remove them, and to
    /// make and remove keys.
    Admin,
}

/// What a key is for, as whoever has it made says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Terms {
    /// What people know it by.
    #[serde(default)]
    name: String,
    rights: BTreeSet<Right>,
    #[serde(default = "Names::every")]
    indexes: Names,
    /// When it ends, in seconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires: Option<u64>,
}

/// Why no key is made of some terms.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unmeant {
    #[error("rights holds one or more of search, documents and admin")]
    Rights,
    #[error("a key with the right admin is of every index")]
    Narrow,
}

impl Terms {
    /// Those of a key that may do everything, for ever.
    pub(crate) fn all() -> Self {
        Self {
            name: String::new(),
            rights: BTreeSet::from([Right::Admin]),
            indexes: Names::every(),
            expires: None,
        }
    }

    /// These, if a key can be made of them.
    pub(crate) fn meant(self) -> Result<Self, Unmeant> {
        if self.rights.is_empty() {
            Err(Unmeant::Rights)
        } else if self.has(Right::Admin) && self.indexes != Names::every() {
            Err(Unmeant::Narrow)
        } else {
            Ok(self)
        }
    }

    fn has(&self, right: Right) -> bool {
        self.rights.contains(&right)
    }

    /// Whether they let a key's holder do what takes `right`.
    pub(crate) fn allow(&self, right: Right) -> bool {
        self.has(right) || self.has(Right::Admin)
    }

    pub(crate) const fn indexes(&self) -> &Names {
        &self.indexes
    }

    pub(crate) const fn expires(&self) -> Option<u64> {
        self.expires
    }
}

/// A key the server knows: what it is for, and the lock it opens. The key
/// itself is told once, as it is made, and kept nowhere.
#[derive(Debug, Clone)]
pub struct Grant {
    id: KeyId,
    lock: Lock,
    terms: Terms,
}

/// A grant as it is kept.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    lock: String,
    terms: Terms,
}

impl Grant {
    pub(crate) fn new(key: &Key, terms: Terms) -> Self {
        Self {
            id: key.id().clone(),
            lock: key.lock(),
            terms,
        }
    }

    /// The grant of the key `id` that is kept as `json`, if it is one.
    #[must_use]
    pub fn read(id: KeyId, json: &[u8]) -> Option<Self> {
        let Stored { lock, terms } = serde_json::from_slice(json).ok()?;
        let lock = Lock::read(&lock)?;
        Some(Self { id, lock, terms })
    }

    /// It as JSON, to keep.
    #[must_use]
    pub fn to_json(&self) -> String {
        json!({"lock": self.lock.as_text(), "terms": self.terms}).to_string()
    }

    /// What its key is called.
    #[must_use]
    pub const fn id(&self) -> &KeyId {
        &self.id
    }

    pub(crate) const fn lock(&self) -> Lock {
        self.lock
    }

    pub(crate) const fn terms(&self) -> &Terms {
        &self.terms
    }

    /// What whoever may see the keys is shown of it.
    pub(crate) fn shown(&self) -> Value {
        let mut shown = json!(self.terms);
        if let Value::Object(shown) = &mut shown {
            let _none = shown.insert("id".to_owned(), self.id.as_str().into());
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Grant, Terms};
    use crate::key::Key;

    //= docs/search-engine.md#keys
    //# The answer shows the key once; the server keeps only a hash of it.
    #[test]
    fn a_grant_is_kept_without_its_key() {
        let key = Key::of(([1; 8], [2; 32]));
        let terms = json!({"name": "shop", "rights": ["search"], "expires": 5});
        let terms: Terms = serde_json::from_value(terms).unwrap();
        let grant = Grant::new(&key, terms.meant().unwrap());
        let kept = grant.to_json();
        let secret = key.to_string();
        assert!(!kept.contains(secret.rsplit_once('.').unwrap().1), "{kept}");
        let read = Grant::read(key.id().clone(), kept.as_bytes()).unwrap();
        assert_eq!(read.terms(), grant.terms());
        assert_eq!(read.lock(), key.lock());
        let shown = json!({
            "id": "0101010101010101", "name": "shop", "rights": ["search"],
            "indexes": ["*"], "expires": 5,
        });
        assert_eq!(read.shown(), shown);
        assert!(Grant::read(key.id().clone(), b"{}").is_none());
    }
}
