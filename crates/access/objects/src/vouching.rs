//! The vouchers of a [`Catalog`]'s buckets: issued, revoked, and redeemed
//! for the object a request names.
//!
//! | Key | Holds |
//! |-----|-------|
//! | `objects/<bucket>/g/<id>` | a voucher ([`Voucher`]), by its id in hex |
//!
//! Only who reaches a bucket issues or revokes its vouchers: the app that
//! owns it, or anyone outside the namespace's apps for a bucket no app
//! owns. A voucher lets nothing once its bucket is removed, even in a
//! bucket made again by the name.

use std::ops::Range;
use std::time::SystemTime;

use oleaph_client::{Chunk, ChunkName};
use oleaph_crypto::Principal;
use oleaph_storage::AppName;

use crate::catalog::{Catalog, Failed, Filling, Found, Put, Refused, Store, When, voucher_key};
use crate::entry::{Entry, Moment, Upload};
use crate::name::{BucketName, ObjectKey};
use crate::voucher::{Access, Secret, Voucher, VoucherId};

/// The vouchers of a [`Catalog`].
#[derive(Debug)]
pub struct Vouchers<'c, S> {
    catalog: &'c Catalog<S>,
}

impl<'c, S: Store> Vouchers<'c, S> {
    /// The vouchers of `catalog`.
    #[must_use]
    pub const fn of(catalog: &'c Catalog<S>) -> Self {
        Self { catalog }
    }

    /// Records `voucher` in `bucket` by `id`, the id of a secret its
    /// holder keeps, in place of any voucher it held.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Owned`] for a bucket closed
    /// to the catalog, or the store failed.
    pub async fn vouch(
        &self,
        bucket: &BucketName,
        id: VoucherId,
        voucher: &Voucher,
    ) -> Result<(), Refused> {
        let made = self.catalog.bucket(bucket).await?.created();
        let key = voucher_key(bucket, id);
        match self
            .catalog
            .store()
            .put(key, voucher.encode(made), When::Always)
            .await?
        {
            // A put of whatever the key holds stores it.
            Put::Stored | Put::Present => Ok(()),
        }
    }

    /// Revokes the voucher `id` of `bucket`, if it holds one.
    ///
    /// # Errors
    ///
    /// [`Refused::NoSuchBucket`], [`Refused::Owned`] for a bucket closed
    /// to the catalog, or the store failed.
    pub async fn revoke(&self, bucket: &BucketName, id: VoucherId) -> Result<(), Refused> {
        self.catalog.exists(bucket).await?;
        Ok(self.catalog.store().delete(voucher_key(bucket, id)).await?)
    }

    /// Redeems `secret` to do `asked` with the object at `key` in
    /// `bucket`, at `now`, for `signer`, whoever signed the request if
    /// anyone did: what it may do then, as the app that owns the bucket.
    ///
    /// # Errors
    ///
    /// [`Refused::Unvouched`] when the bucket holds no voucher for the
    /// secret that lets it, [`Refused::Corrupt`], or the store failed.
    pub async fn redeem(
        &self,
        (bucket, key): (&BucketName, &ObjectKey),
        secret: &Secret,
        asked: Access,
        (signer, now): (Option<&Principal>, SystemTime),
    ) -> Result<Vouched<'c, S>, Refused> {
        let store = self.catalog.store();
        let held = store.get(&voucher_key(bucket, secret.id())).await?;
        let held = held.ok_or(Refused::Unvouched)?;
        let (made, voucher) = Voucher::decode(&held).map_err(|_| Refused::Corrupt)?;
        if !voucher.lets(key, asked, signer, Moment::of(now)) {
            return Err(Refused::Unvouched);
        }
        let record = self.catalog.recorded(bucket).await;
        let record = record.map_err(|refused| {
            if refused == Refused::NoSuchBucket {
                Refused::Unvouched
            } else {
                refused
            }
        })?;
        if record.created() != made {
            return Err(Refused::Unvouched);
        }
        Ok(Vouched {
            store,
            owner: record.owner().cloned(),
            at: (bucket.clone(), key.clone()),
            access: asked,
        })
    }
}

