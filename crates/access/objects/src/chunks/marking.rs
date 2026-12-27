//! What a namespace's chunks are still held for: the mark of a mark and
//! sweep. A chunk is held before the catalog names it, so a chunk the
//! catalog does not name may be one a put is still holding: only one
//! held more than [`GRACE`] ago and named by nothing is swept.
//!
//! An upload's parts are its own entries, which can outlast it: an
//! upload completed and then put over, or one whose abort was cut short,
//! leaves parts that nothing reads. Marking deletes those, once they are
//! older than [`GRACE`], before it marks what the parts left name.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::{ChunkName, Shards};
use oleaph_shard::NamespaceId;

use crate::catalog::{Catalog, Refused, keys_of, uploads_of};
use crate::entry::{Body, Entry, Moment};
use crate::name::BucketName;
use crate::store::Store;
use crate::store::keys::Keys;
use crate::upload::UploadId;

/// How long a chunk, or an upload's part, that nothing names is kept
/// before it is swept: longer than any put takes.
pub const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// The most keys a scan of the catalog returns at once.
const PAGE: usize = 1000;

/// The chunks a catalog names, each with the keys whose shards keep it:
/// those of the objects it is of. The chunks of an object share its key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks(BTreeMap<ChunkName, Vec<Arc<[u8]>>>);

impl Marks {
    /// Whether the catalog names the chunk `name`.
    #[must_use]
    pub fn names(&self, name: ChunkName) -> bool {
        self.0.contains_key(&name)
    }

    /// The chunks the catalog names, in order, each with a key whose shard
    /// keeps it: that of an object it is of.
    pub fn iter(&self) -> impl Iterator<Item = (ChunkName, &[u8])> {
        self.0
            .iter()
            .filter_map(|(name, keys)| Some((*name, keys.first()?.as_ref())))
    }

    /// The keys of the objects the chunk `name` is of. The shards that hold
    /// them all keep it, so an object that shares a chunk with another
    /// does not depend on where the other is.
    pub fn keys(&self, name: ChunkName) -> impl Iterator<Item = &[u8]> {
        self.at(name).map(AsRef::as_ref)
    }

    /// The keys of the objects the chunk `name` is of, to keep.
    pub(super) fn at(&self, name: ChunkName) -> impl Iterator<Item = &Arc<[u8]>> {
        self.0.get(&name).into_iter().flatten()
    }

    /// How many chunks the catalog names.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the catalog names no chunk.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Marks the chunks `body`, of the object at `at`, lies in.
    fn mark(&mut self, at: &[u8], body: &Body) {
        if let Body::Chunks(names) = body {
            let at: Arc<[u8]> = at.into();
            for name in names {
                self.add(*name, Arc::clone(&at));
            }
        }
    }

    /// Marks the chunk `name`, of the object at `at`.
    fn add(&mut self, name: ChunkName, at: Arc<[u8]>) {
        let keys = self.0.entry(name).or_default();
        // An object is marked at once, or part by part, in a row.
        if keys.last() != Some(&at) {
            keys.push(at);
        }
    }
}

impl FromIterator<(ChunkName, Vec<u8>)> for Marks {
    fn from_iter<I: IntoIterator<Item = (ChunkName, Vec<u8>)>>(iter: I) -> Self {
        let mut marks = Self::default();
        for (name, at) in iter {
            marks.add(name, at.into());
        }
        marks
    }
}

/// The chunks that the catalog of a namespace named at a moment.
#[derive(Debug, Clone)]
pub struct Marked {
    namespace: NamespaceId,
    marks: Arc<Marks>,
    at: SystemTime,
}

impl Marked {
    /// Those that the catalog of `namespace`, reached through `shards`, names
    /// at `now`, marked as [`Marking::mark`] says. It is read as it is now,
    /// even by one that lags behind: what an old catalog does not name yet
    /// would be swept.
    ///
    /// # Errors
    ///
    /// Those of [`Marking::mark`].
    pub async fn read(
        shards: &impl Shards,
        namespace: NamespaceId,
        now: SystemTime,
    ) -> Result<Self, Refused> {
        let catalog = Catalog::new(Keys::current(shards, namespace));
        let marks = Marking::of(&catalog).mark(now).await?;
        Ok(Self {
            namespace,
            marks: Arc::new(marks),
            at: now,
        })
    }

    /// The namespace.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// The chunks.
    #[must_use]
    pub const fn marks(&self) -> &Arc<Marks> {
        &self.marks
    }

    /// The moment.
    #[must_use]
    pub const fn at(&self) -> SystemTime {
        self.at
    }
}

/// The marking of the chunks a [`Catalog`] names.
#[derive(Debug)]
pub struct Marking<'c, S> {
    catalog: &'c Catalog<S>,
}

impl<'c, S: Store> Marking<'c, S> {
    /// The marking of `catalog`'s chunks.
    #[must_use]
    pub const fn of(catalog: &'c Catalog<S>) -> Self {
        Self { catalog }
    }

