//! The catalog of a namespace's buckets and objects, in its keys.

use std::future::Future;
use std::num::NonZeroU16;
use std::ops::Range;
use std::time::SystemTime;

use oleaph_client::{Chunk, ChunkName, MOST_CHUNK};
use oleaph_storage::{AppName, Charge, ENTRIES, OBJECTS};

use crate::entry::{
    Body, Bucket, ETag, Entry, MOST_BODY, MOST_INLINE, Measuring, Moment, Overnoted, Upload,
};
use crate::name::{BucketName, ObjectKey};
use crate::upload::{Parts, UploadId};
use crate::voucher::VoucherId;

/// Where the keys of the buckets start, after [`OBJECTS`]: `_` starts
/// no bucket's name.
const BUCKETS: &[u8] = b"_/";

/// Where the keys of a bucket's objects start, after its name: the
/// shard counts what their entries charge ([`Charge`]).
const KEYS: &[u8] = ENTRIES;

/// Where the keys of a bucket's uploads in parts start, after its name.
const UPLOADS: &[u8] = b"/u/";

/// Where the keys of a bucket's vouchers start, after its name.
const VOUCHERS: &[u8] = b"/g/";

/// The most buckets a namespace lists.
const MOST_BUCKETS: usize = 10_000;

/// The most objects and common prefixes one listing returns, as S3
/// returns at most.
pub const MOST_LISTED: usize = 1000;

/// Why the store under a catalog failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the store failed: {0}")]
pub struct Failed(String);

impl Failed {
    /// A failure that `why` explains.
    #[must_use]
    pub fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }
}

/// When a [`Store`] puts a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum When {
    /// Whatever the key holds.
    Always,
    /// Only when the key holds nothing.
    Absent,
}

/// What a [`Store`] did with a value it was asked to put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Put {
    /// It stored it.
    Stored,
    /// It stored nothing: the key held a value and the put was
    /// [`When::Absent`].
    Present,
}

/// Keys a [`Store`] found, in order, with their values.
pub type Found = Vec<(Vec<u8>, Vec<u8>)>;

/// The keys of a namespace a catalog lies in.
pub trait Store: Send + Sync {
    /// What `key` holds.
    fn get(&self, key: &[u8]) -> impl Future<Output = Result<Option<Vec<u8>>, Failed>> + Send;

    /// The first `most` keys from `start` (included) to `end` (not), in
    /// order, with their values.
    fn scan(
        &self,
        start: &[u8],
        end: &[u8],
        most: usize,
    ) -> impl Future<Output = Result<Found, Failed>> + Send;

    /// Puts `value` at `key`, as `when` says.
    fn put(
        &self,
        key: Vec<u8>,
        value: Vec<u8>,
        when: When,
    ) -> impl Future<Output = Result<Put, Failed>> + Send;

    /// Deletes what `key` holds, if anything.
    fn delete(&self, key: Vec<u8>) -> impl Future<Output = Result<(), Failed>> + Send;

    /// Has `chunk` held beside the shard that holds `key`, once and for
    /// all, outside its history.
    fn hold(&self, key: &[u8], chunk: &Chunk) -> impl Future<Output = Result<(), Failed>> + Send;

    /// The chunk named `name` held beside the shard that holds `key`, if
    /// it is held there.
    fn chunk(
        &self,
        key: &[u8],
        name: ChunkName,
    ) -> impl Future<Output = Result<Option<Chunk>, Failed>> + Send;

    /// The app whose call reaches the keys by it, if an app's call does:
    /// a bucket an app makes is its own, and closed to every other
    /// store. None reaches them from outside the namespace's apps, as an
    /// S3 client does.
    fn app(&self) -> Option<&AppName> {
        None
    }
}

