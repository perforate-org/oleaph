//! Copying buckets to places outside the cluster: which are to be copied
//! where, and what the last copy there held.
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
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{BucketName, OBJECTS};

use crate::catalog::{COPIED, Catalog, PLACES, Refused, copied_of, next_key, past, places_of};
use crate::entry::Moment;
use crate::name::PlaceName;
use crate::store::{PAGE, Put, Store, When};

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
/// runs the space does it, not an app.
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
}

/// What a key says of the copy of a bucket at a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standing {
    /// There is to be one.
    Asked,
    /// There is one, of this moment.
    Copied(Moment),
}

/// What the keys of a shard say of the copies of its buckets, where `first`
/// gives the first key from the one it is given on, and what that holds.
///
/// Whoever watches a node asks this of the shards it leads. That a bucket is to
/// be copied, and what its last copy holds, may lie in two shards, so each is
/// told apart.
///
/// It looks at a few keys for each bucket, however many objects that has. What
/// does not decode is passed over.
///
/// # Errors
///
/// When `first` fails.
pub fn standings<E>(
    first: impl Fn(&[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, E>,
) -> Result<Vec<(BucketName, PlaceName, Standing)>, E> {
    let mut standings = Vec::new();
    let mut from = OBJECTS.to_vec();
    while let Some((key, value)) = first(&from)? {
        let Some(under) = key.strip_prefix(OBJECTS) else {
            break;
        };
        let name = under.split(|byte| *byte == b'/').next().unwrap_or(under);
        let rest = under.strip_prefix(name).unwrap_or_default();
        let whole = past(&[OBJECTS, name, b"/"].concat());
        let name = std::str::from_utf8(name).ok();
        let Some(bucket) = name.and_then(|name| name.parse::<BucketName>().ok()) else {
            from = whole;
            continue;
        };
        let asked = rest.strip_prefix(PLACES).map(|place| (place, None));
        let copied = || rest.strip_prefix(COPIED).map(|place| (place, Some(&value)));
        from = if let Some((place, record)) = asked.or_else(copied) {
            standings.extend(standing(place, record).map(|(place, told)| (bucket, place, told)));
            next_key(&key)
        } else {
            let parts = BTreeSet::from([places_of(&bucket, ""), copied_of(&bucket, "")]);
            let mut after = parts.range::<Vec<u8>, _>((Bound::Excluded(&key), Bound::Unbounded));
            after.next().cloned().unwrap_or(whole)
        };
    }
    Ok(standings)
}

/// What the key of `place` says, which holds `record` if that is of a copy.
fn standing(place: &[u8], record: Option<&Vec<u8>>) -> Option<(PlaceName, Standing)> {
    let place = std::str::from_utf8(place).ok()?.parse().ok()?;
    let standing = match record {
        Some(record) => Standing::Copied(Copied::decode(record).ok()?.through),
        None => Standing::Asked,
    };
    Some((place, standing))
}
