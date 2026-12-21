//! The buckets and objects of the namespace (Oleaph Storage), as a
//! procedure reaches them.

use crate::__bindings::oleaph::db::objects::{self as host, Fault as Told};
use crate::call::{Query, Update};
use crate::caller::Principal;

/// A bucket of the namespace's objects, by name.
///
/// Its records lie among the namespace's keys, outside the app's space:
/// the bucket's at `objects/_/<bucket>`, and its objects' under
/// `objects/<bucket>/k/`. A call declares them among its prefixes, and
/// the namespace grants them to the app, as it does for a
/// [`Shared`](crate::Shared) map. A bucket the app makes is its own: no
/// other app, and no S3 client, reaches it.
///
/// A body lies in the catalog up to 16 KiB: a procedure neither puts nor
/// reads a longer one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket(String);

impl Bucket {
    /// The bucket named `name`.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Makes the bucket, the app's own.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn create(&self, _update: &mut Update<'_>) -> Result<(), Fault> {
        Ok(host::create(&self.0)?)
    }

    /// What the catalog says of the object at `key`.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or there is no such object.
    pub fn head(&self, _query: &Query<'_>, key: &str) -> Result<Object, Fault> {
        Ok(host::head(&self.0, key)?.into())
    }

    /// The body of the object at `key`.
    ///
    /// # Errors
    ///
    /// When the database refuses it, there is no such object, or its body
    /// is longer than 16 KiB ([`Fault::TooLarge`]).
    pub fn read(&self, _query: &Query<'_>, key: &str) -> Result<Vec<u8>, Fault> {
        Ok(host::read(&self.0, key)?)
    }

    /// Puts `upload` at `key`, as `when` says: what the catalog says of it
    /// now.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or `when` is [`When::Absent`] and
    /// the key holds an object ([`Fault::Exists`]).
    pub fn put(
        &self,
        _update: &mut Update<'_>,
        key: &str,
        upload: &Upload,
        when: When,
    ) -> Result<Object, Fault> {
        let when = match when {
            When::Always => host::When::Always,
            When::Absent => host::When::Absent,
        };
        Ok(host::put(&self.0, key, &upload.0, when)?.into())
    }

    /// Deletes the object at `key`, if there is one.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn delete(&self, _update: &mut Update<'_>, key: &str) -> Result<(), Fault> {
        Ok(host::delete(&self.0, key)?)
    }

    /// The first `limit` objects, at most 1000, whose keys begin with
    /// `prefix` and come after `after` (from the first when it is empty),
    /// in order.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn list(
        &self,
        _query: &Query<'_>,
        prefix: &str,
        after: &str,
        limit: u32,
    ) -> Result<Vec<(String, Object)>, Fault> {
        let listed = host::list(&self.0, prefix, after, limit)?;
        Ok(listed
            .into_iter()
            .map(|(key, object)| (key, object.into()))
            .collect())
    }

    /// Records `voucher` by `id`, in place of any voucher by it: the
    /// SHA-256 of `oleaph 2026-12 objects voucher`, a zero byte, and a
    /// secret of 16 to 64 bytes that the voucher's holder made and keeps.
    /// Whoever redeems the secret at the node's entry reaches the
    /// objects the voucher names, though no one else reaches the bucket.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or `id` is not 32 bytes
    /// ([`Fault::Unvouchable`]).
    pub fn vouch(
        &self,
        _update: &mut Update<'_>,
        id: &[u8],
        voucher: &Voucher,
    ) -> Result<(), Fault> {
        Ok(host::vouch(&self.0, id, &voucher.0)?)
    }

    /// Revokes the voucher `id`, if the bucket holds one.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or `id` is not 32 bytes
    /// ([`Fault::Unvouchable`]).
    pub fn revoke(&self, _update: &mut Update<'_>, id: &[u8]) -> Result<(), Fault> {
        Ok(host::revoke(&self.0, id)?)
    }

    /// Opens the object at `key` to anyone, to read, until `until`, in
    /// milliseconds since the Unix epoch, as a public bucket does: a
    /// request to the node's `/_objects/<bucket>/<key>` that names no
    /// voucher reads it then. Opened again, it is open until the new
    /// `until`; a key opened before it holds an object opens it as it
    /// comes.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn open(&self, _update: &mut Update<'_>, key: &str, until: u64) -> Result<(), Fault> {
        Ok(host::open(&self.0, key, until)?)
    }

    /// Closes the object at `key`, if [`Bucket::open`] opened it.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn close(&self, _update: &mut Update<'_>, key: &str) -> Result<(), Fault> {
        Ok(host::close(&self.0, key)?)
    }
}

