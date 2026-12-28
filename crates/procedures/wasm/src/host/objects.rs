//! The host side of the `objects` interface: the catalog of Oleaph
//! Storage, which lies among the space's keys, reached as a call
//! reaches the keys outside its app's area.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_client::{Chunk, ChunkName};
use oleaph_crypto::Principal;
use oleaph_objects::{
    Access, Body, BucketName, Catalog, Entry, Failed, Found, Holder, Listing, MOST_INLINE,
    MOST_LISTED, Moment, ObjectKey, Put, Refused, Store, Upload, Voucher, VoucherId, Vouchers,
    When,
};
use oleaph_storage::{AppName, Deadline, Ends, Order};

use super::serve::{self, Naming, Within};
use crate::host::Refusal;
use crate::host::oleaph::db::objects::{
    Access as Letting, Fault, Holder as Holding, Object, Upload as Uploaded, Voucher as Vouching,
    When as Putting,
};
use crate::mailbox::Mailbox;

/// The keys outside its app's area a call reaches, as a catalog's
/// store: what the host refused it, it keeps to tell.
struct Shared {
    mailbox: Mailbox,
    refused: Kept,
    app: AppName,
}

/// Where a store keeps what the host refused it.
type Kept = Arc<Mutex<Option<Refusal>>>;

/// Why a store refused what a catalog asked: the host refused it, and
/// the store kept why.
const REFUSED: &str = "the host refused a key";

impl Shared {
    /// `refusal`, kept to tell, as a failure of the store.
    fn refuse(&self, refusal: Refusal) -> Failed {
        *self.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(refusal);
        Failed::new(REFUSED)
    }
}

impl Store for Shared {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        let key = key.to_vec();
        self.mailbox
            .ask(move |session, call| serve::get(session, call, Naming::Shared, &key))
            .await
            .map_err(|refusal| self.refuse(refusal))
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        let within = Within::new(
            start.to_vec(),
            Some(end.to_vec()),
            u32::try_from(most).unwrap_or(u32::MAX),
        );
        self.mailbox
            .ask(move |session, call| {
                serve::entries(session, call, Naming::Shared, (Order::Ascending, &within))
            })
            .await
            .map_err(|refusal| self.refuse(refusal))
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        // The call's writes are its own until it ends: nothing comes
        // between the look and the put.
        if when == When::Absent && self.get(&key).await?.is_some() {
            return Ok(Put::Present);
        }
        self.mailbox
            .ask(move |session, call| {
                serve::put(session, call, Naming::Shared, &key, (value, Ends::Never))
            })
            .await
            .map(|_held| Put::Stored)
            .map_err(|refusal| self.refuse(refusal))
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        self.mailbox
            .ask(move |session, call| serve::take(session, call, Naming::Shared, &key))
            .await
            .map(drop)
            .map_err(|refusal| self.refuse(refusal))
    }

    async fn hold(&self, _key: &[u8], _chunk: &Chunk) -> Result<(), Failed> {
        Err(Failed::new("a call holds no chunks"))
    }

    async fn chunk(&self, _key: &[u8], _name: ChunkName) -> Result<Option<Chunk>, Failed> {
        Err(Failed::new("a call reads no chunks"))
    }

    fn app(&self) -> Option<&AppName> {
        Some(&self.app)
    }
}

/// The catalog as the app a call runs reaches it, at the moment the call
/// runs at.
pub(crate) struct Objects {
    catalog: Catalog<Shared>,
    refused: Kept,
    now: SystemTime,
}

impl Objects {
    /// The catalog as the app of the call `mailbox` reaches reaches it,
    /// at `now`: none for a call by digest, which reaches no key outside
    /// an area.
    pub(crate) async fn of(mailbox: Mailbox, now: Deadline) -> Result<Self, Fault> {
        let app = mailbox
            .ask(|_session, call| Ok(call.app_name().cloned()))
            .await
            .ok_or(Fault::Undeclared)?;
        let refused = Kept::default();
        let shared = Shared {
            mailbox,
            refused: Arc::clone(&refused),
            app,
        };
        Ok(Self {
            catalog: Catalog::new(shared),
            refused,
            now: UNIX_EPOCH
                .checked_add(now.since(Deadline::ZERO))
                .unwrap_or(UNIX_EPOCH),
        })
    }

