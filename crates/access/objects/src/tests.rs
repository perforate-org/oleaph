use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proptest::prelude::*;

use crate::entry::{Bucket, Entry, Moment, Upload};
use crate::{
    BucketName, Catalog, Failed, Listing, MOST_INLINE, MOST_METADATA, ObjectKey, Put, Refused,
    Store, When,
};

/// Keys in memory, as a namespace would hold them.
#[derive(Debug, Default)]
struct Memory(Mutex<BTreeMap<Vec<u8>, Vec<u8>>>);

impl Memory {
    fn held(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<u8>, Vec<u8>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Store for Memory {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        Ok(self.held().get(key).cloned())
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<crate::Found, Failed> {
        Ok(self
            .held()
            .range(start.to_vec()..end.to_vec())
            .take(most)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        let mut held = self.held();
        let put = if when == When::Absent && held.contains_key(&key) {
            Put::Present
        } else {
            let _earlier = held.insert(key, value);
            Put::Stored
        };
        drop(held);
        Ok(put)
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        let _earlier = self.held().remove(&key);
        Ok(())
    }
}

const NOW: u64 = 1_800_000_000_000;

/// The moment `millis` milliseconds after the epoch.
fn moment(millis: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_millis(millis))
        .unwrap_or(UNIX_EPOCH)
}

fn bucket(name: &str) -> BucketName {
    name.parse()
        .unwrap_or_else(|_| panic!("{name} names a bucket"))
}

fn key(name: &str) -> ObjectKey {
    name.parse().unwrap_or_else(|_| panic!("{name} is a key"))
}

async fn catalog_with(buckets: &[&str]) -> Catalog<Memory> {
    let catalog = Catalog::new(Memory::default());
    for name in buckets {
        catalog
            .create(&bucket(name), moment(NOW))
            .await
            .unwrap_or_else(|refused| panic!("made {name}: {refused}"));
    }
    catalog
}

async fn put(catalog: &Catalog<Memory>, (into, at): (&str, &str), body: &[u8]) -> Entry {
    catalog
        .put(
            (&bucket(into), &key(at)),
            Upload::of(body.to_vec()),
            When::Always,
            moment(NOW),
        )
        .await
        .unwrap_or_else(|refused| panic!("put {at}: {refused}"))
}

fn names(listed: &crate::Listed) -> Vec<&str> {
    listed
        .objects()
        .iter()
        .map(|(name, _)| name.as_str())
        .collect()
}

#[test]
fn a_bucket_is_named_as_s3_names_one() {
    for good in ["abc", "my-notes.2026", "a1b", &"a".repeat(63)] {
        assert_eq!(
            good.parse::<BucketName>().map(|name| name.to_string()),
            Ok(good.to_owned())
        );
    }
    for bad in [
        "ab",
        &"a".repeat(64),
        "Notes",
        "my_notes",
        "-notes",
        "notes.",
        "my..notes",
        "192.168.1.1",
        "a/b",
    ] {
        assert!(bad.parse::<BucketName>().is_err(), "{bad}");
    }
}

#[test]
fn a_key_is_one_to_1024_bytes() {
    assert!("".parse::<ObjectKey>().is_err());
    assert!("a".repeat(1024).parse::<ObjectKey>().is_ok());
    assert_eq!(key("2026/plan.typ").to_string(), "2026/plan.typ");
    assert!("a".repeat(1025).parse::<ObjectKey>().is_err());
}

#[test]
fn an_etag_is_the_quoted_md5_of_the_body() {
    assert_eq!(
        crate::ETag::of(b"").to_string(),
        "\"d41d8cd98f00b204e9800998ecf8427e\""
    );
    assert_eq!(
        crate::ETag::of(b"abc").to_string(),
        "\"900150983cd24fb0d6963f7d28e17f72\""
    );
}

#[test]
fn a_moment_counts_milliseconds_since_the_epoch() {
    assert_eq!(Moment::of(moment(NOW)).millis(), 1_800_000_000_000);
    assert_eq!(
        Moment::of(
            UNIX_EPOCH
                .checked_sub(Duration::from_secs(1))
                .unwrap_or(UNIX_EPOCH)
        )
        .millis(),
        0
    );
}

proptest! {
    #[test]
    fn an_entry_decodes_as_it_was_encoded(
        body in proptest::collection::vec(any::<u8>(), 0..64),
        content_type in ".{0,16}",
        metadata in proptest::collection::vec(("[a-z]{1,8}", ".{0,8}"), 0..4),
        millis in 0..1_u64 << 50,
    ) {
        let upload = metadata
            .iter()
            .fold(Upload::of(body).typed(content_type), |upload, (name, value)| {
                upload.noting(name, value.clone())
            });
        let entry = upload.entry(Moment::of(moment(millis)));
        let encoded = entry.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(Entry::decode(&encoded), Ok(entry));
        let cut = encoded.get(..encoded.len().saturating_sub(1)).unwrap_or_default();
        prop_assert!(Entry::decode(cut).is_err());
    }

    #[test]
    fn a_bucket_decodes_as_it_was_encoded(millis in 0..1_u64 << 50) {
        let record = Bucket::new(Moment::of(moment(millis)));
        prop_assert_eq!(Bucket::decode(&record.encode()), Ok(record));
    }
}

#[tokio::test]
async fn a_bucket_is_made_once_listed_and_removed_when_empty() {
    let catalog = catalog_with(&["notes", "assets"]).await;
    assert_eq!(
        catalog.create(&bucket("notes"), moment(NOW)).await,
        Err(Refused::BucketExists)
    );
    let buckets = catalog.buckets().await.unwrap_or_default();
    let listed: Vec<String> = buckets.iter().map(|(name, _)| name.to_string()).collect();
    assert_eq!(listed, ["assets", "notes"]);
    assert_eq!(
        buckets.first().map(|(_, record)| record.created().millis()),
        Some(1_800_000_000_000)
    );

    let _entry = put(&catalog, ("notes", "a"), b"x").await;
    assert_eq!(
        catalog.remove(&bucket("notes")).await,
        Err(Refused::BucketNotEmpty)
    );
    assert_eq!(catalog.delete(&bucket("notes"), &key("a")).await, Ok(()));
    assert_eq!(catalog.remove(&bucket("notes")).await, Ok(()));
    assert_eq!(
        catalog.remove(&bucket("notes")).await,
        Err(Refused::NoSuchBucket)
    );
    assert_eq!(
        catalog.bucket(&bucket("notes")).await,
        Err(Refused::NoSuchBucket)
    );
}

#[tokio::test]
async fn an_object_put_is_got_with_what_was_put() {
    let catalog = catalog_with(&["notes"]).await;
    let upload = Upload::of(b"hello".to_vec())
        .typed("text/plain")
        .noting("draft", "1")
        .noting("Author", "yota");
    let put = catalog
        .put(
            (&bucket("notes"), &key("a/b.txt")),
            upload,
            When::Absent,
            moment(NOW),
        )
        .await;
    let got = catalog.get(&bucket("notes"), &key("a/b.txt")).await;
    assert_eq!(got, put);
    let Ok(entry) = got else {
        panic!("got {got:?}");
    };
    assert_eq!(entry.size(), 5);
    assert_eq!(entry.content_type(), "text/plain");
    assert_eq!(entry.etag(), crate::ETag::of(b"hello"));
    assert_eq!(
        entry.metadata(),
        [
            ("author".to_owned(), "yota".to_owned()),
            ("draft".to_owned(), "1".to_owned())
        ]
    );
    assert_eq!(entry.created().millis(), 1_800_000_000_000);
    assert_eq!(entry.body(), &crate::Body::Inline(b"hello".to_vec()));
}

#[tokio::test]
async fn a_put_is_refused_what_the_catalog_does_not_keep() {
    let catalog = catalog_with(&["notes"]).await;
    let at = (&bucket("notes"), &key("a"));
    let now = moment(NOW);
    let longest = Upload::of(vec![0; MOST_INLINE]);
    assert!(catalog.put(at, longest, When::Always, now).await.is_ok());
    let longer = Upload::of(vec![0; MOST_INLINE.saturating_add(1)]);
    assert_eq!(
        catalog.put(at, longer, When::Always, now).await,
        Err(Refused::TooLarge)
    );
    let noted = Upload::of(Vec::new()).noting("n", "v".repeat(MOST_METADATA.saturating_sub(1)));
    assert!(catalog.put(at, noted, When::Always, now).await.is_ok());
    let overnoted = Upload::of(Vec::new()).noting("n", "v".repeat(MOST_METADATA));
    assert_eq!(
        catalog.put(at, overnoted, When::Always, now).await,
        Err(Refused::MetadataTooLarge)
    );
    let again = Upload::of(Vec::new());
    assert_eq!(
        catalog.put(at, again, When::Absent, now).await,
        Err(Refused::Precondition)
    );
    let elsewhere = (&bucket("other"), &key("a"));
    assert_eq!(
        catalog
            .put(elsewhere, Upload::of(Vec::new()), When::Always, now)
            .await,
        Err(Refused::NoSuchBucket)
    );
}

#[tokio::test]
async fn a_missing_object_is_told_from_a_missing_bucket() {
    let catalog = catalog_with(&["notes"]).await;
    assert_eq!(
        catalog.get(&bucket("notes"), &key("a")).await,
        Err(Refused::NoSuchKey)
    );
    assert_eq!(
        catalog.get(&bucket("other"), &key("a")).await,
        Err(Refused::NoSuchBucket)
    );
    assert_eq!(catalog.delete(&bucket("notes"), &key("a")).await, Ok(()));
    assert_eq!(
        catalog.delete(&bucket("other"), &key("a")).await,
        Err(Refused::NoSuchBucket)
    );
}

#[tokio::test]
async fn a_copy_holds_the_same_body_put_anew() {
    let catalog = catalog_with(&["notes", "archive"]).await;
    let original = put(&catalog, ("notes", "a"), b"body").await;
    let later = moment(1_800_000_001_000);
    let copied = catalog
        .copy(
            (&bucket("notes"), &key("a")),
            (&bucket("archive"), &key("b")),
            later,
        )
        .await;
    let Ok(copied) = copied else {
        panic!("copied {copied:?}");
    };
    assert_eq!(copied.etag(), original.etag());
    assert_eq!(copied.body(), original.body());
    assert_eq!(copied.created().millis(), 1_800_000_001_000);
    assert_eq!(catalog.get(&bucket("archive"), &key("b")).await, Ok(copied));
    assert_eq!(
        catalog
            .copy(
                (&bucket("notes"), &key("z")),
                (&bucket("archive"), &key("b")),
                later
            )
            .await,
        Err(Refused::NoSuchKey)
    );
    assert_eq!(
        catalog
            .copy(
                (&bucket("notes"), &key("a")),
                (&bucket("gone"), &key("b")),
                later
            )
            .await,
        Err(Refused::NoSuchBucket)
    );
}

#[tokio::test]
async fn a_listing_keeps_to_its_bucket_and_prefix() {
    let catalog = catalog_with(&["notes", "notes2"]).await;
    for name in ["a", "b/1", "b/2", "c"] {
        let _entry = put(&catalog, ("notes", name), b"x").await;
    }
    let _entry = put(&catalog, ("notes2", "a"), b"x").await;
    let all = catalog.list(&bucket("notes"), Listing::all()).await;
    assert_eq!(all.as_ref().map(names), Ok(vec!["a", "b/1", "b/2", "c"]));
    assert_eq!(all.map(|listed| listed.next().is_none()), Ok(true));
    let under = catalog
        .list(&bucket("notes"), Listing::all().under("b/"))
        .await;
    assert_eq!(under.as_ref().map(names), Ok(vec!["b/1", "b/2"]));
    let after = catalog
        .list(&bucket("notes"), Listing::all().after("b/1"))
        .await;
    assert_eq!(after.as_ref().map(names), Ok(vec!["b/2", "c"]));
    assert_eq!(
        catalog.list(&bucket("gone"), Listing::all()).await,
        Err(Refused::NoSuchBucket)
    );
}

#[tokio::test]
async fn a_listing_split_at_a_delimiter_lists_each_common_prefix_once() {
    let catalog = catalog_with(&["notes"]).await;
    for name in ["a", "b/1", "b/2", "b/c/3", "c/1", "d"] {
        let _entry = put(&catalog, ("notes", name), b"x").await;
    }
    let split = catalog
        .list(&bucket("notes"), Listing::all().split_at("/"))
        .await;
    assert_eq!(split.as_ref().map(names), Ok(vec!["a", "d"]));
    assert_eq!(
        split.as_ref().map(|listed| listed.prefixes().to_vec()),
        Ok(vec!["b/".to_owned(), "c/".to_owned()])
    );
    let deeper = catalog
        .list(&bucket("notes"), Listing::all().under("b/").split_at("/"))
        .await;
    assert_eq!(deeper.as_ref().map(names), Ok(vec!["b/1", "b/2"]));
    assert_eq!(
        deeper.map(|listed| listed.prefixes().to_vec()),
        Ok(vec!["b/c/".to_owned()])
    );
}

#[tokio::test]
async fn a_listing_resumes_where_the_last_one_stopped() {
    let catalog = catalog_with(&["notes"]).await;
    for name in ["a", "b/1", "b/2", "c", "d"] {
        let _entry = put(&catalog, ("notes", name), b"x").await;
    }
    let mut seen = Vec::new();
    let mut listing = Listing::all().split_at("/").at_most(2);
    let mut pages = 0_u32;
    // A listing that never stopped would show as more pages than there
    // are objects.
    for _ in 0..5 {
        pages = pages.saturating_add(1);
        let listed = catalog.list(&bucket("notes"), listing.clone()).await;
        let Ok(listed) = listed else {
            panic!("listed {listed:?}");
        };
        seen.extend(names(&listed).into_iter().map(str::to_owned));
        seen.extend(listed.prefixes().iter().cloned());
        let Some(next) = listed.next() else {
            break;
        };
        let resume = crate::Resume::from_bytes(next.as_bytes().to_vec());
        listing = Listing::all().split_at("/").at_most(2).resuming(resume);
    }
    assert_eq!(seen, ["a", "b/", "c", "d"]);
    assert_eq!(pages, 2);
}