/// Why a catalog did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// The bucket does not exist.
    #[error("no such bucket")]
    NoSuchBucket,
    /// The bucket exists already.
    #[error("the bucket exists")]
    BucketExists,
    /// The bucket still holds objects.
    #[error("the bucket is not empty")]
    BucketNotEmpty,
    /// The object does not exist.
    #[error("no such key")]
    NoSuchKey,
    /// The body is longer than one put takes ([`MOST_BODY`]).
    #[error("the body is too long")]
    TooLarge,
    /// The metadata is longer than [`crate::MOST_METADATA`].
    #[error("the metadata is too long")]
    MetadataTooLarge,
    /// The object exists, and the put was only for one that does not.
    #[error("the object exists")]
    Precondition,
    /// What the catalog holds does not decode.
    #[error("the catalog holds what does not decode")]
    Corrupt,
    /// A chunk of the body is held nowhere it was asked for.
    #[error("a chunk of the body is lost")]
    Lost,
    /// The range of the body asked for lies outside it.
    #[error("the range lies outside the body")]
    Outside,
    /// The upload in parts does not exist, or it ended.
    #[error("no such upload")]
    NoSuchUpload,
    /// A part named was not put, was put with another tag, or its number
    /// lies past [`crate::MOST_PARTS`].
    #[error("a part named is not one put")]
    InvalidPart,
    /// The parts named are not in rising order, or none are named.
    #[error("the parts named are not in rising order")]
    InvalidPartOrder,
    /// A part but the last is smaller than [`crate::LEAST_PART`].
    #[error("a part is too small")]
    EntityTooSmall,
    /// An app made the bucket, and it is closed to everyone else.
    #[error("the bucket is another's")]
    Owned,
    /// No voucher lets what was asked: the bucket holds none for the
    /// secret, or it lets another key, another access or another holder,
    /// or it expired.
    #[error("no voucher lets it")]
    Unvouched,
    /// The store failed.
    #[error(transparent)]
    Store(#[from] Failed),
}

/// Where a listing resumes: past the last object or common prefix the
/// listing before it returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume(Vec<u8>);

impl Resume {
    /// Its bytes, to carry to the next request.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The point that [`Resume::as_bytes`] gave as `bytes`.
    #[must_use]
    pub const fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

/// Which objects of a bucket to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    prefix: String,
    delimiter: Option<String>,
    after: Option<String>,
    resume: Option<Resume>,
    most: usize,
}

impl Listing {
    /// Every object, the first [`MOST_LISTED`] of them.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            prefix: String::new(),
            delimiter: None,
            after: None,
            resume: None,
            most: MOST_LISTED,
        }
    }

    /// The same listing, of the keys that start with `prefix`.
    #[must_use]
    pub fn under(self, prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            ..self
        }
    }

    /// The same listing, where the keys that hold `delimiter` after the
    /// prefix are listed once, up to it, as a common prefix.
    #[must_use]
    pub fn split_at(self, delimiter: impl Into<String>) -> Self {
        let delimiter = delimiter.into();
        Self {
            delimiter: (!delimiter.is_empty()).then_some(delimiter),
            ..self
        }
    }

    /// The same listing, of the keys after `key`.
    #[must_use]
    pub fn after(self, key: impl Into<String>) -> Self {
        Self {
            after: Some(key.into()),
            ..self
        }
    }

    /// The same listing, from where one before it stopped.
    #[must_use]
    pub fn resuming(self, resume: Resume) -> Self {
        Self {
            resume: Some(resume),
            ..self
        }
    }

    /// The same listing, of at most `most` objects and common prefixes
    /// (at least 1 and at most [`MOST_LISTED`]).
    #[must_use]
    pub fn at_most(self, most: usize) -> Self {
        Self {
            most: most.clamp(1, MOST_LISTED),
            ..self
        }
    }
}

/// What a listing found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    objects: Vec<(ObjectKey, Entry)>,
    prefixes: Vec<String>,
    next: Option<Resume>,
}

impl Listed {
    /// The objects, in key order.
    #[must_use]
    pub fn objects(&self) -> &[(ObjectKey, Entry)] {
        &self.objects
    }

    /// The common prefixes, in order.
    #[must_use]
    pub fn prefixes(&self) -> &[String] {
        &self.prefixes
    }

    /// Where the next listing resumes, when this one stopped before the
    /// end.
    #[must_use]
    pub const fn next(&self) -> Option<&Resume> {
        self.next.as_ref()
    }

