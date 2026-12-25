//! Bodies put in parts, as S3's multipart uploads put them: an upload is
//! begun, each part is put as a body of its own, and the upload is
//! completed with the parts it keeps, in order, or aborted.
//!
//! | Key | Holds |
//! |-----|-------|
//! | `objects/<bucket>/u/<id>` | the upload begun: its key, type and metadata |
//! | `objects/<bucket>/u/<id>/<number>` | a part ([`Entry`]) |
//!
//! A part's chunks are held beside the shard of the object's key, as the
//! object's would be. A completed object's entry names its parts, which
//! stay where they are.

use std::num::NonZeroU16;
use std::time::SystemTime;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::catalog::{Catalog, Filling, Refused, keys_of, part_key, upload_key};
use crate::entry::{Body, ETag, Entry, Moment, Upload};
use crate::name::{BucketName, ObjectKey};
use crate::store::{Put, Store, When};
use crate::upload::{LEAST_PART, MOST_PARTS, Parts, UploadId};

/// The most parts a scan of an upload's parts returns at once.
const PAGE: usize = 1000;

/// The uploads in parts of a [`Catalog`].
#[derive(Debug)]
pub struct Uploads<'c, S> {
    catalog: &'c Catalog<S>,
}

impl<'c, S: Store> Uploads<'c, S> {
    /// The uploads of `catalog`.
    #[must_use]
    pub const fn of(catalog: &'c Catalog<S>) -> Self {
        Self { catalog }
    }

    /// The store the catalog lies in.
    const fn store(&self) -> &S {
        self.catalog.store()
    }

    /// Begins an upload in parts of `upload`'s type and metadata, whose
    /// own body is not used, to `key` in `bucket`, at `now`: its id.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::MetadataTooLarge`], or the
    /// store failed.
    pub async fn begin(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        upload: Upload,
        now: SystemTime,
    ) -> Result<UploadId, Refused> {
        self.catalog.exists(bucket).await?;
        let described = described(upload, now)?;
        let id = UploadId::new(&keys_of(bucket, key.as_str()), now);
        let mut record = Vec::new();
        put_bytes(&mut record, key.as_str().as_bytes()).map_err(|_| Refused::TooLarge)?;
        record.extend(described.encode().map_err(|_| Refused::MetadataTooLarge)?);
        let begun = upload_key(bucket, id);
        let (Put::Stored | Put::Present) = self
            .catalog
            .store()
            .put(begun, record, When::Always)
            .await?;
        Ok(id)
    }

