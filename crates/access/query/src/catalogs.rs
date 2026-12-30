//! Where a space keeps its catalog.

use oleaph_client::{Direct, Next, Shards};
use oleaph_codec::DecodeError;
use oleaph_gql::{Catalog, Named, Undeclared, Unindexed, Unnamed};
use oleaph_shard::SpaceId;
use oleaph_storage::group;

/// The catalogs of the spaces on some shards.
///
/// A space keeps its catalog under one key of its own, so the catalog
/// is agreed on, proved, copied and restored as the data it names is, and a
/// Byzantine fault tolerant space trusts no one else for it.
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
    /// What the space keeps is no catalog.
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
    /// Those of the spaces on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self { shards }
    }

    /// The catalog of `space`: one round trip.
    ///
    /// # Errors
    ///
    /// [`Error::Client`] as [`Direct::get`], and [`Error::Malformed`].
    pub async fn read(self, space: SpaceId) -> Result<Catalog, Error> {
        let held = Direct::new(self.shards)
            .get(space, &group::catalog())
            .await?;
        Ok(kept(held.as_deref())?)
    }

    /// Gives each of `names` a number in `space` that has none, and
    /// the catalog that has them all: one round trip when it had them,
    /// two otherwise, and again when another change came between.
    ///
    /// # Errors
    ///
    /// [`Error::Client`] as [`Direct::change`], [`Error::Malformed`], and
    /// [`Error::Unnamed`] as [`Catalog::learn`].
    pub async fn learn(self, space: SpaceId, names: &[Named]) -> Result<Catalog, Error> {
        self.change(space, |catalog| catalog.learn(names)).await
    }

    /// Calls `number` of `space`, one that a program chose, what
    /// `named` says: as [`Self::learn`].
    ///
    /// # Errors
    ///
    /// As [`Self::learn`], and [`Error::Unnamed`] as [`Catalog::call`].
    pub async fn call(self, space: SpaceId, number: u16, named: &Named) -> Result<Catalog, Error> {
        self.change(space, |catalog| catalog.call(number, named))
            .await
    }

    /// Makes `change` to the catalog of `space`: the catalog that has it,
    /// as [`Self::learn`].
    ///
    /// # Errors
    ///
    /// As [`Self::learn`], and why `change` was not made.
    pub(crate) async fn change<E>(
        self,
        space: SpaceId,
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
                let bytes = next.encode()?;
                match next.marked_after(&catalog) {
                    Some(mark) => Next::PutWith(bytes, (group::newest_mark(), mark.encode())),
                    None => Next::Put(bytes),
                }
            };
            Ok((write, next))
        };
        Direct::new(self.shards)
            .change(space, &group::catalog(), |held| match next(held) {
                Ok((write, next)) => (write, Ok(next)),
                Err(error) => (Next::Keep, Err(error)),
            })
            .await?
    }
}

/// The catalog `held` keeps; the empty one when a space keeps none.
pub(crate) fn kept(held: Option<&[u8]>) -> Result<Catalog, DecodeError> {
    held.map_or_else(|| Ok(Catalog::default()), Catalog::decode)
}

#[cfg(test)]
mod tests {
    use oleaph_storage::group::{self, Slot};

    #[test]
    fn a_catalog_lies_in_a_slot_and_belongs_to_no_name() {
        let key = group::catalog();
        assert_eq!(group::slot(&key), Some(Slot::of(b"catalog")));
        assert_eq!(group::split(&key), None, "no Redis key's");
        assert!(key.ends_with(b"\0\0catalog"), "no other's of the slot");
    }
}
