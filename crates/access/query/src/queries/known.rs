//! What queries have read of the namespaces, for the next ones.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_gql::Catalog;
use oleaph_grants::Grants;
use oleaph_shard::NamespaceId;

/// The catalogs that queries have read, and who sees what of the graphs, for
/// the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it. Who
/// sees what may change at any time, so nobody is answered by what is known
/// of that before it was looked at again.
#[derive(Debug, Default)]
pub struct Known {
    catalogs: Latest<Catalog>,
    grants: Latest<Grants>,
}

impl Known {
    pub(super) const fn catalogs(&self) -> &Latest<Catalog> {
        &self.catalogs
    }

    pub(super) const fn grants(&self) -> &Latest<Grants> {
        &self.grants
    }
}

/// The last `T` that was read of each namespace.
#[derive(Debug, Default)]
pub(super) struct Latest<T>(Mutex<BTreeMap<NamespaceId, Arc<T>>>);

impl<T: Default> Latest<T> {
    /// That of `namespace`, which is the default at first.
    pub(super) fn get(&self, namespace: NamespaceId) -> Arc<T> {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.get(&namespace).map(Arc::clone).unwrap_or_default()
    }

    pub(super) fn keep(&self, namespace: NamespaceId, read: &Arc<T>) {
        let _older = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(namespace, Arc::clone(read));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_gql::{Catalog, Named};
    use oleaph_shard::NamespaceId;

    use super::Known;

    #[test]
    fn a_catalog_is_known_once_it_was_read() {
        let known = Known::default();
        let known = known.catalogs();
        assert_eq!(*known.get(NamespaceId::DEFAULT), Catalog::default());
        let label = Named::NodeLabel("Person".parse().unwrap());
        let read = Arc::new(Catalog::default().learn(&[label]).unwrap());
        known.keep(NamespaceId::DEFAULT, &read);
        assert_eq!(known.get(NamespaceId::DEFAULT), read);
    }
}