/// What a redeemed voucher lets: [`Vouchers::redeem`]. It reaches only
/// the object it was redeemed for, as the app that owns its bucket.
#[derive(Debug)]
pub struct Vouched<'c, S> {
    store: &'c S,
    owner: Option<AppName>,
    at: (BucketName, ObjectKey),
    access: Access,
}

impl<S: Store> Vouched<'_, S> {
    /// The catalog as the bucket's owner reaches it.
    const fn catalog(&self) -> Catalog<Acting<'_, S>> {
        Catalog::new(Acting {
            store: self.store,
            app: self.owner.as_ref(),
        })
    }

    /// The bucket and key of the object.
    const fn at(&self) -> (&BucketName, &ObjectKey) {
        (&self.at.0, &self.at.1)
    }

    /// Whether it was redeemed to write.
    const fn writes(&self) -> Result<(), Refused> {
        match self.access {
            Access::Write => Ok(()),
            Access::Read => Err(Refused::Unvouched),
        }
    }

    /// The entry of the object.
    ///
    /// # Errors
    ///
    /// As [`Catalog::get`] fails.
    pub async fn get(&self) -> Result<Entry, Refused> {
        let (bucket, key) = self.at();
        self.catalog().get(bucket, key).await
    }

    /// The bytes of `range` of the body of `entry`, the object's entry.
    ///
    /// # Errors
    ///
    /// As [`Catalog::read`] fails.
    pub async fn read(&self, entry: &Entry, range: Range<u64>) -> Result<Vec<u8>, Refused> {
        self.catalog().read(self.at(), entry, range).await
    }

    /// Puts `upload` as the object, at `now`, as `when` says.
    ///
    /// # Errors
    ///
    /// [`Refused::Unvouched`] for a voucher redeemed to read, or as
    /// [`Catalog::put`] fails.
    pub async fn put(&self, upload: Upload, when: When, now: SystemTime) -> Result<Entry, Refused> {
        self.writes()?;
        self.catalog().put(self.at(), upload, when, now).await
    }

    /// Begins to put the object's body a piece at a time:
    /// [`Vouched::fill`] takes each piece and [`Vouched::finish`] puts it.
    ///
    /// # Errors
    ///
    /// [`Refused::Unvouched`] for a voucher redeemed to read, or as
    /// [`Catalog::filling`] fails.
    pub async fn filling(&self) -> Result<Filling, Refused> {
        self.writes()?;
        self.catalog().filling(self.at()).await
    }

    /// Takes the next `piece` of the body `filling` puts.
    ///
    /// # Errors
    ///
    /// As [`Catalog::fill`] fails.
    pub async fn fill(&self, filling: &mut Filling, piece: &[u8]) -> Result<(), Refused> {
        self.catalog().fill(filling, piece).await
    }

    /// Puts the object `filling` filled, with `upload`'s type and
    /// metadata, at `now`, as `when` says.
    ///
    /// # Errors
    ///
    /// [`Refused::Unvouched`] for a filling of another object, or as
    /// [`Catalog::finish`] fails.
    pub async fn finish(
        &self,
        filling: Filling,
        upload: Upload,
        (when, now): (When, SystemTime),
    ) -> Result<Entry, Refused> {
        if filling.object() != self.at() {
            return Err(Refused::Unvouched);
        }
        self.catalog().finish(filling, upload, when, now).await
    }
}

/// Why a vouched object's store refuses to list or delete.
const UNLET: &str = "a voucher lets no listing or deleting";

/// A store as an app reaches it, or as everyone outside the namespace's
/// apps does, for one vouched object: it reads and writes, but lists and
/// deletes nothing, which no voucher lets.
struct Acting<'s, S> {
    store: &'s S,
    app: Option<&'s AppName>,
}

impl<S: Store> Store for Acting<'_, S> {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        self.store.get(key).await
    }

    async fn scan(&self, _: &[u8], _: &[u8], _: usize) -> Result<Found, Failed> {
        Err(Failed::new(UNLET))
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        self.store.put(key, value, when).await
    }

    async fn delete(&self, _: Vec<u8>) -> Result<(), Failed> {
        Err(Failed::new(UNLET))
    }

    async fn hold(&self, key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
        self.store.hold(key, chunk).await
    }

    async fn chunk(&self, key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
        self.store.chunk(key, name).await
    }

    fn app(&self) -> Option<&AppName> {
        self.app
    }
}