    /// Takes the objects in `found`, keys of `bucket` that start with
    /// `keys`, up to the first that falls under a common prefix of
    /// `listing`, which it takes instead: where to scan next.
    fn gather(
        &mut self,
        found: Found,
        (bucket, keys): (&BucketName, &[u8]),
        listing: &Listing,
    ) -> Result<Vec<u8>, Refused> {
        let mut cursor = Vec::new();
        for (full, value) in found {
            let name = full.strip_prefix(keys).ok_or(Refused::Corrupt)?;
            let name = ObjectKey::of_bytes(name).map_err(|_| Refused::Corrupt)?;
            if let Some(common) = common_prefix(&name, listing) {
                cursor = past(&keys_of(bucket, &common));
                self.prefixes.push(common);
                return Ok(cursor);
            }
            cursor = next_key(&full);
            let entry = Entry::decode(&value).map_err(|_| Refused::Corrupt)?;
            self.objects.push((name, entry));
        }
        Ok(cursor)
    }
}

/// The buckets and objects of a namespace, whose records lie in its
/// keys:
///
/// | Key | Holds |
/// |-----|-------|
/// | `objects/_/<bucket>` | the bucket ([`Bucket`]) |
/// | `objects/<bucket>/k/<key>` | the object ([`Entry`]) |
///
/// Uploads in parts ([`crate::Uploads`]) and vouchers
/// ([`crate::Vouchers`]) lie beside a bucket's objects.
#[derive(Debug, Clone)]
pub struct Catalog<S> {
    store: S,
}

impl<S: Store> Catalog<S> {
    /// The catalog that lies in `store`: a bucket an app made opens only
    /// to the store that app's calls reach the keys by.
    pub const fn new(store: S) -> Self {
        Self { store }
    }

    /// Makes `bucket`, at `now`: an app's own, for a catalog an app
    /// reaches.
    ///
    /// # Errors
    ///
    /// [`Refused::BucketExists`], or the store failed.
    pub async fn create(&self, bucket: &BucketName, now: SystemTime) -> Result<(), Refused> {
        let record = Bucket::new(Moment::of(now), self.store.app().cloned()).encode();
        match self
            .store
            .put(bucket_key(bucket), record, When::Absent)
            .await?
        {
            Put::Stored => Ok(()),
            Put::Present => Err(Refused::BucketExists),
        }
    }

    /// Deletes `bucket`, which must hold no object.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::BucketNotEmpty`], or the
    /// store failed.
    pub async fn remove(&self, bucket: &BucketName) -> Result<(), Refused> {
        self.exists(bucket).await?;
        let start = keys_of(bucket, "");
        let end = past(&start);
        if !self.store.scan(&start, &end, 1).await?.is_empty() {
            return Err(Refused::BucketNotEmpty);
        }
        Ok(self.store.delete(bucket_key(bucket)).await?)
    }

    /// Every bucket, by name, the ones closed to it too.
    ///
    /// # Errors
    ///
    /// [`Refused::Corrupt`], or the store failed.
    pub async fn buckets(&self) -> Result<Vec<(BucketName, Bucket)>, Refused> {
        let start = [OBJECTS, BUCKETS].concat();
        let end = past(&start);
        let found = self.store.scan(&start, &end, MOST_BUCKETS).await?;
        found
            .into_iter()
            .map(|(key, value)| {
                let name = key.strip_prefix(start.as_slice()).ok_or(Refused::Corrupt)?;
                let name = BucketName::of_bytes(name).map_err(|_| Refused::Corrupt)?;
                Ok((name, Bucket::decode(&value).map_err(|_| Refused::Corrupt)?))
            })
            .collect()
    }

    /// The record of `bucket`.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Owned`] when an app owns it
    /// that the catalog does not act for, [`Refused::Corrupt`], or the
    /// store failed.
    pub async fn bucket(&self, bucket: &BucketName) -> Result<Bucket, Refused> {
        let record = self.recorded(bucket).await?;
        match record.owner() {
            Some(owner) if Some(owner) != self.store.app() => Err(Refused::Owned),
            Some(_) | None => Ok(record),
        }
    }

    /// Puts `upload` in `bucket` at `key`, at `now`, as `when` says: the
    /// entry that records it.
    ///
    /// # Errors
    ///
    /// [`Refused::TooLarge`], [`Refused::MetadataTooLarge`],
    /// [`Refused::NoSuchBucket`], [`Refused::Precondition`] when `when` is
    /// [`When::Absent`] and the key holds an object, or the store failed.
    pub async fn put(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        upload: Upload,
        when: When,
        now: SystemTime,
    ) -> Result<Entry, Refused> {
        if upload.len() > MOST_BODY {
            return Err(Refused::TooLarge);
        }
        if upload.overnoted() == Overnoted::Over {
            return Err(Refused::MetadataTooLarge);
        }
        let (upload, body) = upload.take_body();
        let mut filling = self.filling((bucket, key)).await?;
        self.fill(&mut filling, &body).await?;
        self.finish(filling, upload, when, now).await
    }