    /// Makes `bucket`, the app's own.
    pub(crate) async fn create(&self, bucket: &str) -> Result<(), Fault> {
        let bucket = named(bucket)?;
        let made = self.catalog.create(&bucket, self.now).await;
        made.map_err(|refused| self.fault(&refused))
    }

    /// What the catalog says of the object at `key` in `bucket`.
    pub(crate) async fn head(&self, bucket: &str, key: &str) -> Result<Object, Fault> {
        self.entry(bucket, key).await.map(|entry| told(&entry))
    }

    /// The body of the object at `key` in `bucket`, if it lies in the
    /// catalog.
    pub(crate) async fn read(&self, bucket: &str, key: &str) -> Result<Vec<u8>, Fault> {
        match self.entry(bucket, key).await?.body() {
            Body::Inline(body) => Ok(body.clone()),
            Body::Chunks(_) | Body::Parts(_) | _ => Err(Fault::TooLarge),
        }
    }

    /// Puts `upload` at `key` in `bucket`, as `when` says.
    pub(crate) async fn put(
        &self,
        (bucket, key): (&str, &str),
        upload: Uploaded,
        when: Putting,
    ) -> Result<Object, Fault> {
        let at = (&named(bucket)?, &keyed(key)?);
        if upload.body.len() > MOST_INLINE {
            return Err(Fault::TooLarge);
        }
        let mut putting = Upload::of(upload.body).typed(upload.content_type);
        for (name, value) in upload.metadata {
            putting = putting.noting(&name, value);
        }
        let when = match when {
            Putting::Always => When::Always,
            Putting::Absent => When::Absent,
        };
        let put = self.catalog.put(at, putting, when, self.now).await;
        put.map(|entry| told(&entry))
            .map_err(|refused| self.fault(&refused))
    }

    /// Deletes the object at `key` in `bucket`, if there is one.
    pub(crate) async fn delete(&self, bucket: &str, key: &str) -> Result<(), Fault> {
        let (bucket, key) = (named(bucket)?, keyed(key)?);
        let deleted = self.catalog.delete(&bucket, &key).await;
        deleted.map_err(|refused| self.fault(&refused))
    }

    /// The first `limit` objects of `bucket` whose keys begin with
    /// `prefix` and come after `after`.
    pub(crate) async fn list(
        &self,
        bucket: &str,
        (prefix, after): (String, String),
        limit: u32,
    ) -> Result<Vec<(String, Object)>, Fault> {
        let bucket = named(bucket)?;
        let mut listing = Listing::all()
            .under(prefix)
            .at_most(usize::try_from(limit).map_or(MOST_LISTED, |limit| limit.min(MOST_LISTED)));
        if !after.is_empty() {
            listing = listing.after(after);
        }
        let listed = self.catalog.list(&bucket, listing).await;
        let listed = listed.map_err(|refused| self.fault(&refused))?;
        Ok(listed
            .objects()
            .iter()
            .map(|(key, entry)| (key.as_str().to_owned(), told(entry)))
            .collect())
    }

    /// Records the voucher `asked` in `bucket` by `id`.
    pub(crate) async fn vouch(
        &self,
        (bucket, id): (&str, &[u8]),
        asked: Vouching,
    ) -> Result<(), Fault> {
        let (bucket, id) = (named(bucket)?, identified(id)?);
        let holder = match asked.holder {
            Holding::Bearer => Holder::Bearer,
            Holding::Principal(bytes) => {
                Holder::Principal(Principal::from_bytes(&bytes).ok_or(Fault::Unvouchable)?)
            }
        };
        let access = match asked.access {
            Letting::Read => Access::Read,
            Letting::Write => Access::Write,
        };
        let until = Moment::from_millis(asked.until);
        let voucher =
            Voucher::new(asked.prefix, access, until, holder).map_err(|_| Fault::Unvouchable)?;
        let recorded = Vouchers::of(&self.catalog)
            .vouch(&bucket, id, &voucher)
            .await;
        recorded.map_err(|refused| self.fault(&refused))
    }

