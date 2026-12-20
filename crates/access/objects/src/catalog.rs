//! The catalog of a namespace's buckets and objects, in its keys.

use std::future::Future;
use std::time::SystemTime;

use crate::entry::{Bucket, Entry, MOST_INLINE, Moment, Overnoted, Upload};
use crate::name::{BucketName, ObjectKey};

/// Where every key of the catalog starts.
const OBJECTS: &[u8] = b"objects/";

/// Where the keys of the buckets start, after [`OBJECTS`]: `_` starts
/// no bucket's name.
const BUCKETS: &[u8] = b"_/";

/// Where the keys of a bucket's objects start, after its name.
const KEYS: &[u8] = b"/k/";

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
    /// The body is longer than the catalog keeps ([`MOST_INLINE`]).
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
#[derive(Debug, Clone)]
pub struct Catalog<S> {
    store: S,
}

impl<S: Store> Catalog<S> {
    /// The catalog that lies in `store`.
    pub const fn new(store: S) -> Self {
        Self { store }
    }

    /// Makes `bucket`, at `now`.
    ///
    /// # Errors
    ///
    /// [`Refused::BucketExists`], or the store failed.
    pub async fn create(&self, bucket: &BucketName, now: SystemTime) -> Result<(), Refused> {
        let record = Bucket::new(Moment::of(now)).encode();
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

    /// Every bucket, by name.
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
    /// [`Refused::NoSuchBucket`], [`Refused::Corrupt`], or the store
    /// failed.
    pub async fn bucket(&self, bucket: &BucketName) -> Result<Bucket, Refused> {
        let held = self.store.get(&bucket_key(bucket)).await?;
        let held = held.ok_or(Refused::NoSuchBucket)?;
        Bucket::decode(&held).map_err(|_| Refused::Corrupt)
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
        if upload.len() > MOST_INLINE {
            return Err(Refused::TooLarge);
        }
        if upload.overnoted() == Overnoted::Over {
            return Err(Refused::MetadataTooLarge);
        }
        self.exists(bucket).await?;
        let entry = upload.entry(Moment::of(now));
        self.record((bucket, key), entry, when).await
    }

    /// The entry of `key` in `bucket`.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchKey`], [`Refused::NoSuchBucket`],
    /// [`Refused::Corrupt`], or the store failed.
    pub async fn get(&self, bucket: &BucketName, key: &ObjectKey) -> Result<Entry, Refused> {
        if let Some(held) = self.store.get(&keys_of(bucket, key.as_str())).await? {
            return Entry::decode(&held).map_err(|_| Refused::Corrupt);
        }
        self.exists(bucket).await?;
        Err(Refused::NoSuchKey)
    }

    /// Deletes the object at `key` in `bucket`, if there is one.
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
        self.record(to, entry.copied(Moment::of(now)), When::Always)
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

    /// Whether `bucket` exists.
    async fn exists(&self, bucket: &BucketName) -> Result<(), Refused> {
        self.bucket(bucket).await.map(drop)
    }

    /// Records `entry` at `key` in `bucket`, as `when` says.
    async fn record(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        entry: Entry,
        when: When,
    ) -> Result<Entry, Refused> {
        let value = entry.encode().map_err(|_| Refused::TooLarge)?;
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

/// The key of the record of `bucket`.
fn bucket_key(bucket: &BucketName) -> Vec<u8> {
    [OBJECTS, BUCKETS, bucket.as_bytes()].concat()
}

/// The key of the object at `key` in `bucket`, or where they start for an
/// empty `key`.
fn keys_of(bucket: &BucketName, key: &str) -> Vec<u8> {
    [OBJECTS, bucket.as_bytes(), KEYS, key.as_bytes()].concat()
}

/// The first key after `key`.
fn next_key(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

/// The first key past every key that starts with `prefix`. A catalog key
/// starts with [`OBJECTS`] and holds no `0xFF` (UTF-8 never does), so
/// its last byte can be raised.
fn past(prefix: &[u8]) -> Vec<u8> {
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