    /// A body to put in `bucket` at `key` a piece at a time, with
    /// [`Catalog::fill`] and then [`Catalog::finish`], so that no more of
    /// it than a chunk is held at once.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], or the store failed.
    pub async fn filling(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
    ) -> Result<Filling, Refused> {
        self.exists(bucket).await?;
        Ok(Filling::at(bucket, key))
    }

    /// Takes `piece`, the next bytes of the body `filling` puts: each
    /// whole chunk is held as it fills.
    ///
    /// # Errors
    ///
    /// [`Refused::TooLarge`] once the body passes [`MOST_BODY`], or the
    /// store failed.
    pub async fn fill(&self, filling: &mut Filling, piece: &[u8]) -> Result<(), Refused> {
        filling.measuring.update(piece);
        if filling.measuring.size() > u64::try_from(MOST_BODY).unwrap_or(u64::MAX) {
            return Err(Refused::TooLarge);
        }
        filling.pending.extend_from_slice(piece);
        while filling.pending.len() >= MOST_CHUNK {
            let rest = filling.pending.split_off(MOST_CHUNK);
            let whole = std::mem::replace(&mut filling.pending, rest);
            self.held(filling, whole).await?;
        }
        Ok(())
    }

    /// Puts the body `filling` took, with the type and metadata of
    /// `upload`, whose own body is not used, at `now`, as `when` says: the
    /// entry that records it. A body that fits lies in the entry; a
    /// longer one in the chunks that hold it.
    ///
    /// # Errors
    ///
    /// [`Refused::MetadataTooLarge`], [`Refused::Precondition`] when
    /// `when` is [`When::Absent`] and the key holds an object, or the
    /// store failed.
    pub async fn finish(
        &self,
        mut filling: Filling,
        upload: Upload,
        when: When,
        now: SystemTime,
    ) -> Result<Entry, Refused> {
        if upload.overnoted() == Overnoted::Over {
            return Err(Refused::MetadataTooLarge);
        }
        let (measured, body) = self.closed(&mut filling).await?;
        let (bucket, key) = filling.at;
        let entry = upload.recorded(Moment::of(now), measured, body);
        self.record((&bucket, &key), entry, when).await
    }

    /// Ends the body `filling` took: its length and tag, and where it
    /// lies. A body that fits lies in the entry; a longer one in the
    /// chunks that hold it, the last of which it holds now.
    pub(crate) async fn closed(
        &self,
        filling: &mut Filling,
    ) -> Result<((u64, ETag), Body), Refused> {
        let rest = std::mem::take(&mut filling.pending);
        let body = if filling.names.is_empty() && rest.len() <= MOST_INLINE {
            Body::Inline(rest)
        } else {
            if !rest.is_empty() {
                self.held(filling, rest).await?;
            }
            Body::Chunks(std::mem::take(&mut filling.names))
        };
        Ok((std::mem::take(&mut filling.measuring).finish(), body))
    }

    /// The store the catalog lies in.
    #[must_use]
    pub const fn store(&self) -> &S {
        &self.store
    }

    /// Holds `bytes`, the next chunk of the body `filling` puts.
    async fn held(&self, filling: &mut Filling, bytes: Vec<u8>) -> Result<(), Refused> {
        let chunk = Chunk::new(bytes).ok_or(Refused::TooLarge)?;
        let (bucket, key) = &filling.at;
        self.store
            .hold(&keys_of(bucket, key.as_str()), &chunk)
            .await?;
        filling.names.push(chunk.name());
        Ok(())
    }

    /// The entry of `key` in `bucket`.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchKey`], [`Refused::NoSuchBucket`],
    /// [`Refused::Corrupt`], or the store failed.
    pub async fn get(&self, bucket: &BucketName, key: &ObjectKey) -> Result<Entry, Refused> {
        self.exists(bucket).await?;
        let held = self.store.get(&keys_of(bucket, key.as_str())).await?;
        let held = held.ok_or(Refused::NoSuchKey)?;
        Entry::decode(&held).map_err(|_| Refused::Corrupt)
    }

