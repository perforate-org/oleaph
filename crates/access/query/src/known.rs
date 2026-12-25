//! What earlier queries learned of the namespaces.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oleaph_client::{Basis, Shards};
use oleaph_gql::{Catalog, Text};
use oleaph_shard::NamespaceId;

use crate::numbers::{Numbering, Numbers};

/// How many statements are known to have been looked at, at most.
const MOST_SHAPED: usize = 4096;

/// The catalogs that queries have read, for the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it.
#[derive(Debug)]
pub struct Known {
    catalogs: Mutex<BTreeMap<NamespaceId, Arc<Catalog>>>,
    /// The statements whose types the newest catalog was read for.
    shaped: Mutex<BTreeSet<(NamespaceId, String)>>,
    /// The numbers for new rows that were taken already.
    numbers: Numbers,
}

impl Known {
    /// Nothing is known yet.
    #[must_use]
    pub const fn nothing() -> Self {
        Self {
            catalogs: Mutex::new(BTreeMap::new()),
            shaped: Mutex::new(BTreeSet::new()),
            numbers: Numbers::none(),
        }
    }

    /// The graph of `basis`, on `shards`, which gives new rows their numbers.
    pub(crate) const fn numbering<'a, 'shards, S: Shards>(
        &'a self,
        shards: &'shards S,
        basis: &'a Basis<'shards, S>,
    ) -> Numbering<'a, 'shards, S> {
        Numbering::new(shards, basis, &self.numbers)
    }

    /// The names known of `namespace`, which are none at first.
    pub(crate) fn get(&self, namespace: NamespaceId) -> Arc<Catalog> {
        let known = held(&self.catalogs);
        known.get(&namespace).map(Arc::clone).unwrap_or_default()
    }

    /// `catalog` is the newest of `namespace`.
    pub(crate) fn keep(&self, namespace: NamespaceId, catalog: &Arc<Catalog>) {
        let _older = held(&self.catalogs).insert(namespace, Arc::clone(catalog));
    }

    /// Whether the newest catalog of `namespace` was read for the types of
    /// `text` once.
    pub(crate) fn is_shaped(&self, namespace: NamespaceId, text: &Text) -> bool {
        held(&self.shaped).contains(&(namespace, text.as_str().to_owned()))
    }

    /// It was read for them.
    pub(crate) fn shaped(&self, namespace: NamespaceId, text: &Text) {
        let mut shaped = held(&self.shaped);
        if shaped.len() >= MOST_SHAPED {
            shaped.clear();
        }
        let _is_new = shaped.insert((namespace, text.as_str().to_owned()));
    }
}

/// What `mutex` holds. Nothing in it is ever half done.
fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_gql::{Catalog, Named, Text};
    use oleaph_shard::NamespaceId;

    use super::{Known, MOST_SHAPED};

    #[test]
    fn a_catalog_is_known_once_it_was_read() {
        let known = Known::nothing();
        assert_eq!(*known.get(NamespaceId::DEFAULT), Catalog::default());
        let label = Named::NodeLabel("Person".parse().unwrap());
        let read = Arc::new(Catalog::default().learn(&[label]).unwrap());
        known.keep(NamespaceId::DEFAULT, &read);
        assert_eq!(known.get(NamespaceId::DEFAULT), read);
    }

    #[test]
    fn a_statement_is_looked_at_once_for_each_namespace() {
        let known = Known::nothing();
        let here = NamespaceId::DEFAULT;
        let [one, other] = ["SELECT 1", "SELECT 2"].map(|text| Text::sql(text.to_owned()));
        known.shaped(here, &one);
        assert!(known.is_shaped(here, &one));
        assert!(!known.is_shaped(here, &other));
        assert!(!known.is_shaped(NamespaceId::new(7), &one));
        // It forgets them all rather than keep ever more.
        for number in 1..MOST_SHAPED {
            known.shaped(here, &Text::sql(format!("SELECT {number}, 0")));
        }
        assert!(known.is_shaped(here, &one));
        known.shaped(here, &other);
        assert!(known.is_shaped(here, &other) && !known.is_shaped(here, &one));
    }
}