/// What a voucher lets: the objects whose keys begin with a prefix, to
/// read or to write, before a moment, for whoever knows its secret or
/// only for a principal who signs the request too.
#[derive(Debug, Clone)]
pub struct Voucher(host::Voucher);

impl Voucher {
    /// A voucher to read the objects under `prefix` before `until`, in
    /// milliseconds since the Unix epoch, for whoever knows its secret.
    #[must_use]
    pub fn reading(prefix: impl Into<String>, until: u64) -> Self {
        Self::letting(prefix.into(), host::Access::Read, until)
    }

    /// A voucher to put, and read, the objects under `prefix` before
    /// `until`, for whoever knows its secret.
    #[must_use]
    pub fn writing(prefix: impl Into<String>, until: u64) -> Self {
        Self::letting(prefix.into(), host::Access::Write, until)
    }

    /// The voucher that lets `access` with the objects under `prefix`
    /// before `until`.
    const fn letting(prefix: String, access: host::Access, until: u64) -> Self {
        Self(host::Voucher {
            prefix,
            access,
            until,
            holder: host::Holder::Bearer,
        })
    }

    /// The same voucher, only for `principal`, who signs the request that
    /// redeems it.
    #[must_use]
    pub fn held_by(mut self, principal: &Principal) -> Self {
        self.0.holder = host::Holder::Principal(principal.as_bytes().to_vec());
        self
    }
}

/// What a put puts: a body, its type and metadata.
#[derive(Debug, Clone)]
pub struct Upload(host::Upload);

impl Upload {
    /// An upload of `body`, of type `application/octet-stream`, with no
    /// metadata.
    #[must_use]
    pub fn of(body: Vec<u8>) -> Self {
        Self(host::Upload {
            body,
            content_type: "application/octet-stream".to_owned(),
            metadata: Vec::new(),
        })
    }

    /// The same upload, of type `content_type`.
    #[must_use]
    pub fn typed(mut self, content_type: impl Into<String>) -> Self {
        self.0.content_type = content_type.into();
        self
    }

    /// The same upload, with `name` set to `value` in its metadata.
    #[must_use]
    pub fn noting(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.0.metadata.push((name.into(), value.into()));
        self
    }
}

/// When a put puts its object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum When {
    /// Over any object at its key.
    Always,
    /// Only where its key holds no object.
    Absent,
}

/// What the catalog says of an object.
#[derive(Debug, Clone)]
pub struct Object(host::Object);

impl Object {
    /// The length of its body in bytes.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.0.size
    }

    /// Its type.
    #[must_use]
    pub fn content_type(&self) -> &str {
        &self.0.content_type
    }

    /// Its `ETag`, quoted as HTTP gives it.
    #[must_use]
    pub fn etag(&self) -> &str {
        &self.0.etag
    }

    /// The metadata it was put with, by name, the names in lowercase.
    #[must_use]
    pub fn metadata(&self) -> &[(String, String)] {
        &self.0.metadata
    }

    /// When it was put, in milliseconds since the Unix epoch.
    #[must_use]
    pub const fn created(&self) -> u64 {
        self.0.created
    }
}

impl From<host::Object> for Object {
    fn from(object: host::Object) -> Self {
        Self(object)
    }
}

/// Why the database refused an operation on objects: it wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Fault {
    /// A key it reaches lies under no prefix the call declares.
    #[error("the call declares no prefix of the key")]
    Undeclared,
    /// The call may not write: it runs as a query.
    #[error("the call may not write")]
    ReadOnly,
    /// The bucket's name or the key is not one a bucket or an object may
    /// have.
    #[error("no bucket or object may have that name")]
    Misnamed,
    /// The bucket does not exist.
    #[error("no such bucket")]
    NoSuchBucket,
    /// The bucket exists already.
    #[error("the bucket exists")]
    BucketExists,
    /// Another app made the bucket.
    #[error("the bucket is another app's")]
    Owned,
    /// The object does not exist.
    #[error("no such object")]
    NoSuchKey,
    /// The object exists, and the put was only for one that does not.
    #[error("the object exists")]
    Exists,
    /// The body is longer than 16 KiB.
    #[error("the body is too long")]
    TooLarge,
    /// The metadata is longer than 2 KiB.
    #[error("the metadata is too long")]
    MetadataTooLarge,
    /// The catalog holds what does not decode.
    #[error("the catalog holds what does not decode")]
    Corrupt,
    /// A voucher's id is not 32 bytes, its prefix is longer than a key,
    /// or its principal is longer than 29 bytes.
    #[error("no voucher may be so")]
    Unvouchable,
}