    /// The bytes of `range` of the body of `entry`, the entry of `key` in
    /// `bucket`.
    ///
    /// # Errors
    ///
    /// [`Refused::Outside`] for a range that does not lie in the body,
    /// [`Refused::Lost`] when a chunk it needs is held nowhere,
    /// [`Refused::Corrupt`] when one is not as long as it should be, or the
    /// store failed.
    pub async fn read(
        &self,
        at: (&BucketName, &ObjectKey),
        entry: &Entry,
        range: Range<u64>,
    ) -> Result<Vec<u8>, Refused> {
        if range.start > range.end || range.end > entry.size() {
            return Err(Refused::Outside);
        }
        match entry.body() {
            Body::Parts(parts) => self.read_parts(at, parts, range).await,
            body @ (Body::Inline(_) | Body::Chunks(_)) => self.read_body(at, body, range).await,
        }
    }

    /// The bytes of `range` of the body that lies in `parts`, of the
    /// object at `key` in `bucket`.
    async fn read_parts(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        parts: &Parts,
        range: Range<u64>,
    ) -> Result<Vec<u8>, Refused> {
        let mut read = Vec::new();
        let mut from = 0_u64;
        for (number, size) in parts.parts() {
            let to = from.saturating_add(*size);
            if from < range.end && range.start < to {
                let part = self.part_entry(bucket, parts.upload(), *number).await?;
                let within =
                    range.start.saturating_sub(from)..range.end.min(to).saturating_sub(from);
                read.extend(self.read_body((bucket, key), part.body(), within).await?);
            }
            from = to;
        }
        Ok(read)
    }

    /// The entry of part `number` of the upload `id` to `bucket`.
    pub(crate) async fn part_entry(
        &self,
        bucket: &BucketName,
        id: UploadId,
        number: NonZeroU16,
    ) -> Result<Entry, Refused> {
        let record = self
            .store
            .get(&part_key(bucket, id, number))
            .await?
            .ok_or(Refused::InvalidPart)?;
        Entry::decode(&record).map_err(|_| Refused::Corrupt)
    }

    /// The bytes of `range` of `body`, which lies in the entry or in
    /// chunks held beside the shard of the object at `key` in `bucket`.
    async fn read_body(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        body: &Body,
        range: Range<u64>,
    ) -> Result<Vec<u8>, Refused> {
        let start = usize::try_from(range.start).map_err(|_| Refused::Outside)?;
        let end = usize::try_from(range.end).map_err(|_| Refused::Outside)?;
        let names = match body {
            Body::Inline(body) => {
                return body
                    .get(start..end)
                    .map(<[u8]>::to_vec)
                    .ok_or(Refused::Corrupt);
            }
            Body::Chunks(names) => names,
            // A part's body lies in the entry or in chunks.
            Body::Parts(_) => return Err(Refused::Corrupt),
        };
        let at = keys_of(bucket, key.as_str());
        let mut read = Vec::new();
        let first = start.div_euclid(MOST_CHUNK);
        for (index, name) in names.iter().enumerate().skip(first) {
            let from = index.saturating_mul(MOST_CHUNK);
            if from >= end {
                break;
            }
            let chunk = self.store.chunk(&at, *name).await?.ok_or(Refused::Lost)?;
            let within = start.saturating_sub(from)..end.saturating_sub(from).min(MOST_CHUNK);
            read.extend_from_slice(chunk.as_bytes().get(within).ok_or(Refused::Corrupt)?);
        }
        if read.len() == end.saturating_sub(start) {
            Ok(read)
        } else {
            Err(Refused::Corrupt)
        }
    }

    /// Deletes the object at `key` in `bucket`, if there is one. The
    /// chunks its body lies in stay where they are held.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], or the store failed.
    pub async fn delete(&self, bucket: &BucketName, key: &ObjectKey) -> Result<(), Refused> {
        self.exists(bucket).await?;
        Ok(self.store.delete(keys_of(bucket, key.as_str())).await?)
    }

