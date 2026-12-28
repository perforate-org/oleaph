//! What the buckets of a catalog hold, as whoever copies them reads it.

use std::num::NonZeroU16;

use oleaph_client::{Chunk, ChunkName};
use oleaph_storage::BucketName;

use crate::catalog::{Catalog, Refused, keys_of, next_key, past};
use crate::entry::{Body, Entry};
use crate::name::ObjectKey;
use crate::store::{PAGE, Store};

/// What the buckets of a [`Catalog`] hold, whoever owns them: whoever runs
/// the space reads it, not an app.
#[derive(Debug)]
pub struct Contents<'c, S> {
    catalog: &'c Catalog<S>,
}

impl<'c, S: Store> Contents<'c, S> {
    /// What `catalog`'s buckets hold.
    #[must_use]
    pub const fn of(catalog: &'c Catalog<S>) -> Self {
        Self { catalog }
    }

    /// The first objects of `bucket` past `after`, or from the first on, in
    /// order: none once there are no more.
    ///
    /// # Errors
    ///
    /// [`Refused::Corrupt`], or the store failed.
    pub async fn objects(
        &self,
        bucket: &BucketName,
        after: Option<&ObjectKey>,
    ) -> Result<Vec<(ObjectKey, Entry)>, Refused> {
        let start = keys_of(bucket, "");
        let from = after.map_or_else(
            || start.clone(),
            |key| next_key(&keys_of(bucket, key.as_str())),
        );
        let found = self
            .catalog
            .store()
            .scan(&from, &past(&start), PAGE)
            .await?;
        found
            .iter()
            .map(|(key, value)| {
                let name = key.strip_prefix(start.as_slice()).ok_or(Refused::Corrupt)?;
                let name = ObjectKey::of_bytes(name).map_err(|_| Refused::Corrupt)?;
                Ok((name, Entry::decode(value).map_err(|_| Refused::Corrupt)?))
            })
            .collect()
    }

    /// The entry of `key` in `bucket`, if it holds an object.
    ///
    /// # Errors
    ///
    /// [`Refused::Corrupt`], or the store failed.
    pub async fn object(
        &self,
        bucket: &BucketName,
        key: &ObjectKey,
    ) -> Result<Option<Entry>, Refused> {
        let held = self
            .catalog
            .store()
            .get(&keys_of(bucket, key.as_str()))
            .await?;
        held.map(|held| Entry::decode(&held).map_err(|_| Refused::Corrupt))
            .transpose()
    }

    /// Where the body of `entry`, of an object of `bucket`, lies: the bodies
    /// of its parts, each with its number, or the one body of an object put
    /// whole. None is a [`Body::Parts`].
    ///
    /// # Errors
    ///
    /// [`Refused::InvalidPart`] for a part that is gone, as those of an
    /// object put over since may be, [`Refused::Corrupt`], or the store
    /// failed.
    pub async fn bodies(
        &self,
        bucket: &BucketName,
        entry: &Entry,
    ) -> Result<Vec<(Option<NonZeroU16>, Body)>, Refused> {
        let Body::Parts(parts) = entry.body() else {
            return Ok(vec![(None, entry.body().clone())]);
        };
        let mut bodies = Vec::new();
        for (number, _) in parts.parts() {
            let part = self
                .catalog
                .part_entry(bucket, parts.upload(), *number)
                .await?;
            if matches!(part.body(), Body::Parts(_)) {
                return Err(Refused::Corrupt);
            }
            bodies.push((Some(*number), part.body().clone()));
        }
        Ok(bodies)
    }

    /// The chunk `name` of the body of the object at `key` in `bucket`, if
    /// it is held.
    ///
    /// # Errors
    ///
    /// The store failed.
    pub async fn chunk(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        name: ChunkName,
    ) -> Result<Option<Chunk>, Refused> {
        let at = keys_of(bucket, key.as_str());
        Ok(self.catalog.store().chunk(&at, name).await?)
    }
}