    /// Revokes the voucher `id` of `bucket`, if it holds one.
    pub(crate) async fn revoke(&self, bucket: &str, id: &[u8]) -> Result<(), Fault> {
        let (bucket, id) = (named(bucket)?, identified(id)?);
        let revoked = Vouchers::of(&self.catalog).revoke(&bucket, id).await;
        revoked.map_err(|refused| self.fault(&refused))
    }

    /// Opens the object at `key` in `bucket` to anyone, to read, until
    /// `until`.
    pub(crate) async fn open(&self, (bucket, key): (&str, &str), until: u64) -> Result<(), Fault> {
        let (bucket, key) = (named(bucket)?, keyed(key)?);
        let until = Moment::from_millis(until);
        let opened = Vouchers::of(&self.catalog).open(&bucket, &key, until).await;
        opened.map_err(|refused| self.fault(&refused))
    }

    /// Closes the object at `key` in `bucket`, if it is open.
    pub(crate) async fn close(&self, bucket: &str, key: &str) -> Result<(), Fault> {
        let (bucket, key) = (named(bucket)?, keyed(key)?);
        let closed = Vouchers::of(&self.catalog).close(&bucket, &key).await;
        closed.map_err(|refused| self.fault(&refused))
    }

    /// The entry of the object at `key` in `bucket`.
    async fn entry(&self, bucket: &str, key: &str) -> Result<Entry, Fault> {
        let (bucket, key) = (named(bucket)?, keyed(key)?);
        let entry = self.catalog.get(&bucket, &key).await;
        entry.map_err(|refused| self.fault(&refused))
    }

    /// The fault the catalog's `refused` tells the call: what the host
    /// refused the store, when it refused anything.
    fn fault(&self, refused: &Refused) -> Fault {
        let refusal = *self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        match refused {
            Refused::Store(_) => match refusal {
                Some(Refusal::ReadOnly) => Fault::ReadOnly,
                // The catalog writes no integers, and holds no chunks for
                // a call, which puts no body they would hold.
                Some(Refusal::Undeclared | Refusal::NotAnInteger | Refusal::Overflow) | None => {
                    Fault::Undeclared
                }
            },
            Refused::NoSuchBucket => Fault::NoSuchBucket,
            Refused::BucketExists => Fault::BucketExists,
            Refused::Owned => Fault::Owned,
            Refused::NoSuchKey => Fault::NoSuchKey,
            Refused::Precondition => Fault::Exists,
            Refused::TooLarge => Fault::TooLarge,
            Refused::MetadataTooLarge => Fault::MetadataTooLarge,
            // What a call meets only when the catalog holds what it should
            // not: it reads no chunks, removes no bucket and uploads in no
            // parts, and redeems no voucher.
            Refused::Corrupt
            | Refused::BucketNotEmpty
            | Refused::Lost
            | Refused::Outside
            | Refused::NoSuchUpload
            | Refused::InvalidPart
            | Refused::InvalidPartOrder
            | Refused::EntityTooSmall
            | Refused::Unvouched
            | _ => Fault::Corrupt,
        }
    }
}

/// The bucket named `name`.
fn named(name: &str) -> Result<BucketName, Fault> {
    name.parse().map_err(|_| Fault::Misnamed)
}

/// The voucher id of `bytes`.
fn identified(bytes: &[u8]) -> Result<VoucherId, Fault> {
    VoucherId::from_bytes(bytes).ok_or(Fault::Unvouchable)
}

/// The object key `key`.
fn keyed(key: &str) -> Result<ObjectKey, Fault> {
    key.parse().map_err(|_| Fault::Misnamed)
}

/// What the catalog says of an object, as `entry` records it.
fn told(entry: &Entry) -> Object {
    Object {
        size: entry.size(),
        content_type: entry.content_type().to_owned(),
        etag: entry.etag().to_string(),
        metadata: entry.metadata().to_vec(),
        created: entry.created().millis(),
    }
}
