//! What earlier queries learned of the namespaces.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oleaph_client::{Basis, Shards};
use oleaph_gql::{Catalog, Text};
use oleaph_grants::Grants;
use oleaph_shard::NamespaceId;

use crate::numbers::{Numbering, Numbers};

/// How many statements are known to have been looked at, at most.
const MOST_SHAPED: usize = 4096;

/// The catalogs that queries have read, and who sees what of the graphs, for
/// the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it. Who
/// sees what may change at any time, so nobody is answered by what is known
/// of that before it was looked at again.
#[derive(Debug)]
pub struct Known {
    catalogs: Latest<Catalog>,
    grants: Latest<Grants>,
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
            catalogs: Latest::nothing(),
            grants: Latest::nothing(),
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
        self.catalogs.get(namespace)
    }

    /// `catalog` is the newest of `namespace`.
    pub(crate) fn keep(&self, namespace: NamespaceId, catalog: &Arc<Catalog>) {
        self.catalogs.keep(namespace, catalog);
    }

    /// Who saw what of `namespace` when that was read last.
    pub(crate) fn granted(&self, namespace: NamespaceId) -> Arc<Grants> {
        self.grants.get(namespace)
    }

    /// `grants` say who sees what of `namespace`.
    pub(crate) fn grant(&self, namespace: NamespaceId, grants: &Arc<Grants>) {
        self.grants.keep(namespace, grants);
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

/// The last `T` that was read of each namespace.
#[derive(Debug)]
struct Latest<T>(Mutex<BTreeMap<NamespaceId, Arc<T>>>);

impl<T> Latest<T> {
    const fn nothing() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// `read` is the newest of `namespace`.
    fn keep(&self, namespace: NamespaceId, read: &Arc<T>) {
        let _older = held(&self.0).insert(namespace, Arc::clone(read));
    }
}

impl<T: Default> Latest<T> {
    /// That of `namespace`, which is the default at first.
    fn get(&self, namespace: NamespaceId) -> Arc<T> {
        let known = held(&self.0);
        known.get(&namespace).map(Arc::clone).unwrap_or_default()
    }
}

/// What `mutex` holds. Nothing in it is ever half done.
fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_gql::{Catalog, Granting, Named, Permit, Right, Selected, Text, Whom};
    use oleaph_grants::Grants;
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
    fn who_sees_what_is_known_once_it_was_read() {
        let known = Known::nothing();
        assert_eq!(*known.granted(NamespaceId::DEFAULT), Grants::default());
        let grant = Granting::Grant {
            to: Whom::Everyone,
            permits: vec![Permit::new(Selected::AllNodes, Right::See)],
        };
        let read = Arc::new(Grants::default().after(&grant).unwrap());
        known.grant(NamespaceId::DEFAULT, &read);
        assert_eq!(known.granted(NamespaceId::DEFAULT), read);
        assert_eq!(*known.granted(NamespaceId::new(7)), Grants::default());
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
