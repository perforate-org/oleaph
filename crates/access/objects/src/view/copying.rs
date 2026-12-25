//! Copying buckets to places outside the cluster: which are to be copied
//! where, what a copy reads of them, and what it did last.
//!
//! | Key | Holds |
//! |-----|-------|
//! | `objects/<bucket>/c/<place>` | nothing: the bucket is to be copied to the place |
//! | `objects/<bucket>/r/<place>` | what the last copy there held ([`Copied`]) |
//!
//! The two are apart, so that whoever copies a bucket never has it copied
//! again to a place it was just taken from.

use std::collections::BTreeSet;
use std::io;
use std::num::NonZeroU16;

use oleaph_client::{Chunk, ChunkName};
use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::catalog::{Catalog, Refused, copied_of, keys_of, next_key, past, places_of};
use crate::entry::{Body, Bucket, Entry, Moment};
use crate::name::{BucketName, ObjectKey, PlaceName};
use crate::store::{Put, Store, When};

/// The most keys a scan of the catalog returns at once.
const PAGE: usize = 1000;

/// The byte a [`Copied`]'s encoding starts with: the version of its format.
const FORMAT: u8 = 1;

/// What the last copy of a bucket at a place holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Copied {
    /// When the bucket was made: another made since under its name has no
    /// copy yet.
    pub bucket: Moment,
    /// The moment it is of.
    pub through: Moment,
    /// How many objects it holds.
    pub objects: u64,
    /// How many bytes their bodies hold.
    pub bytes: u64,
    /// How many objects of the bucket it lacks, as their bodies could not be
    /// read.
    pub lacking: u64,
    /// The name of the file at the place that lists it.
    pub page: String,
}

impl Copied {
    /// The copy at `through`, listed in `page`, of a bucket made at
    /// `bucket`, of nothing yet.
    #[must_use]
    pub const fn new(bucket: Moment, through: Moment, page: String) -> Self {
        Self {
            bucket,
            through,
            objects: 0,
            bytes: 0,
            lacking: 0,
            page,
        }
    }

    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = vec![FORMAT];
        let (bucket, through) = (self.bucket.millis(), self.through.millis());
        for count in [bucket, through, self.objects, self.bytes, self.lacking] {
            out.extend_from_slice(&count.to_le_bytes());
        }
        put_bytes(&mut out, self.page.as_bytes())?;
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let format = reader.read::<u8>()?;
        if format != FORMAT {
            return Err(DecodeError::Version(format));
        }
        let copied = Self {
            bucket: Moment::from_millis(reader.read()?),
            through: Moment::from_millis(reader.read()?),
            objects: reader.read()?,
            bytes: reader.read()?,
            lacking: reader.read()?,
            page: String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)?,
        };
        reader.finish()?;
        Ok(copied)
    }
}

/// The copying of the buckets of a [`Catalog`], whoever owns them: whoever
/// runs the namespace does it, not an app.
#[derive(Debug)]
pub struct Copying<'c, S> {
    catalog: &'c Catalog<S>,
}

impl<'c, S: Store> Copying<'c, S> {
    /// The copying of `catalog`'s buckets.
    #[must_use]
    pub const fn of(catalog: &'c Catalog<S>) -> Self {
        Self { catalog }
    }

    /// Has `bucket` copied to `places`, and to no other from now on. What is
    /// at the others stays there.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Corrupt`], or the store failed.
    pub async fn keep(
        &self,
        bucket: &BucketName,
        places: &BTreeSet<PlaceName>,
    ) -> Result<(), Refused> {
        let _there = self.catalog.recorded(bucket).await?;
        for gone in self.places(bucket).await?.difference(places) {
            for key in [
                places_of(bucket, gone.as_str()),
                copied_of(bucket, gone.as_str()),
            ] {
                self.catalog.store().delete(key).await?;
            }
        }
        for place in places {
            let key = places_of(bucket, place.as_str());
            let (Put::Stored | Put::Present) = self
                .catalog
                .store()
                .put(key, Vec::new(), When::Absent)
                .await?;
        }
        Ok(())
    }

    /// The places `bucket` is to be copied to.
    ///
    /// # Errors
    ///
    /// [`Refused::Corrupt`], or the store failed.
    pub async fn places(&self, bucket: &BucketName) -> Result<BTreeSet<PlaceName>, Refused> {
        let start = places_of(bucket, "");
        let found = self
            .catalog
            .store()
            .scan(&start, &past(&start), PAGE)
            .await?;
        found
            .iter()
            .map(|(key, _)| {
                let name = key.strip_prefix(start.as_slice()).unwrap_or_default();
                let name = std::str::from_utf8(name).map_err(|_| Refused::Corrupt)?;
                name.parse().map_err(|_| Refused::Corrupt)
            })
            .collect()
    }

    /// Notes what the last copy of `bucket` at `place` holds.
    ///
    /// # Errors
    ///
    /// The store failed.
    pub async fn note(
        &self,
        (bucket, place): (&BucketName, &PlaceName),
        copied: &Copied,
    ) -> Result<(), Refused> {
        let record = copied.encode().map_err(|_| Refused::Corrupt)?;
        let key = copied_of(bucket, place.as_str());
        let (Put::Stored | Put::Present) =
            self.catalog.store().put(key, record, When::Always).await?;
        Ok(())
    }

    /// What the last copy of `bucket` at `place` holds, if there is one.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Corrupt`], or the store failed.
    pub async fn copied(
        &self,
        bucket: &BucketName,
        place: &PlaceName,
    ) -> Result<Option<Copied>, Refused> {
        let made = self.catalog.recorded(bucket).await?.created();
        let key = copied_of(bucket, place.as_str());
        let Some(record) = self.catalog.store().get(&key).await? else {
            return Ok(None);
        };
        let copied = Copied::decode(&record).map_err(|_| Refused::Corrupt)?;
        Ok(Some(copied).filter(|copied| copied.bucket == made))
    }

    /// The record of `bucket`, whoever owns it.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Corrupt`], or the store failed.
    pub async fn bucket(&self, bucket: &BucketName) -> Result<Bucket, Refused> {
        self.catalog.recorded(bucket).await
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
