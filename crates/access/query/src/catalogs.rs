//! Where a namespace keeps its catalog.

use oleaph_client::{Direct, Next, Shards};
use oleaph_codec::DecodeError;
use oleaph_gql::{Catalog, Named, Undeclared, Unindexed, Unnamed};
use oleaph_shard::NamespaceId;
use oleaph_storage::group::{self, Slot};

/// The catalogs of the namespaces on some shards.
///
/// A namespace keeps its catalog under one key of its own, so the catalog
/// is agreed on, proved, copied and restored as the data it names is, and a
/// Byzantine fault tolerant namespace trusts no one else for it.
#[derive(Debug)]
pub struct Catalogs<'shards, S> {
    shards: &'shards S,
}

/// Why a catalog could not be read or changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// What the client said.
    #[error(transparent)]
    Client(#[from] oleaph_client::Error),
    /// What the namespace keeps is no catalog.
    #[error("the catalog does not decode: {0}")]
    Malformed(#[from] DecodeError),
    /// The catalog does not encode.
    #[error("the catalog does not encode: {0}")]
    Encode(#[from] std::io::Error),
    /// A name could not be given a number. Nothing changed.
    #[error(transparent)]
    Unnamed(#[from] Unnamed),
    /// The indexes did not change.
    #[error(transparent)]
    Unindexed(#[from] Unindexed),
    /// The tables did not change.
    #[error(transparent)]
    Undeclared(#[from] Undeclared),
}

impl<S> Clone for Catalogs<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Catalogs<'_, S> {}

impl<'shards, S: Shards> Catalogs<'shards, S> {
    /// Those of the namespaces on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self { shards }
    }

    /// The catalog of `namespace`: one round trip.
    ///
    /// # Errors
    ///
    /// [`Error::Client`] as [`Direct::get`], and [`Error::Malformed`].
    pub async fn read(self, namespace: NamespaceId) -> Result<Catalog, Error> {
        let held = Direct::new(self.shards).get(namespace, &key()).await?;
        Ok(kept(held.as_deref())?)
    }

    /// Gives each of `names` a number in `namespace` that has none, and
    /// the catalog that has them all: one round trip when it had them,
    /// two otherwise, and again when another change came between.
    ///
    /// # Errors
    ///
    /// [`Error::Client`] as [`Direct::change`], [`Error::Malformed`], and
    /// [`Error::Unnamed`] as [`Catalog::learn`].
    pub async fn learn(self, namespace: NamespaceId, names: &[Named]) -> Result<Catalog, Error> {
        self.change(namespace, |catalog| catalog.learn(names)).await
    }

    /// Calls `number` of `namespace`, one that a program chose, what
    /// `named` says: as [`Self::learn`].
    ///
    /// # Errors
    ///
    /// As [`Self::learn`], and [`Error::Unnamed`] as [`Catalog::call`].
    pub async fn call(
        self,
        namespace: NamespaceId,
        number: u16,
        named: &Named,
    ) -> Result<Catalog, Error> {
        self.change(namespace, |catalog| catalog.call(number, named))
            .await
    }

    /// Makes `change` to the indexes in the catalog of `namespace`: the
    /// catalog that has it, as [`Self::learn`].
    ///
    /// # Errors
    ///
    /// As [`Self::learn`], and why `change` was not made.
    pub(crate) async fn index(
        self,
        namespace: NamespaceId,
        change: impl Fn(&Catalog) -> Result<Catalog, Unindexed> + Send + Sync,
    ) -> Result<Catalog, Error> {
        self.change(namespace, change).await
    }

    /// Makes `change` to the tables, as [`Self::index`] does to the indexes.
    ///
    /// # Errors
    ///
    /// As [`Self::learn`], and why `change` was not made.
    pub(crate) async fn table(
        self,
        namespace: NamespaceId,
        change: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
    ) -> Result<Catalog, Error> {
        self.change(namespace, change).await
    }

    async fn change<E>(
        self,
        namespace: NamespaceId,
        change: impl Fn(&Catalog) -> Result<Catalog, E> + Send + Sync,
    ) -> Result<Catalog, Error>
    where
        Error: From<E>,
    {
        let next = |held: Option<&[u8]>| {
            let catalog = kept(held)?;
            let next = change(&catalog)?;
            let write = if next == catalog {
                Next::Keep
            } else {
                Next::Put(next.encode()?)
            };
            Ok((write, next))
        };
        Direct::new(self.shards)
            .change(namespace, &key(), |held| match next(held) {
                Ok((write, next)) => (write, Ok(next)),
                Err(error) => (Next::Keep, Err(error)),
            })
            .await?
    }
}

/// The key a namespace keeps its catalog under.
fn key() -> Vec<u8> {
    group::reserved(Slot::of(b"catalog"), b"catalog")
}

/// The catalog `held` keeps; the empty one when a namespace keeps none.
fn kept(held: Option<&[u8]>) -> Result<Catalog, DecodeError> {
    held.map_or_else(|| Ok(Catalog::default()), Catalog::decode)
}

#[cfg(test)]
mod tests {
    use oleaph_storage::group::{self, Slot};

    #[test]
    fn a_catalog_lies_in_a_slot_and_belongs_to_no_name() {
        let key = super::key();
        assert_eq!(group::slot(&key), Some(Slot::of(b"catalog")));
        assert_eq!(group::split(&key), None, "no Redis key's");
        assert!(key.ends_with(b"\0\0catalog"), "no other's of the slot");
    }
}
