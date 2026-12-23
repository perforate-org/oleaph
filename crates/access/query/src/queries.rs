//! Asking a namespace a query.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_client::Shards;
use oleaph_gql::{Answer, Answered, Catalog, Parsed, Query, Unfit, Value};
use oleaph_shard::NamespaceId;

use crate::catalogs::{Catalogs, Error};
use oleaph_client::Moment;

/// How often a query is begun again, at a new moment, when a shard no
/// longer knows the one it was asked for.
const TRIES: usize = 3;

/// The catalogs that queries have read, for the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it.
#[derive(Debug, Default)]
pub struct Known(Mutex<BTreeMap<NamespaceId, Arc<Catalog>>>);

impl Known {
    /// The names known of `namespace`, which are none at first.
    fn get(&self, namespace: NamespaceId) -> Arc<Catalog> {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.get(&namespace).map(Arc::clone).unwrap_or_default()
    }

    fn keep(&self, namespace: NamespaceId, catalog: &Arc<Catalog>) {
        let _older = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(namespace, Arc::clone(catalog));
    }
}

/// The queries of the namespaces on some shards.
#[derive(Debug)]
pub struct Queries<'shards, S> {
    shards: &'shards S,
    known: Arc<Known>,
}

/// Why a query could not be carried out, the client's errors among it.
pub type Broken = oleaph_gql::Broken<oleaph_client::Error>;

/// Why a query has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unanswered {
    /// It cannot be asked.
    #[error(transparent)]
    Unfit(#[from] Unfit),
    /// The names of the namespace could not be read.
    #[error(transparent)]
    Catalog(#[from] Error),
    /// It came to nothing as it ran.
    #[error(transparent)]
    Broken(#[from] Broken),
}

impl<'shards, S: Shards> Queries<'shards, S> {
    /// Those of the namespaces on `shards`.
    #[must_use]
    pub fn new(shards: &'shards S) -> Self {
        Self::knowing(shards, Arc::default())
    }

    /// Those of the namespaces on `shards`, some of whose catalogs are
    /// `known` from earlier ones.
    #[must_use]
    pub const fn knowing(shards: &'shards S, known: Arc<Known>) -> Self {
        Self { shards, known }
    }

    /// The answer of `namespace` to the GQL query `text`, whose parameters
    /// `$name` are the values of `parameters`. It sees the namespace as of
    /// one moment, whichever shards hold it and wherever they move
    /// meanwhile.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. Nothing is read of a query that is invalid or
    /// refused but the names in it.
    pub async fn gql(
        &self,
        namespace: NamespaceId,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let parsed = Parsed::of(text)?;
        let mut catalog = self.known.get(namespace);
        let mut query = Query::new(&parsed, &catalog, parameters)?;
        if !query.unknown().is_empty() {
            catalog = self.catalog(namespace).await?;
            query = Query::new(&parsed, &catalog, parameters)?;
        }
        drop(parsed);
        for _ in 1..TRIES {
            match self.run(namespace, &query, &catalog).await {
                Err(Unanswered::Broken(Broken::Unread(oleaph_client::Error::Unsettled(_)))) => {}
                answered => return answered,
            }
        }
        self.run(namespace, &query, &catalog).await
    }

    /// The answer of `namespace` to `query` as it is now, by the names in
    /// `catalog` or a newer one.
    async fn run(
        &self,
        namespace: NamespaceId,
        query: &Query,
        catalog: &Catalog,
    ) -> Result<Answer, Unanswered> {
        let graph = Moment::now(self.shards, namespace);
        let mut found = query.spread(&graph).await?;
        match found.answer(catalog).await? {
            Answered::Named(answer) => Ok(answer),
            Answered::Numbered(_) => {
                let newer = self.catalog(namespace).await?;
                match found.answer(&newer).await? {
                    Answered::Named(answer) | Answered::Numbered(answer) => Ok(answer),
                }
            }
        }
    }

    /// The catalog of `namespace` as it is now.
    async fn catalog(&self, namespace: NamespaceId) -> Result<Arc<Catalog>, Error> {
        let catalog = Arc::new(Catalogs::new(self.shards).read(namespace).await?);
        self.known.keep(namespace, &catalog);
        Ok(catalog)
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
        assert_eq!(*known.get(NamespaceId::DEFAULT), Catalog::default());
        let label = Named::NodeLabel("Person".parse().unwrap());
        let read = Arc::new(Catalog::default().learn(&[label]).unwrap());
        known.keep(NamespaceId::DEFAULT, &read);
        assert_eq!(known.get(NamespaceId::DEFAULT), read);
    }
}