    /// Copies the object at `from` to `to`, at `now`: the entry of the
    /// copy.
    ///
    /// # Errors
    ///
    /// As [`Catalog::get`] of `from`, [`Refused::NoSuchBucket`] of `to`'s
    /// bucket, or the store failed.
    pub async fn copy(
        &self,
        from: (&BucketName, &ObjectKey),
        to: (&BucketName, &ObjectKey),
        now: SystemTime,
    ) -> Result<Entry, Refused> {
        let entry = self.get(from.0, from.1).await?;
        self.exists(to.0).await?;
        // The copy's shard may hold none of the body's chunks.
        match entry.body() {
            Body::Inline(_) => {}
            Body::Chunks(names) => {
                let (at, to_key) = (
                    keys_of(from.0, from.1.as_str()),
                    keys_of(to.0, to.1.as_str()),
                );
                for name in names {
                    let chunk = self.store.chunk(&at, *name).await?.ok_or(Refused::Lost)?;
                    self.store.hold(&to_key, &chunk).await?;
                }
            }
            // A copy is one body, not the source's parts.
            Body::Parts(_) => return self.refill(from, to, &entry, now).await,
        }
        self.record(to, entry.copied(Moment::of(now)), When::Always)
            .await
    }

    /// Puts the body of `entry`, the object at `from`, again at `to`, a
    /// chunk at a time, with its type and metadata, at `now`.
    async fn refill(
        &self,
        from: (&BucketName, &ObjectKey),
        to: (&BucketName, &ObjectKey),
        entry: &Entry,
        now: SystemTime,
    ) -> Result<Entry, Refused> {
        let mut filling = Filling::at(to.0, to.1);
        let step = u64::try_from(MOST_CHUNK).unwrap_or(u64::MAX);
        let mut start = 0_u64;
        while start < entry.size() {
            let end = start.saturating_add(step).min(entry.size());
            let piece = self.read(from, entry, start..end).await?;
            self.fill(&mut filling, &piece).await?;
            start = end;
        }
        self.finish(filling, entry.described(), When::Always, now)
            .await
    }

    /// The objects of `bucket` that `listing` names.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Corrupt`], or the store
    /// failed.
    pub async fn list(&self, bucket: &BucketName, listing: Listing) -> Result<Listed, Refused> {
        self.exists(bucket).await?;
        let keys = keys_of(bucket, "");
        let under = keys_of(bucket, &listing.prefix);
        let end = past(&under);
        let mut cursor = under.clone();
        if let Some(after) = &listing.after {
            cursor = cursor.max(next_key(&keys_of(bucket, after)));
        }
        if let Some(resume) = &listing.resume {
            cursor = cursor.max([keys.as_slice(), &resume.0].concat());
        }
        let mut listed = Listed {
            objects: Vec::new(),
            prefixes: Vec::new(),
            next: None,
        };
        loop {
            let room = listing
                .most
                .saturating_sub(listed.objects.len().saturating_add(listed.prefixes.len()));
            if room == 0 {
                let more = self.store.scan(&cursor, &end, 1).await?;
                let resumed = cursor.strip_prefix(keys.as_slice()).unwrap_or_default();
                listed.next = (!more.is_empty()).then(|| Resume(resumed.to_vec()));
                return Ok(listed);
            }
            let found = self.store.scan(&cursor, &end, room).await?;
            if found.is_empty() {
                return Ok(listed);
            }
            let next = listed.gather(found, (bucket, &keys), &listing)?;
            // A store that answers keys before the cursor would list the
            // same keys again and again.
            if next <= cursor {
                return Err(Refused::Corrupt);
            }
            cursor = next;
        }
    }

    /// The record of `bucket`, whoever owns it.
    pub(crate) async fn recorded(&self, bucket: &BucketName) -> Result<Bucket, Refused> {
        let held = self.store.get(&bucket_key(bucket)).await?;
        let held = held.ok_or(Refused::NoSuchBucket)?;
        Bucket::decode(&held).map_err(|_| Refused::Corrupt)
    }

    /// Whether `bucket` exists, open to the catalog.
    pub(crate) async fn exists(&self, bucket: &BucketName) -> Result<(), Refused> {
        self.bucket(bucket).await.map(drop)
    }

