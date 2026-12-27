//! Oleaph Storage: buckets of objects, whose catalog lies in a
//! space's keys.
//!
//! A space holds buckets ([`BucketName`]) and, in each, objects by
//! key ([`ObjectKey`]). What it records of them, the [`Catalog`], lies
//! under the space's `objects/` prefix, so it is as fault tolerant
//! as the space is, crash or Byzantine, and an app's procedure can
//! write it in the same transaction as the rest of its keys. An object's
//! body of at most [`MOST_INLINE`] bytes lies in its entry; longer
//! bodies, up to [`MOST_BODY`], lie apart, in chunks of 1 MiB, which the
//! entry names by their hash: the replicas of the entry's shard hold them
//! beside it, or the nodes that offer room for them, a piece each.
//!
//! ```
//! use oleaph_objects::{BucketName, ObjectKey};
//!
//! let bucket: BucketName = "notes".parse()?;
//! let key: ObjectKey = "2026/12/plan.typ".parse()?;
//! assert_eq!(key.as_str(), "2026/12/plan.typ");
//! assert_eq!(bucket.to_string(), "notes");
//! assert!("Notes".parse::<BucketName>().is_err());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod catalog;
mod chunks;
mod entry;
mod name;
pub mod s3;
mod store;
mod upload;
mod view;
mod voucher;

pub use catalog::{Catalog, Filling, Listed, Listing, MOST_LISTED, Refused, Resume};
pub use chunks::auditing::{Auditing, Audits, Doubts, Seed};
pub use chunks::depot::{Depot, Leaving};
pub use chunks::following::Following;
pub use chunks::marking::{GRACE, Marked, Marking, Marks};
pub use chunks::mending::{Mended, Mending};
pub use entry::{
    Body, Bucket, ETag, Entry, MOST_BODY, MOST_INLINE, MOST_METADATA, Moment, NotATag, Upload,
};
pub use name::{MOST_KEY, Misnamed, ObjectKey, PlaceName};
pub use oleaph_storage::{BadBucketName, BucketName};
pub use store::keys::Keys;
#[cfg(any(test, feature = "memory"))]
pub use store::memory::Memory;
pub use store::{Failed, Found, Put, Store, When};
pub use upload::{LEAST_PART, MOST_PARTS, NotAnUpload, Parts, UploadId};
pub use view::contents::Contents;
pub use view::copying::{Copied, Copying, Standing, standings};
pub use view::multipart::Uploads;
pub use view::vouching::{Vouched, Vouchers};
pub use voucher::{
    Access, Claimant, Holder, LEAST_SECRET, NotASecret, PrefixTooLong, Secret, Voucher, VoucherId,
};

#[cfg(test)]
mod tests;