impl From<Told> for Fault {
    fn from(told: Told) -> Self {
        match told {
            Told::Undeclared => Self::Undeclared,
            Told::ReadOnly => Self::ReadOnly,
            Told::Misnamed => Self::Misnamed,
            Told::NoSuchBucket => Self::NoSuchBucket,
            Told::BucketExists => Self::BucketExists,
            Told::Owned => Self::Owned,
            Told::NoSuchKey => Self::NoSuchKey,
            Told::Exists => Self::Exists,
            Told::TooLarge => Self::TooLarge,
            Told::MetadataTooLarge => Self::MetadataTooLarge,
            Told::Corrupt => Self::Corrupt,
            Told::Unvouchable => Self::Unvouchable,
        }
    }
}

impl From<Fault> for crate::Failed {
    fn from(fault: Fault) -> Self {
        Self::with(fault.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, Object, Told, Upload, Voucher, host};
    use crate::caller::Principal;

    #[test]
    fn an_object_tells_what_the_host_said_of_it() {
        let object = Object::from(host::Object {
            size: 5,
            content_type: "text/plain".to_owned(),
            etag: "\"tag\"".to_owned(),
            metadata: vec![("by".to_owned(), "guest".to_owned())],
            created: 7,
        });
        assert_eq!(object.size(), 5);
        assert_eq!(object.content_type(), "text/plain");
        assert_eq!(object.etag(), "\"tag\"");
        assert_eq!(object.metadata(), [("by".to_owned(), "guest".to_owned())]);
        assert_eq!(object.created(), 7);
    }

    #[test]
    fn an_upload_carries_its_body_type_and_metadata() {
        let Upload(plain) = Upload::of(b"hello".to_vec());
        assert_eq!(plain.content_type, "application/octet-stream");
        assert!(plain.metadata.is_empty());
        let Upload(upload) = Upload::of(b"hello".to_vec())
            .typed("text/plain")
            .noting("by", "guest");
        assert_eq!(upload.body, b"hello");
        assert_eq!(upload.content_type, "text/plain");
        assert_eq!(upload.metadata, [("by".to_owned(), "guest".to_owned())]);
    }

    #[test]
    fn a_voucher_carries_its_prefix_access_moment_and_holder() {
        let Voucher(read) = Voucher::reading("a/", 9);
        assert_eq!(read.prefix, "a/");
        assert!(matches!(read.access, host::Access::Read));
        assert_eq!(read.until, 9);
        assert!(matches!(read.holder, host::Holder::Bearer));
        let principal = Principal::of(vec![1, 2]);
        let Voucher(write) = Voucher::writing("", 3).held_by(&principal);
        assert!(matches!(write.access, host::Access::Write));
        assert!(matches!(write.holder, host::Holder::Principal(ref bytes) if bytes == &[1, 2]));
    }

    #[test]
    fn each_fault_the_host_tells_is_its_own() {
        let told = [
            (Told::Undeclared, Fault::Undeclared),
            (Told::ReadOnly, Fault::ReadOnly),
            (Told::Misnamed, Fault::Misnamed),
            (Told::NoSuchBucket, Fault::NoSuchBucket),
            (Told::BucketExists, Fault::BucketExists),
            (Told::Owned, Fault::Owned),
            (Told::NoSuchKey, Fault::NoSuchKey),
            (Told::Exists, Fault::Exists),
            (Told::TooLarge, Fault::TooLarge),
            (Told::MetadataTooLarge, Fault::MetadataTooLarge),
            (Told::Corrupt, Fault::Corrupt),
            (Told::Unvouchable, Fault::Unvouchable),
        ];
        for (host, fault) in told {
            assert_eq!(Fault::from(host), fault);
        }
        let failed = crate::Failed::from(Fault::Owned);
        assert_eq!(failed.into_bytes(), b"the bucket is another app's");
    }
}