    /// Records `entry` at `key` in `bucket`, as `when` says: charged to
    /// the app that owns the bucket, if one does.
    pub(crate) async fn record(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        entry: Entry,
        when: When,
    ) -> Result<Entry, Refused> {
        let mut value = Vec::new();
        if let Some(owner) = self.bucket(bucket).await?.owner() {
            Charge::new(owner.clone(), entry.size()).encode(&mut value);
        }
        value.extend(entry.encode().map_err(|_| Refused::TooLarge)?);
        match self
            .store
            .put(keys_of(bucket, key.as_str()), value, when)
            .await?
        {
            Put::Stored => Ok(entry),
            Put::Present => Err(Refused::Precondition),
        }
    }
}

/// A body being put a piece at a time: see [`Catalog::filling`].
#[derive(Debug)]
pub struct Filling {
    at: (BucketName, ObjectKey),
    /// What it took past the last chunk it held.
    pending: Vec<u8>,
    /// The chunks it held, in order.
    names: Vec<ChunkName>,
    measuring: Measuring,
}

impl Filling {
    /// A body of the object at `key` in `bucket`, beside whose shard its
    /// chunks are held.
    pub(crate) fn at(bucket: &BucketName, key: &ObjectKey) -> Self {
        Self {
            at: (bucket.clone(), key.clone()),
            pending: Vec::new(),
            names: Vec::new(),
            measuring: Measuring::default(),
        }
    }

    /// The bucket and key of the object it is a body of.
    pub(crate) const fn object(&self) -> (&BucketName, &ObjectKey) {
        (&self.at.0, &self.at.1)
    }

    /// The bucket and key of the object it is a body of.
    pub(crate) fn into_at(self) -> (BucketName, ObjectKey) {
        self.at
    }
}

/// The key of the record of `bucket`.
fn bucket_key(bucket: &BucketName) -> Vec<u8> {
    [OBJECTS, BUCKETS, bucket.as_bytes()].concat()
}

/// The key of the object at `key` in `bucket`, or where they start for an
/// empty `key`.
pub(crate) fn keys_of(bucket: &BucketName, key: &str) -> Vec<u8> {
    [OBJECTS, bucket.as_bytes(), KEYS, key.as_bytes()].concat()
}

/// Where the keys of the uploads to `bucket` start.
pub(crate) fn uploads_of(bucket: &BucketName) -> Vec<u8> {
    [OBJECTS, bucket.as_bytes(), UPLOADS].concat()
}

/// The key of the record of the upload `id` in `bucket`, or, after it,
/// where the keys of its parts start.
pub(crate) fn upload_key(bucket: &BucketName, id: UploadId) -> Vec<u8> {
    [uploads_of(bucket).as_slice(), id.to_string().as_bytes()].concat()
}

/// The key of part `number` of the upload `id` to `bucket`: after the
/// upload's, `/` and the number, in four hex digits, so they sort.
pub(crate) fn part_key(bucket: &BucketName, id: UploadId, number: NonZeroU16) -> Vec<u8> {
    let at = upload_key(bucket, id);
    [at.as_slice(), format!("/{:04x}", number.get()).as_bytes()].concat()
}

/// The key of the voucher `id` of `bucket`.
pub(crate) fn voucher_key(bucket: &BucketName, id: VoucherId) -> Vec<u8> {
    [
        OBJECTS,
        bucket.as_bytes(),
        VOUCHERS,
        id.to_string().as_bytes(),
    ]
    .concat()
}

/// The first key after `key`.
fn next_key(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

/// The first key past every key that starts with `prefix`. A catalog key
/// starts with [`OBJECTS`] and holds no `0xFF` (UTF-8 never does), so
/// its last byte can be raised.
pub(crate) fn past(prefix: &[u8]) -> Vec<u8> {
    let mut past = prefix.to_vec();
    if let Some(last) = past.last_mut() {
        *last = last.saturating_add(1);
    }
    past
}

/// The common prefix `name` is listed under, if `listing` splits it at a
/// delimiter.
fn common_prefix(name: &ObjectKey, listing: &Listing) -> Option<String> {
    let delimiter = listing.delimiter.as_deref()?;
    let rest = name.as_str().strip_prefix(listing.prefix.as_str())?;
    let (before, _) = rest.split_once(delimiter)?;
    Some([listing.prefix.as_str(), before, delimiter].concat())
}
