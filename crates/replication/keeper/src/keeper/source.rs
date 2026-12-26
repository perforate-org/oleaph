//! What is copied, as whoever copies it reads it: a bucket, or files.

use oleaph_client::{Chunk, ChunkName};
use oleaph_objects::{Body, BucketName, Contents, Entry, ObjectKey, Refused, Store};

use crate::page::{Laid, Object};
use crate::trouble::Trouble;

/// Something that holds objects by their keys.
pub(crate) trait Source: Send + Sync {
    /// What it says of an object without its body.
    type Record: Send + Sync;

    /// The first objects past `after`, or from the first on, in order: none
    /// once there are no more.
    fn objects(
        &self,
        after: Option<&ObjectKey>,
    ) -> impl Future<Output = Result<Vec<(ObjectKey, Self::Record)>, Trouble>> + Send;

    /// The object at `key` as it is now, if there is one.
    fn object(
        &self,
        key: &ObjectKey,
    ) -> impl Future<Output = Result<Option<Self::Record>, Trouble>> + Send;

    /// Whether `record` is still of `object`, which a copy holds.
    fn is_of(&self, object: &Object, record: &Self::Record) -> bool;

    /// The object at `key` that `record` is of, and its chunks: `None` when its
    /// body cannot be read, as it is another by now.
    fn lay(
        &self,
        key: &ObjectKey,
        record: &Self::Record,
    ) -> impl Future<Output = Result<Option<(Object, Vec<Wanted>)>, Trouble>> + Send;

    /// The chunk `name` of the object at `key`, if it is held.
    fn chunk(
        &self,
        key: &ObjectKey,
        name: ChunkName,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Trouble>> + Send;
}

/// A chunk that a copy is to hold.
#[derive(Debug)]
pub(crate) struct Wanted {
    pub name: ChunkName,
    pub lies: Lies,
}

/// Where a chunk is got from.
#[derive(Debug)]
pub(crate) enum Lies {
    /// It was read with its object.
    Here(Vec<u8>),
    /// The source has it, as one of this object.
    There(ObjectKey),
}

/// A bucket of a catalog.
#[derive(Debug)]
pub(crate) struct Shelved<'c, S> {
    contents: Contents<'c, S>,
    bucket: &'c BucketName,
}

impl<'c, S: Store> Shelved<'c, S> {
    /// The one called `bucket`, which `contents` has.
    pub(crate) const fn new(contents: Contents<'c, S>, bucket: &'c BucketName) -> Self {
        Self { contents, bucket }
    }

    /// The object at `key` that `entry` records, and its chunks.
    async fn laid(&self, key: &ObjectKey, entry: &Entry) -> Result<(Object, Vec<Wanted>), Refused> {
        let mut wanted = Vec::new();
        let mut parts = Vec::new();
        let mut whole = Vec::new();
        for (number, body) in self.contents.bodies(self.bucket, entry).await? {
            let chunks = match body {
                Body::Inline(bytes) if bytes.is_empty() => Vec::new(),
                Body::Inline(bytes) => {
                    let name = ChunkName::of(&bytes);
                    let lies = Lies::Here(bytes);
                    wanted.push(Wanted { name, lies });
                    vec![name]
                }
                Body::Chunks(names) => {
                    wanted.extend(names.iter().map(|name| Wanted {
                        name: *name,
                        lies: Lies::There(key.clone()),
                    }));
                    names
                }
                // No part lies in parts, nor does this know another body.
                Body::Parts(_) | _ => return Err(Refused::Corrupt),
            };
            match number {
                Some(number) => parts.push((number, chunks)),
                None => whole = chunks,
            }
        }
        let laid = if parts.is_empty() {
            Laid::Whole(whole)
        } else {
            Laid::Parts(parts)
        };
        Ok((Object::of(entry, laid), wanted))
    }
}

impl<S: Store> Source for Shelved<'_, S> {
    type Record = Entry;

    async fn objects(&self, after: Option<&ObjectKey>) -> Result<Vec<(ObjectKey, Entry)>, Trouble> {
        Ok(self.contents.objects(self.bucket, after).await?)
    }

    async fn object(&self, key: &ObjectKey) -> Result<Option<Entry>, Trouble> {
        Ok(self.contents.object(self.bucket, key).await?)
    }

    fn is_of(&self, object: &Object, record: &Entry) -> bool {
        object.is_of(record)
    }

    async fn lay(
        &self,
        key: &ObjectKey,
        record: &Entry,
    ) -> Result<Option<(Object, Vec<Wanted>)>, Trouble> {
        match self.laid(key, record).await {
            Ok(laid) => Ok(Some(laid)),
            Err(Refused::InvalidPart) => Ok(None),
            Err(refused) => Err(refused.into()),
        }
    }

    async fn chunk(&self, key: &ObjectKey, name: ChunkName) -> Result<Option<Vec<u8>>, Trouble> {
        let chunk = self.contents.chunk((self.bucket, key), name).await?;
        Ok(chunk.map(Chunk::into_bytes))
    }
}