    /// A body to put as part `number` of the upload `id` to `key` in
    /// `bucket`, a piece at a time, with [`Catalog::fill`] and then
    /// [`Uploads::finish_part`].
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchUpload`], [`Refused::InvalidPart`] for a number
    /// past [`MOST_PARTS`], or the store failed.
    pub async fn part(
        &self,
        (bucket, key, id): (&BucketName, &ObjectKey, UploadId),
        number: NonZeroU16,
    ) -> Result<Filling, Refused> {
        if number.get() > MOST_PARTS {
            return Err(Refused::InvalidPart);
        }
        let _begun = self.begun((bucket, key, id)).await?;
        Ok(Filling::at(bucket, key))
    }

    /// Records the body `filling` took as part `number` of the upload `id`,
    /// at `now`, in place of any part put before with that number: its
    /// tag.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchUpload`] once the upload ended, or the store
    /// failed.
    pub async fn finish_part(
        &self,
        mut filling: Filling,
        (id, number): (UploadId, NonZeroU16),
        now: SystemTime,
    ) -> Result<ETag, Refused> {
        let (measured, body) = self.catalog.closed(&mut filling).await?;
        let (bucket, key) = filling.into_at();
        let _still = self.begun((&bucket, &key, id)).await?;
        let entry = Upload::of(Vec::new()).recorded(Moment::of(now), measured, body);
        let record = entry.encode().map_err(|_| Refused::TooLarge)?;
        let (Put::Stored | Put::Present) = self
            .store()
            .put(part_key(&bucket, id, number), record, When::Always)
            .await?;
        Ok(entry.etag())
    }

    /// Completes the upload `id` to `key` in `bucket` with `listed`, the parts it
    /// keeps, each a number and the tag it was put with, in rising order,
    /// at `now`, as `when` says: the entry of the object. The parts it
    /// does not keep are deleted.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchUpload`], [`Refused::InvalidPartOrder`] for parts
    /// not listed in rising order, [`Refused::InvalidPart`] for a part not
    /// put or put with another tag, [`Refused::EntityTooSmall`] for a part
    /// but the last smaller than [`LEAST_PART`], [`Refused::Precondition`],
    /// or the store failed.
    pub async fn complete(
        &self,
        (bucket, key, id): (&BucketName, &ObjectKey, UploadId),
        listed: &[(NonZeroU16, ETag)],
        when: When,
        now: SystemTime,
    ) -> Result<Entry, Refused> {
        let upload = self.begun((bucket, key, id)).await?;
        if listed.is_empty()
            || listed
                .windows(2)
                .any(|pair| matches!(pair, [a, b] if a.0 >= b.0))
        {
            return Err(Refused::InvalidPartOrder);
        }
        let mut parts = Vec::new();
        let mut tags = Vec::new();
        for (at, (number, tag)) in listed.iter().enumerate() {
            let part = self.catalog.part_entry(bucket, id, *number).await?;
            if part.etag() != *tag {
                return Err(Refused::InvalidPart);
            }
            if part.size() < LEAST_PART && at.saturating_add(1) < listed.len() {
                return Err(Refused::EntityTooSmall);
            }
            parts.push((*number, part.size()));
            tags.push(*tag);
        }
        let etag = ETag::of_parts(&tags).ok_or(Refused::InvalidPart)?;
        let parts = Parts::new(id, parts);
        let entry = upload.recorded(Moment::of(now), (parts.size(), etag), Body::Parts(parts));
        let recorded = self.catalog.record((bucket, key), entry, when).await?;
        self.catalog.store().delete(upload_key(bucket, id)).await?;
        self.unlist(bucket, id, listed).await?;
        Ok(recorded)
    }

    /// Aborts the upload `id` to `key` in `bucket`: deletes its record
    /// and its parts.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchUpload`], or the store failed.
    pub async fn abort(
        &self,
        (bucket, key, id): (&BucketName, &ObjectKey, UploadId),
    ) -> Result<(), Refused> {
        let _begun = self.begun((bucket, key, id)).await?;
        self.catalog.store().delete(upload_key(bucket, id)).await?;
        self.unlist(bucket, id, &[]).await
    }

    /// The description of the upload `id` to `key` in `bucket`:
    /// [`Refused::NoSuchUpload`] for an upload to another key.
    async fn begun(
        &self,
        (bucket, key, id): (&BucketName, &ObjectKey, UploadId),
    ) -> Result<Upload, Refused> {
        let record = self
            .store()
            .get(&upload_key(bucket, id))
            .await?
            .ok_or(Refused::NoSuchUpload)?;
        let (begun_at, entry) = begun(&record).map_err(|_| Refused::Corrupt)?;
        if begun_at != *key {
            return Err(Refused::NoSuchUpload);
        }
        Ok(entry.described())
    }

    /// Deletes the parts of the upload `id` to `bucket` that `kept` does
    /// not list.
    async fn unlist(
        &self,
        bucket: &BucketName,
        id: UploadId,
        kept: &[(NonZeroU16, ETag)],
    ) -> Result<(), Refused> {
        let start = part_key(bucket, id, NonZeroU16::MIN);
        let end = [upload_key(bucket, id).as_slice(), b"0"].concat();
        let mut from = start;
        loop {
            let found = self.store().scan(&from, &end, PAGE).await?;
            let Some((last, _)) = found.last() else {
                return Ok(());
            };
            from = [last.as_slice(), &[0]].concat();
            let stale = found.into_iter().map(|(part, _)| part).filter(|part| {
                let number = part.rsplit(|byte| *byte == b'/').next().and_then(number_of);
                !number.is_some_and(|number| listed(kept, number))
            });
            for part in stale {
                self.store().delete(part).await?;
            }
        }
    }
}

/// Whether `kept` lists part `number`.
fn listed(kept: &[(NonZeroU16, ETag)], number: NonZeroU16) -> bool {
    kept.iter().any(|(listed, _)| *listed == number)
}

/// The entry that describes an upload of `upload`'s type and metadata,
/// begun at `now`, with no body.
fn described(upload: Upload, now: SystemTime) -> Result<Entry, Refused> {
    if upload.overnoted() == crate::entry::Overnoted::Over {
        return Err(Refused::MetadataTooLarge);
    }
    let (upload, _) = upload.take_body();
    Ok(upload.recorded(
        Moment::of(now),
        (0, ETag::of(&[])),
        Body::Inline(Vec::new()),
    ))
}

/// The key and description a begun upload's record holds.
pub(crate) fn begun(record: &[u8]) -> Result<(ObjectKey, Entry), DecodeError> {
    let mut reader = Reader::new(record);
    let key = std::str::from_utf8(reader.bytes()?)
        .map_err(|_| DecodeError::Invalid)?
        .parse()
        .map_err(|_| DecodeError::Invalid)?;
    let rest = reader.take(reader.remaining())?;
    Ok((key, Entry::decode(rest)?))
}

/// The number a part's key ends with.
fn number_of(end: &[u8]) -> Option<NonZeroU16> {
    let digits = std::str::from_utf8(end).ok()?;
    NonZeroU16::new(u16::from_str_radix(digits, 16).ok()?)
}
