//! Indexes whose documents are the rows of a table elsewhere
//! ([`oleaph_follow`]).
//!
//! What is known of each table over a restart, its record, is in a space of
//! its own, at the name of the index. While there is a record, nobody else
//! changes the documents: an index whose source is no longer asked for
//! stays as it was left until it is removed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oleaph_follow::{Source, Status, removal};
use oleaph_search::{IndexName, Sourced, Unserved};
use oleaph_storage::WriteBatch;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::Entry;

/// The space of the records. No index has this name.
pub(super) const RECORDS: &str = "oleaph-search-sources";

/// Where the documents of an index come from.
#[derive(Debug)]
enum Origin {
    /// This source, which is followed so far.
    Followed(Arc<Source>, watch::Receiver<Status>),
    /// One that is not asked for any more. These statements remove from its
    /// database what was made there.
    Left(String),
}

/// The indexes whose documents come from elsewhere.
#[derive(Debug, Default)]
pub(super) struct Origins(Mutex<BTreeMap<IndexName, Origin>>);

impl Origins {
    fn held(&self) -> MutexGuard<'_, BTreeMap<IndexName, Origin>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Refuses unless the documents of `index` are put here.
    pub(super) fn refuse(&self, index: &IndexName) -> Result<(), Unserved> {
        if self.held().contains_key(index) {
            return Err(Unserved::Sourced(index.clone()));
        }
        Ok(())
    }

    /// Has the documents of `index` come from `source`, followed as far as
    /// `status` tells.
    pub(super) fn follow(
        &self,
        index: IndexName,
        (source, status): (Arc<Source>, watch::Receiver<Status>),
    ) {
        let origin = Origin::Followed(source, status);
        let _none = self.held().insert(index, origin);
    }

    /// Learns from all the `records` which indexes were left by their
    /// sources: those that none is expected for.
    pub(super) fn learn(&self, records: Vec<Entry>) {
        for (index, record) in records {
            let index = std::str::from_utf8(&index).ok().map(str::parse);
            let Some(Ok(index)) = index else { continue };
            let removal = std::str::from_utf8(&record).ok().and_then(removal);
            let left = Origin::Left(removal.unwrap_or_default());
            let _origin = self.held().entry(index).or_insert(left);
        }
    }

    /// What takes the record of `index`, which is to be removed, out of the
    /// space [`RECORDS`], if there is one. An index that follows its source
    /// refuses.
    pub(super) fn unrecorded(&self, index: &IndexName) -> Result<Option<WriteBatch>, Unserved> {
        match self.held().get(index) {
            None => Ok(None),
            Some(Origin::Left(_)) => Ok(Some(WriteBatch::new().delete(index.as_str()))),
            Some(Origin::Followed(..)) => Err(Unserved::Sourced(index.clone())),
        }
    }

    /// Forgets where the documents of `index` came from.
    pub(super) fn forget(&self, index: &IndexName) {
        let _origin = self.held().remove(index);
    }

    /// What is told of each.
    pub(super) fn told(&self) -> Vec<Sourced> {
        self.held()
            .iter()
            .map(|(index, origin)| Sourced::new(index, origin.told()))
            .collect()
    }
}

impl Origin {
    fn told(&self) -> Map<String, Value> {
        let told = match self {
            Self::Followed(source, status) => {
                let mut told = json!({
                    "database": source.address().to_string(),
                    "table": source.table(),
                });
                let status = serde_json::to_value(&*status.borrow()).ok();
                if let (Some(told), Some(Value::Object(status))) = (told.as_object_mut(), status) {
                    told.extend(status);
                }
                told
            }
            Self::Left(removal) => json!({ "state": "left", "removal": removal }),
        };
        match told {
            Value::Object(told) => told,
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_follow::{Source, Status};
    use tokio::sync::watch;

    use super::Origin;

    //= docs/search-engine.md#from-postgresql
    //# It never shows a password.
    #[test]
    fn what_is_told_of_a_source_has_no_password() {
        let text = r#"{"a": {"postgres": "postgres://u:secret@h", "table": "t"}}"#;
        let source = Source::read_all(text).unwrap().remove("a").unwrap();
        let (_told, status) = watch::channel(Status::default());
        let told = serde_json::to_string(&Origin::Followed(source.into(), status).told()).unwrap();
        assert!(told.contains(r#""database":"u@h:5432/u""#), "{told}");
        assert!(told.contains(r#""state":"starting""#), "{told}");
        assert!(told.contains(r#""table":"t""#), "{told}");
        assert!(!told.contains("secret"), "{told}");
    }
}