    /// The chunks the catalog names at `now`, once it deleted the parts
    /// older than [`GRACE`] of uploads that neither go on nor make up an
    /// object.
    ///
    /// Each bucket's uploads are read before its objects: an upload that
    /// completes in between is either seen going on or seen in the
    /// object it made, since the object is put before the upload ends.
    ///
    /// # Errors
    ///
    /// [`Refused::Corrupt`] when an entry does not decode, so that no
    /// chunk is swept for a catalog not read whole, or the store failed.
    pub async fn mark(&self, now: SystemTime) -> Result<Marks, Refused> {
        let mut marks = Marks::default();
        let before = Moment::of(now.checked_sub(GRACE).unwrap_or(SystemTime::UNIX_EPOCH));
        for (bucket, _) in self.catalog.buckets().await? {
            self.bucket(&bucket, before, &mut marks).await?;
        }
        Ok(marks)
    }

    /// Marks the chunks `bucket` names, once it deleted the parts put
    /// before `before` that nothing reads.
    async fn bucket(
        &self,
        bucket: &BucketName,
        before: Moment,
        marks: &mut Marks,
    ) -> Result<(), Refused> {
        let uploads = self.uploads(bucket).await?;
        let made = self.objects(bucket, marks).await?;
        for (key, part) in uploads.parts {
            let of = made
                .get(&part.upload)
                .or_else(|| uploads.going.get(&part.upload));
            // One nothing reads any more is looked for by its own key, and
            // is still named as long as its entry is there: one that could
            // not be deleted is tried again the next time.
            let read = of.is_some() || part.entry.created() >= before;
            if read || self.catalog.store().delete(key.clone()).await.is_err() {
                marks.mark(of.unwrap_or(&key), part.entry.body());
            }
        }
        Ok(())
    }

    /// The uploads of `bucket`: those going on, and every part.
    async fn uploads(&self, bucket: &BucketName) -> Result<Uploaded, Refused> {
        let start = uploads_of(bucket);
        let mut uploaded = Uploaded::default();
        self.scan(&start, |key, value| {
            let rest = key.get(start.len()..).ok_or(Refused::Corrupt)?;
            let rest = std::str::from_utf8(rest).map_err(|_| Refused::Corrupt)?;
            match rest.split_once('/') {
                None => {
                    let id = rest.parse().map_err(|_| Refused::Corrupt)?;
                    let (of, _) = Entry::decode_of(value).map_err(|_| Refused::Corrupt)?;
                    let _new = uploaded.going.insert(id, keys_of(bucket, of.as_str()));
                }
                Some((id, _)) => {
                    let upload = id.parse().map_err(|_| Refused::Corrupt)?;
                    let entry = Entry::decode(value).map_err(|_| Refused::Corrupt)?;
                    let part = Part { upload, entry };
                    uploaded.parts.push((key.to_vec(), part));
                }
            }
            Ok(())
        })
        .await?;
        Ok(uploaded)
    }

    /// Marks the chunks the objects of `bucket` lie in: the uploads whose
    /// parts make some up, each with the key of such an object.
    async fn objects(
        &self,
        bucket: &BucketName,
        marks: &mut Marks,
    ) -> Result<BTreeMap<UploadId, Vec<u8>>, Refused> {
        let mut made = BTreeMap::new();
        self.scan(&keys_of(bucket, ""), |key, value| {
            let entry = Entry::decode(value).map_err(|_| Refused::Corrupt)?;
            if let Body::Parts(parts) = entry.body() {
                let _new = made.insert(parts.upload(), key.to_vec());
            }
            marks.mark(key, entry.body());
            Ok(())
        })
        .await?;
        Ok(made)
    }

    /// Calls `each` with every key that starts with `prefix`, in order,
    /// and its value.
    async fn scan(
        &self,
        prefix: &[u8],
        mut each: impl FnMut(&[u8], &[u8]) -> Result<(), Refused>,
    ) -> Result<(), Refused> {
        let end = crate::catalog::past(prefix);
        let mut from = prefix.to_vec();
        loop {
            let found = self.catalog.store().scan(&from, &end, PAGE).await?;
            let Some((last, _)) = found.last() else {
                return Ok(());
            };
            let next = [last.as_slice(), &[0]].concat();
            for (key, value) in &found {
                each(key, value)?;
            }
            from = next;
        }
    }
}

/// The uploads of a bucket.
#[derive(Debug, Default)]
struct Uploaded {
    /// Those going on, begun, neither completed nor aborted: each with the
    /// key of the object it is to make.
    going: BTreeMap<UploadId, Vec<u8>>,
    /// Every part, at its key.
    parts: Vec<(Vec<u8>, Part)>,
}

/// A part of an upload.
#[derive(Debug)]
struct Part {
    /// The upload it is a part of.
    upload: UploadId,
    /// Its entry.
    entry: Entry,
}
