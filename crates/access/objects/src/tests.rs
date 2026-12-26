use std::num::NonZeroU16;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_client::{Chunk, ChunkName, MOST_CHUNK, Share};
use proptest::prelude::*;

use crate::entry::{Bucket, Entry, Moment, Upload};
use crate::store::memory::chunk_key;
use crate::{
    Access, Claimant, Failed, Found, Holder, LEAST_SECRET, NotASecret, Put, Secret, Store, Voucher,
    VoucherId, Vouchers,
};
use crate::{
    Body, BucketName, Catalog, Contents, Copied, Copying, ETag, GRACE, LEAST_PART, Listing,
    MOST_BODY, MOST_INLINE, MOST_METADATA, MOST_PARTS, Marking, Marks, Memory, ObjectKey, Parts,
    PlaceName, Refused, Standing, UploadId, Uploads, When, standings,
};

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
        ETag::of(b"").to_string(),
        "\"d41d8cd98f00b204e9800998ecf8427e\""
    );
    assert_eq!(
        ETag::of(b"abc").to_string(),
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
    fn a_body_in_chunks_decodes_with_as_many_names_as_it_fills(
        len in MOST_INLINE + 1..MOST_CHUNK * 3,
        seed in any::<u8>(),
        off in prop_oneof![Just(-1_i8), Just(1_i8)],
    ) {
        let names = |count: usize| {
            (0..count)
                .map(|at| ChunkName::of(&[seed, u8::try_from(at).unwrap_or(0)]))
                .collect::<Vec<_>>()
        };
        let count = len.div_ceil(MOST_CHUNK);
        let upload = || Upload::of(vec![seed; len]);
        let entry = upload().chunked(Moment::of(moment(0)), names(count));
        let encoded = entry.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(Entry::decode(&encoded), Ok(entry));
        let wrong = count.saturating_add_signed(isize::from(off));
        let miscounted = upload().chunked(Moment::of(moment(0)), names(wrong));
        let wrongly = miscounted.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(Entry::decode(&wrongly).is_err(), "{} names for {} bytes", wrong, len);
    }

    #[test]
    fn a_body_in_parts_decodes_only_with_parts_in_rising_order(
        numbers in proptest::collection::btree_set(1..=MOST_PARTS, 1..8),
        sizes in proptest::collection::vec(0..1_u64 << 33, 8),
        id in "[0-9a-f]{32}",
    ) {
        let id: UploadId = id.parse().map_err(|_| TestCaseError::fail("an id"))?;
        prop_assert_eq!(id.to_string().parse::<UploadId>(), Ok(id));
        prop_assert_eq!(format!("{id:?}"), format!("UploadId({id})"));
        let parts: Vec<_> = numbers
            .iter()
            .zip(&sizes)
            .filter_map(|(number, size)| Some((NonZeroU16::new(*number)?, *size)))
            .collect();
        let recorded = |numbered: Vec<(NonZeroU16, u64)>| {
            let lying = Parts::new(id, numbered);
            let measured = (lying.size(), ETag::of(b""));
            Upload::of(Vec::new()).recorded(Moment::of(moment(0)), measured, Body::Parts(lying))
        };
        let entry = recorded(parts.clone());
        let encoded = entry.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(Entry::decode(&encoded), Ok(entry));
        let mut falling = parts;
        falling.reverse();
        if let [first, ..] = falling.as_slice() {
            falling.push(*first);
        }
        let wrong = recorded(falling).encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(Entry::decode(&wrong).is_err());
    }

    #[test]
    fn a_body_in_more_parts_than_s3_takes_does_not_decode(extra in 0..3_u16) {
        let id: UploadId = "00112233445566778899aabbccddeeff"
            .parse()
            .map_err(|_| TestCaseError::fail("an id"))?;
        let recorded = |count: u16| {
            let numbered = (1..=count).filter_map(NonZeroU16::new).map(|number| (number, 1)).collect();
            let lying = Parts::new(id, numbered);
            let measured = (lying.size(), ETag::of(b""));
            Upload::of(Vec::new()).recorded(Moment::of(moment(0)), measured, Body::Parts(lying))
        };
        let none = recorded(0).encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(Entry::decode(&none).is_err());
        let most = recorded(MOST_PARTS.saturating_sub(extra));
        let encoded = most.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(Entry::decode(&encoded), Ok(most));
        let past = recorded(MOST_PARTS.saturating_add(1).saturating_add(extra));
        let too_many = past.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(Entry::decode(&too_many).is_err());
    }

    #[test]
    fn a_body_in_more_chunks_than_a_body_takes_does_not_decode(extra in 0..3_usize) {
        let most_chunks = MOST_BODY.div_ceil(MOST_CHUNK);
        let recorded = |count: usize| {
            let names = (0..count).map(|_| ChunkName::of(b"x")).collect();
            let size = u64::try_from(count.saturating_mul(MOST_CHUNK)).unwrap_or(u64::MAX);
            let measured = (size, ETag::of(b""));
            Upload::of(Vec::new()).recorded(Moment::of(moment(0)), measured, Body::Chunks(names))
        };
        let most = recorded(most_chunks.saturating_sub(extra));
        let encoded = most.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(Entry::decode(&encoded), Ok(most));
        let past = recorded(most_chunks.saturating_add(1).saturating_add(extra));
        let too_many = past.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(Entry::decode(&too_many).is_err());
    }

    #[test]
    fn a_body_in_no_chunks_does_not_decode(millis in 0..1_u64 << 50) {
        let empty = Upload::of(Vec::new()).chunked(Moment::of(moment(millis)), Vec::new());
        let encoded = empty.encode().map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(Entry::decode(&encoded).is_err());
    }

    #[test]
    fn a_bucket_decodes_as_it_was_encoded(
        millis in 0..1_u64 << 50,
        owner in proptest::option::of("[a-z][a-z0-9-]{0,20}"),
    ) {
        let owner = owner.map(|name| name.parse().map_err(|_| TestCaseError::reject("not a name"))).transpose()?;
        let record = Bucket::new(Moment::of(moment(millis)), owner);
        let encoded = record.encode();
        prop_assert_eq!(Bucket::decode(&encoded), Ok(record));
        let mut longer = encoded;
        longer.push(0);
        prop_assert!(Bucket::decode(&longer).is_err());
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
    assert_eq!(entry.etag(), ETag::of(b"hello"));
    assert_eq!(
        entry.metadata(),
        [
            ("author".to_owned(), "yota".to_owned()),
            ("draft".to_owned(), "1".to_owned())
        ]
    );
    assert_eq!(entry.created().millis(), 1_800_000_000_000);
    assert_eq!(entry.body(), &Body::Inline(b"hello".to_vec()));
}

#[tokio::test]
async fn a_put_is_refused_what_the_catalog_does_not_keep() {
    let catalog = catalog_with(&["notes"]).await;
    let at = (&bucket("notes"), &key("a"));
    let now = moment(NOW);
    let most = Upload::of(vec![0; MOST_BODY]);
    let kept = catalog.put(at, most, When::Always, now).await;
    assert_eq!(
        kept.map(|entry| entry.size()),
        Ok(u64::try_from(MOST_BODY).unwrap_or(0))
    );
    let longer = Upload::of(vec![0; MOST_BODY.saturating_add(1)]);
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

/// A body of `len` bytes that differ from their neighbours.
fn varied(len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| u8::try_from(at % 251).unwrap_or(0))
        .collect()
}

#[tokio::test]
async fn a_body_past_the_entry_lies_in_chunks_of_a_mebibyte() {
    let catalog = catalog_with(&["notes", "other"]).await;
    let now = moment(NOW);
    let (notes, short, long) = (bucket("notes"), key("short"), key("long"));
    let inline = catalog
        .put(
            (&notes, &short),
            Upload::of(varied(MOST_INLINE)),
            When::Always,
            now,
        )
        .await
        .unwrap();
    assert!(
        matches!(inline.body(), Body::Inline(_)),
        "as long as an entry keeps"
    );
    let body = varied(MOST_CHUNK * 2 + 5);
    let entry = catalog
        .put((&notes, &long), Upload::of(body.clone()), When::Always, now)
        .await
        .unwrap();
    let Body::Chunks(names) = entry.body() else {
        panic!("not in chunks: {entry:?}");
    };
    assert_eq!(names.len(), 3, "two whole chunks and the rest");
    assert_eq!(entry.etag(), ETag::of(&body), "the whole body's");
    assert_eq!(
        catalog.get(&notes, &long).await,
        Ok(entry.clone()),
        "recorded"
    );
    let size = entry.size();
    let at = (&notes, &long);
    assert_eq!(
        catalog.read(at, &entry, 0..size).await,
        Ok(body.clone()),
        "whole"
    );
    let chunk = u64::try_from(MOST_CHUNK).unwrap();
    let across = chunk - 2..chunk * 2 + 1;
    let expected = body[MOST_CHUNK - 2..=MOST_CHUNK * 2].to_vec();
    assert_eq!(
        catalog.read(at, &entry, across).await,
        Ok(expected),
        "across chunks"
    );
    assert_eq!(
        catalog.read(at, &entry, size..size).await,
        Ok(Vec::new()),
        "nothing at its end"
    );
    assert_eq!(
        catalog.read(at, &entry, 0..size + 1).await,
        Err(Refused::Outside),
        "past its end"
    );
    let copy = (&bucket("other"), &key("copy"));
    let copied = catalog.copy(at, copy, now).await.unwrap();
    assert_eq!(
        catalog.read(copy, &copied, 0..size).await,
        Ok(body),
        "the copy's"
    );
}

#[tokio::test]
async fn a_lost_or_short_chunk_is_told() {
    let memory = Memory::default();
    let catalog = Catalog::new(memory.clone());
    catalog.create(&bucket("notes"), moment(NOW)).await.unwrap();
    let at = (&bucket("notes"), &key("long"));
    let body = varied(MOST_CHUNK + 1);
    let entry = catalog
        .put(at, Upload::of(body), When::Always, moment(NOW))
        .await
        .unwrap();
    let Body::Chunks(names) = entry.body() else {
        panic!("not in chunks: {entry:?}");
    };
    let [first, last] = names.as_slice() else {
        panic!("not two chunks: {names:?}");
    };
    let (first, last) = (chunk_key(*first), chunk_key(*last));
    let _short = memory.held().insert(first, vec![1; 10]);
    assert_eq!(
        catalog.read(at, &entry, 0..2).await,
        Ok(vec![1, 1]),
        "as held"
    );
    assert_eq!(
        catalog.read(at, &entry, 0..20).await,
        Err(Refused::Corrupt),
        "too short"
    );
    let _lost = memory.held().remove(&last);
    let size = entry.size();
    assert_eq!(
        catalog.read(at, &entry, size - 1..size).await,
        Err(Refused::Lost)
    );
}

/// Puts `body` as part `number` of the upload `id` to `at` in `notes`.
async fn put_part(
    catalog: &Catalog<Memory>,
    (at, id): (&str, UploadId),
    number: u16,
    body: &[u8],
) -> Result<ETag, Refused> {
    let number = NonZeroU16::new(number).unwrap_or(NonZeroU16::MIN);
    let mut filling = Uploads::of(catalog)
        .part((&bucket("notes"), &key(at), id), number)
        .await?;
    for piece in body.chunks(300_000) {
        catalog.fill(&mut filling, piece).await?;
    }
    Uploads::of(catalog)
        .finish_part(filling, (id, number), moment(NOW))
        .await
}

fn part(number: u16, etag: ETag) -> (NonZeroU16, ETag) {
    (NonZeroU16::new(number).unwrap_or(NonZeroU16::MIN), etag)
}

#[tokio::test]
async fn a_body_put_in_parts_is_read_back_whole_from_the_parts_kept() {
    let memory = Memory::default();
    let catalog = Catalog::new(memory.clone());
    let now = moment(NOW);
    for name in ["notes", "other"] {
        catalog.create(&bucket(name), now).await.unwrap();
    }
    let (notes, at) = (bucket("notes"), key("video"));
    let upload = Upload::of(Vec::new())
        .typed("video/mp4")
        .noting("Take", "3");
    let id = Uploads::of(&catalog)
        .begin((&notes, &at), upload, now)
        .await
        .unwrap();
    let first = varied(usize::try_from(LEAST_PART).unwrap() + 3);
    let last = b"the end".to_vec();
    let earlier = put_part(&catalog, ("video", id), 1, &varied(9))
        .await
        .unwrap();
    assert_ne!(earlier, ETag::of(&first), "the part put first");
    let one = put_part(&catalog, ("video", id), 1, &first).await.unwrap();
    assert_eq!(one, ETag::of(&first), "put again in its place");
    let dropped = put_part(&catalog, ("video", id), 2, b"not kept")
        .await
        .unwrap();
    let three = put_part(&catalog, ("video", id), 3, &last).await.unwrap();
    let kept = [part(1, one), part(3, three)];
    let entry = Uploads::of(&catalog)
        .complete((&notes, &at, id), &kept, When::Always, now)
        .await
        .unwrap();
    let etag = ETag::of_parts(&[one, three]).unwrap();
    assert_eq!(entry.etag(), etag, "the tag of the parts' tags");
    assert!(etag.to_string().ends_with("-2\""), "{etag}");
    assert_eq!(entry.content_type(), "video/mp4");
    assert_eq!(entry.metadata(), [("take".to_owned(), "3".to_owned())]);
    assert_eq!(catalog.get(&notes, &at).await, Ok(entry.clone()));
    let whole = [first.as_slice(), &last].concat();
    let size = entry.size();
    assert_eq!(size, u64::try_from(whole.len()).unwrap());
    let place = (&notes, &at);
    assert_eq!(
        catalog.read(place, &entry, 0..size).await,
        Ok(whole.clone())
    );
    let across = LEAST_PART - 1..LEAST_PART + 5;
    let (from, to) = (
        usize::try_from(across.start).unwrap(),
        usize::try_from(across.end).unwrap(),
    );
    assert_eq!(
        catalog.read(place, &entry, across).await,
        Ok(whole[from..to].to_vec()),
        "across parts"
    );
    let unkept = ETag::of(b"not kept");
    assert_eq!(dropped, unkept);
    assert_eq!(
        Uploads::of(&catalog)
            .complete((&notes, &at, id), &kept, When::Always, now)
            .await,
        Err(Refused::NoSuchUpload),
        "ended"
    );
    let listed: Vec<_> = memory
        .held()
        .keys()
        .filter(|held| held.starts_with(b"objects/notes/u/"))
        .cloned()
        .collect();
    assert_eq!(listed.len(), 2, "only the kept parts stay: {listed:?}");
    let copy = (&bucket("other"), &key("copy"));
    let copied = catalog.copy(place, copy, now).await.unwrap();
    assert!(matches!(copied.body(), Body::Chunks(_)), "one body");
    assert_eq!(copied.etag(), ETag::of(&whole));
    assert_eq!(copied.content_type(), "video/mp4");
    assert_eq!(catalog.read(copy, &copied, 0..size).await, Ok(whole));
}

#[tokio::test]
async fn a_part_is_put_only_within_its_upload_and_the_numbers_s3_takes() {
    let catalog = Catalog::new(Memory::default());
    let now = moment(NOW);
    let notes = bucket("notes");
    catalog.create(&notes, now).await.unwrap();
    let id = Uploads::of(&catalog)
        .begin((&notes, &key("doc")), Upload::of(Vec::new()), now)
        .await
        .unwrap();
    assert!(
        put_part(&catalog, ("doc", id), MOST_PARTS, b"last")
            .await
            .is_ok(),
        "the last number S3 takes"
    );
    assert_eq!(
        put_part(&catalog, ("doc", id), MOST_PARTS + 1, b"past").await,
        Err(Refused::InvalidPart)
    );
    assert_eq!(
        put_part(&catalog, ("elsewhere", id), 1, b"astray").await,
        Err(Refused::NoSuchUpload),
        "an upload to another key"
    );
}

#[tokio::test]
async fn an_upload_completes_only_with_parts_put_in_order() {
    let memory = Memory::default();
    let catalog = Catalog::new(memory.clone());
    let now = moment(NOW);
    let notes = bucket("notes");
    catalog.create(&notes, now).await.unwrap();
    let at = (&notes, &key("doc"));
    assert_eq!(
        Uploads::of(&catalog)
            .begin((&bucket("none"), at.1), Upload::of(Vec::new()), now)
            .await,
        Err(Refused::NoSuchBucket)
    );
    let id = Uploads::of(&catalog)
        .begin(at, Upload::of(Vec::new()), now)
        .await
        .unwrap();
    let small = put_part(&catalog, ("doc", id), 1, b"small").await.unwrap();
    let whole = varied(usize::try_from(LEAST_PART).unwrap());
    let big = put_part(&catalog, ("doc", id), 2, &whole).await.unwrap();
    let complete = |listed: Vec<(NonZeroU16, ETag)>| {
        let catalog = &catalog;
        async move {
            Uploads::of(catalog)
                .complete(
                    (&bucket("notes"), &key("doc"), id),
                    &listed,
                    When::Always,
                    now,
                )
                .await
        }
    };
    assert_eq!(
        complete(Vec::new()).await,
        Err(Refused::InvalidPartOrder),
        "none"
    );
    assert_eq!(
        complete(vec![part(2, big), part(1, small)]).await,
        Err(Refused::InvalidPartOrder),
        "falling"
    );
    assert_eq!(
        complete(vec![part(1, small), part(1, small)]).await,
        Err(Refused::InvalidPartOrder),
        "twice"
    );
    assert_eq!(
        complete(vec![part(1, big)]).await,
        Err(Refused::InvalidPart),
        "another tag"
    );
    assert_eq!(
        complete(vec![part(3, small)]).await,
        Err(Refused::InvalidPart),
        "not put"
    );
    assert_eq!(
        complete(vec![part(1, small), part(2, big)]).await,
        Err(Refused::EntityTooSmall),
        "a small part before the last"
    );
    let entry = complete(vec![part(2, big)]).await.unwrap();
    assert_eq!(entry.size(), LEAST_PART, "the big part alone");
    let other = Uploads::of(&catalog)
        .begin(at, Upload::of(Vec::new()), now)
        .await
        .unwrap();
    let _part = put_part(&catalog, ("doc", other), 1, b"gone")
        .await
        .unwrap();
    Uploads::of(&catalog)
        .abort((&notes, at.1, other))
        .await
        .unwrap();
    assert_eq!(
        Uploads::of(&catalog).abort((&notes, at.1, other)).await,
        Err(Refused::NoSuchUpload)
    );
    assert_eq!(
        put_part(&catalog, ("doc", other), 1, b"late").await,
        Err(Refused::NoSuchUpload)
    );
    let left = memory
        .held()
        .keys()
        .filter(|held| held.starts_with(b"objects/notes/u/"))
        .count();
    assert_eq!(left, 1, "the completed upload's part alone");
}

#[tokio::test]
async fn marking_names_the_chunks_objects_and_going_uploads_lie_in() {
    let memory = Memory::default();
    let catalog = Catalog::new(memory.clone());
    let now = moment(NOW);
    let notes = bucket("notes");
    catalog.create(&notes, now).await.unwrap();
    let long = varied(MOST_INLINE + 1);
    let _long = put(&catalog, ("notes", "long"), &long).await;
    let body = |byte: u8| vec![byte; MOST_INLINE * 2];
    let begin = |at: &'static str| {
        let (catalog, notes) = (&catalog, &notes);
        async move {
            Uploads::of(catalog)
                .begin((notes, &key(at)), Upload::of(Vec::new()), now)
                .await
                .unwrap()
        }
    };
    let complete = |at: &'static str, id: UploadId, etag: ETag| {
        let (catalog, notes) = (&catalog, &notes);
        async move {
            Uploads::of(catalog)
                .complete((notes, &key(at), id), &[part(1, etag)], When::Always, now)
                .await
                .unwrap()
        }
    };
    let made = begin("made").await;
    let made_tag = put_part(&catalog, ("made", made), 1, &body(1))
        .await
        .unwrap();
    let _made = complete("made", made, made_tag).await;
    let going = begin("going").await;
    let _going = put_part(&catalog, ("going", going), 1, &body(2))
        .await
        .unwrap();
    let aborted = begin("aborted").await;
    let _aborted = put_part(&catalog, ("aborted", aborted), 1, &body(3))
        .await
        .unwrap();
    Uploads::of(&catalog)
        .abort((&notes, &key("aborted"), aborted))
        .await
        .unwrap();
    let over = begin("over").await;
    let over_tag = put_part(&catalog, ("over", over), 1, &body(4))
        .await
        .unwrap();
    let _over = complete("over", over, over_tag).await;
    let _inline = put(&catalog, ("notes", "over"), b"put over").await;
    let parts = || {
        memory
            .held()
            .keys()
            .filter(|held| held.starts_with(b"objects/notes/u/") && held.len() > 50)
            .count()
    };
    let chunks_of = |marks: &Marks, bytes: &[u8]| {
        bytes
            .chunks(MOST_CHUNK)
            .all(|chunk| marks.names(ChunkName::of(chunk)))
    };

    let hours = |count: u64| {
        now.checked_add(Duration::from_secs(count * 60 * 60))
            .unwrap()
    };
    let young = Marking::of(&catalog).mark(hours(23)).await.unwrap();
    assert_eq!(parts(), 3, "parts younger than a day are kept");
    for byte in [1, 2, 4] {
        assert!(chunks_of(&young, &body(byte)), "young part {byte}");
    }

    let later = now
        .checked_add(GRACE.saturating_add(Duration::from_secs(1)))
        .unwrap();
    let marks = Marking::of(&catalog).mark(later).await.unwrap();
    assert!(chunks_of(&marks, &long), "an object's");
    assert!(
        chunks_of(&marks, &body(1)),
        "the parts an object is made of"
    );
    assert!(chunks_of(&marks, &body(2)), "an upload's going on");
    assert!(!chunks_of(&marks, &body(3)), "an aborted upload's");
    assert!(
        !chunks_of(&marks, &body(4)),
        "the parts of an object put over"
    );
    assert_eq!(parts(), 2, "the parts nothing reads are deleted");
    assert_eq!(marks.len(), 3, "{marks:?}");
    let at = |bytes: &[u8]| {
        let name = ChunkName::of(bytes.chunks(MOST_CHUNK).next().unwrap());
        let found = marks.iter().find(|(marked, _)| *marked == name);
        found.map(|(_, at)| String::from_utf8(at.to_vec()).unwrap())
    };
    for (bytes, key) in [(long, "long"), (body(1), "made"), (body(2), "going")] {
        assert_eq!(at(&bytes), Some(format!("objects/notes/k/{key}")));
    }
    assert!(!marks.is_empty());
    assert!(Marks::default().is_empty(), "no chunk named");
}

#[tokio::test]
async fn a_chunk_is_marked_with_every_object_it_is_of() {
    let catalog = catalog_with(&["notes"]).await;
    // Its first two chunks are the same.
    let long = vec![7; MOST_CHUNK * 2 + 1];
    for key in ["a", "b"] {
        let _entry = put(&catalog, ("notes", key), &long).await;
    }
    let marks = Marking::of(&catalog).mark(moment(NOW)).await.unwrap();
    assert_eq!(marks.len(), 2);
    let keys: Vec<&[u8]> = marks.keys(ChunkName::of(&long[..MOST_CHUNK])).collect();
    assert_eq!(keys, [b"objects/notes/k/a", b"objects/notes/k/b"]);
    assert_eq!(marks.keys(ChunkName::of(b"none")).count(), 0);
}

#[tokio::test]
async fn a_part_that_could_not_be_deleted_still_names_its_chunks() {
    let memory = Memory::default();
    let catalog = Catalog::new(memory.clone());
    let notes = bucket("notes");
    catalog.create(&notes, moment(NOW)).await.unwrap();
    let upload = Uploads::of(&catalog)
        .begin((&notes, &key("over")), Upload::of(Vec::new()), moment(NOW))
        .await
        .unwrap();
    let body = vec![4; MOST_INLINE * 2];
    let _tag = put_part(&catalog, ("over", upload), 1, &body)
        .await
        .unwrap();
    // The upload ended, and left its part.
    memory
        .held()
        .retain(|held, _| !held.starts_with(b"objects/notes/u/") || held.len() > 50);
    let later = moment(NOW) + GRACE + Duration::from_secs(1);
    let stuck = Catalog::new(Stuck(memory.clone()));
    let marks = Marking::of(&stuck).mark(later).await.unwrap();
    assert!(marks.names(ChunkName::of(&body)), "it is there");
    let after = Marking::of(&catalog).mark(later).await.unwrap();
    assert!(after.is_empty(), "deleted");
}

/// Keys that nothing is deleted from.
#[derive(Debug)]
struct Stuck(Memory);

impl Store for Stuck {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        self.0.get(key).await
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        self.0.scan(start, end, most).await
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        self.0.put(key, value, when).await
    }

    async fn delete(&self, _key: Vec<u8>) -> Result<(), Failed> {
        Err(Failed::new("no leader answered".to_owned()))
    }

    async fn hold(&self, key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
        self.0.hold(key, chunk).await
    }

    async fn chunk(&self, key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
        self.0.chunk(key, name).await
    }
}

#[tokio::test]
async fn a_sweep_after_marking_removes_the_chunks_of_what_was_deleted() {
    let catalog = catalog_with(&["notes"]).await;
    let kept = varied(MOST_INLINE + 1);
    let gone: Vec<u8> = kept.iter().map(|byte| byte.wrapping_add(1)).collect();
    let _kept = put(&catalog, ("notes", "kept"), &kept).await;
    let _gone = put(&catalog, ("notes", "gone"), &gone).await;
    catalog
        .delete(&bucket("notes"), &key("gone"))
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let depot = crate::Depot::open(dir.path()).unwrap();
    let notes = oleaph_shard::NamespaceId::new(3);
    for body in [&kept, &gone] {
        depot
            .hold(notes, &Share::Whole(Chunk::new(body.clone()).unwrap()))
            .unwrap();
    }

    let marks = Marking::of(&catalog).mark(moment(NOW)).await.unwrap();
    let ages_hence = moment(NOW.saturating_mul(2));
    assert_eq!(depot.sweep(notes, &marks, ages_hence).unwrap(), 1);
    assert!(depot.chunk(notes, ChunkName::of(&kept)).unwrap().is_some());
    assert_eq!(depot.chunk(notes, ChunkName::of(&gone)).unwrap(), None);
}

#[tokio::test]
async fn a_bucket_an_app_made_opens_to_that_app_alone() {
    let memory = Memory::default();
    let mine = Catalog::new(memory.of_app("notes".parse().unwrap()));
    let theirs = Catalog::new(memory.of_app("other".parse().unwrap()));
    let outside = Catalog::new(memory.clone());
    let (attached, open) = (bucket("attached"), bucket("open"));
    mine.create(&attached, moment(NOW)).await.unwrap();
    outside.create(&open, moment(NOW)).await.unwrap();
    let at = (&attached, &key("a.png"));
    let put = mine
        .put(at, Upload::of(b"png".to_vec()), When::Always, moment(NOW))
        .await
        .unwrap();
    assert_eq!(mine.get(at.0, at.1).await, Ok(put));
    assert_eq!(
        mine.bucket(&attached).await.unwrap().owner(),
        Some(&"notes".parse().unwrap())
    );
    for closed in [&theirs, &outside] {
        assert_eq!(closed.bucket(&attached).await, Err(Refused::Owned));
        assert_eq!(closed.get(at.0, at.1).await, Err(Refused::Owned));
        assert_eq!(closed.delete(at.0, at.1).await, Err(Refused::Owned));
        assert_eq!(
            closed.list(&attached, Listing::all()).await.map(drop),
            Err(Refused::Owned)
        );
        let upload = Upload::of(b"over".to_vec());
        assert_eq!(
            closed
                .put(at, upload, When::Always, moment(NOW))
                .await
                .map(drop),
            Err(Refused::Owned)
        );
    }
    assert_eq!(
        mine.bucket(&open).await.unwrap().owner(),
        None,
        "a bucket no app made opens to every app"
    );
    let held = memory
        .held()
        .get(b"objects/attached/k/a.png".as_slice())
        .cloned()
        .unwrap();
    let (charge, _entry) = oleaph_storage::Charge::split(&held);
    assert_eq!(
        charge,
        Some(oleaph_storage::Charge::new("notes".parse().unwrap(), 3)),
        "charged to the app that owns the bucket"
    );
    let unowned = (&open, &key("b"));
    let _put = mine
        .put(
            unowned,
            Upload::of(b"b".to_vec()),
            When::Always,
            moment(NOW),
        )
        .await
        .unwrap();
    let plain = memory
        .held()
        .get(b"objects/open/k/b".as_slice())
        .cloned()
        .unwrap();
    assert_eq!(
        oleaph_storage::Charge::split(&plain).0,
        None,
        "charged to no one"
    );
    let every = outside.buckets().await.unwrap();
    assert_eq!(
        outside
            .get(&open, &key("b"))
            .await
            .map(|entry| entry.size()),
        Ok(1)
    );
    assert_eq!(every.len(), 2, "every bucket is listed, for marking");
    assert_eq!(
        mine.get(at.0, at.1).await.map(|entry| entry.size()),
        Ok(3),
        "kept from the others"
    );
}

/// A principal of `byte`s, for a test.
fn principal(byte: u8) -> oleaph_crypto::Principal {
    oleaph_crypto::Principal::from_bytes(&[byte; 29]).unwrap()
}

/// A secret of `byte`s, for a test.
fn secret(byte: u8) -> Secret {
    Secret::from_bytes(&[byte; LEAST_SECRET]).unwrap()
}

proptest! {
    #[test]
    fn a_voucher_decodes_as_it_was_encoded(
        prefix in "[a-z/]{0,40}",
        write in any::<bool>(),
        until in any::<u64>(),
        made in any::<u64>(),
        holder in proptest::option::of(proptest::collection::vec(any::<u8>(), 0..=29)),
    ) {
        let access = if write { Access::Write } else { Access::Read };
        let holder = holder.map_or(Holder::Bearer, |bytes| {
            Holder::Principal(oleaph_crypto::Principal::from_bytes(&bytes).unwrap())
        });
        let voucher =
            Voucher::new(prefix.clone(), access, Moment::from_millis(until), holder).unwrap();
        prop_assert_eq!(voucher.prefix(), prefix.as_str());
        let made = Moment::from_millis(made);
        prop_assert_eq!(Voucher::decode(&voucher.encode(made)), Ok((made, voucher)));
    }
}

#[test]
fn a_secret_is_16_to_64_bytes_of_url_safe_base64() {
    assert!(Secret::from_bytes(&[0; 15]).is_none());
    assert!(Secret::from_bytes(&[0; 16]).is_some());
    assert!(Secret::from_bytes(&[0; 64]).is_some());
    assert!(Secret::from_bytes(&[0; 65]).is_none());
    let text = "AAAAAAAAAAAAAAAAAAAAAA";
    assert_eq!(text.parse::<Secret>(), Ok(secret(0)));
    assert_eq!("AAAA+AAAAAAAAAAAAAAAAA".parse::<Secret>(), Err(NotASecret));
    assert_eq!(format!("{:?}", secret(7)), "Secret(..)");
    let id = secret(0).id();
    assert_eq!(id.to_string().len(), 64);
    assert_ne!(id, secret(1).id());
    assert_eq!(VoucherId::from_bytes(id.as_bytes()), Some(id));
    assert_eq!(VoucherId::from_bytes(&[0; 31]), None);
    assert_eq!(format!("{id:?}"), format!("VoucherId({id})"));
    assert!(
        Voucher::new(
            "k".repeat(1025),
            Access::Read,
            Moment::from_millis(0),
            Holder::Bearer
        )
        .is_err()
    );
    assert!(
        Voucher::new(
            "k".repeat(1024),
            Access::Read,
            Moment::from_millis(0),
            Holder::Bearer
        )
        .is_ok()
    );
}

/// An app's bucket `attached` holding `a/x.png`, and the catalog of the
/// app, `notes`, and of everyone outside the apps.
async fn vouching() -> (Catalog<Memory>, Catalog<Memory>) {
    let memory = Memory::default();
    let mine = Catalog::new(memory.of_app("notes".parse().unwrap()));
    let outside = Catalog::new(memory);
    mine.create(&bucket("attached"), moment(NOW)).await.unwrap();
    let _put = put(&mine, ("attached", "a/x.png"), b"png").await;
    (mine, outside)
}

/// Whether `secret` redeems, in the bucket `attached` of `outside`, to
/// do `asked` with `key`, for `signer` at `now`.
async fn redeems(
    outside: &Catalog<Memory>,
    (secret, key): (Secret, &str),
    asked: Access,
    (signer, now): (Option<oleaph_crypto::Principal>, u64),
) -> Result<(), Refused> {
    let at = (&bucket("attached"), &self::key(key));
    Vouchers::of(outside)
        .redeem(
            at,
            asked,
            Claimant::Holder(&secret, signer.as_ref()),
            moment(now),
        )
        .await
        .map(drop)
}

/// Has the app vouch, in its bucket `attached`, `voucher` by `secret`.
async fn vouch(mine: &Catalog<Memory>, secret: &Secret, voucher: &Voucher) {
    Vouchers::of(mine)
        .vouch(&bucket("attached"), secret.id(), voucher)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_voucher_to_read_reads_the_object_it_was_redeemed_for() {
    let (mine, outside) = vouching().await;
    let attached = bucket("attached");
    let until = Moment::from_millis(NOW.saturating_add(1000));
    let voucher = Voucher::new("a/", Access::Read, until, Holder::Principal(principal(1))).unwrap();
    vouch(&mine, &secret(1), &voucher).await;
    let at = (&attached, &key("a/x.png"));
    let reach = Vouchers::of(&outside)
        .redeem(
            at,
            Access::Read,
            Claimant::Holder(&secret(1), Some(&principal(1))),
            moment(NOW),
        )
        .await
        .unwrap();
    let entry = reach.get().await.unwrap();
    assert_eq!(reach.read(&entry, 0..3).await.unwrap(), b"png");
    assert_eq!(
        reach
            .put(Upload::of(b"over".to_vec()), When::Always, moment(NOW))
            .await
            .map(drop),
        Err(Refused::Unvouched),
        "a voucher to read puts nothing"
    );
    assert_eq!(reach.filling().await.map(drop), Err(Refused::Unvouched));
    assert_eq!(
        outside.get(&attached, &key("a/x.png")).await.map(drop),
        Err(Refused::Owned),
        "the bucket stays closed but by the voucher"
    );
}

/// What anyone reads, in the bucket `attached` of `outside`, at `key`
/// at `now`, if it is open.
async fn read_opened(outside: &Catalog<Memory>, key: &str, now: u64) -> Result<Vec<u8>, Refused> {
    let at = (&bucket("attached"), &self::key(key));
    let reach = Vouchers::of(outside)
        .redeem(at, Access::Read, Claimant::Anyone, moment(now))
        .await?;
    let entry = reach.get().await?;
    reach.read(&entry, 0..entry.size()).await
}

#[tokio::test]
async fn an_app_reads_through_the_server_what_it_reads_itself() {
    let (_mine, outside) = vouching().await;
    let open = bucket("open");
    outside.create(&open, moment(NOW)).await.unwrap();
    let _shared = put(&outside, ("open", "a/x.png"), b"shared").await;
    let read = |bucket: &'static str, app: &'static str| {
        let vouchers = Vouchers::of(&outside);
        async move {
            let at = (&self::bucket(bucket), &key("a/x.png"));
            let app = app.parse().unwrap();
            let claimant = Claimant::App(&app);
            let reach = vouchers
                .redeem(at, Access::Read, claimant, moment(NOW))
                .await?;
            let entry = reach.get().await?;
            reach.read(&entry, 0..entry.size()).await
        }
    };
    assert_eq!(read("attached", "notes").await, Ok(b"png".to_vec()));
    assert_eq!(read("open", "notes").await, Ok(b"shared".to_vec()));
    assert_eq!(read("attached", "other").await, Err(Refused::Owned));
    let at = (&open, &key("a/x.png"));
    let app = "notes".parse().unwrap();
    let reach = Vouchers::of(&outside)
        .redeem(at, Access::Read, Claimant::App(&app), moment(NOW))
        .await
        .unwrap();
    let written = reach.put(Upload::of(b"over".to_vec()), When::Always, moment(NOW));
    assert_eq!(written.await.map(drop), Err(Refused::Unvouched));
}

#[tokio::test]
async fn an_object_opened_to_anyone_is_read_by_name_alone_until_it_closes() {
    let (mine, outside) = vouching().await;
    let attached = bucket("attached");
    let _y = put(&mine, ("attached", "a/x.png2"), b"two").await;
    let until = Moment::from_millis(NOW.saturating_add(1000));
    let opened = Vouchers::of(&outside);
    let reads = |key: &'static str, now: u64| read_opened(&outside, key, now);
    assert_eq!(
        reads("a/x.png", NOW).await,
        Err(Refused::Unvouched),
        "closed"
    );
    Vouchers::of(&mine)
        .open(&attached, &key("a/x.png"), until)
        .await
        .unwrap();
    assert_eq!(reads("a/x.png", NOW).await, Ok(b"png".to_vec()));
    assert_eq!(
        reads("a/x.png2", NOW).await,
        Err(Refused::Unvouched),
        "that key alone, not those it begins"
    );
    assert_eq!(
        reads("a/x.png", NOW.saturating_add(1000)).await,
        Err(Refused::Unvouched),
        "until it expires"
    );
    let at = (&attached, &key("a/x.png"));
    let reach = opened
        .redeem(at, Access::Read, Claimant::Anyone, moment(NOW))
        .await
        .unwrap();
    assert_eq!(
        reach
            .put(Upload::of(b"over".to_vec()), When::Always, moment(NOW))
            .await
            .map(drop),
        Err(Refused::Unvouched),
        "to read only"
    );
    assert_eq!(
        Vouchers::of(&outside)
            .open(&attached, &key("a/x.png2"), until)
            .await,
        Err(Refused::Owned),
        "only who reaches the bucket opens its objects"
    );
    Vouchers::of(&mine)
        .close(&attached, &key("a/x.png"))
        .await
        .unwrap();
    assert_eq!(
        reads("a/x.png", NOW).await,
        Err(Refused::Unvouched),
        "closed again"
    );
}

#[test]
fn no_secret_opens_an_object() {
    let opening = VoucherId::opening(&key("a/x.png"));
    assert_ne!(opening, VoucherId::opening(&key("a/x.pn")));
    assert_ne!(
        Secret::from_bytes(&[b'a'; 16]).unwrap().id(),
        VoucherId::opening(&key("aaaaaaaaaaaaaaaa")),
        "a secret's id hashes another context"
    );
}

#[tokio::test]
async fn a_voucher_lets_its_holder_reach_the_keys_it_names_until_it_expires() {
    let (mine, outside) = vouching().await;
    let until = Moment::from_millis(NOW.saturating_add(1000));
    let voucher = Voucher::new("a/", Access::Read, until, Holder::Principal(principal(1))).unwrap();
    vouch(&mine, &secret(1), &voucher).await;
    let refused = Err(Refused::Unvouched);
    let (read, signed) = (Access::Read, Some(principal(1)));
    let cases = [
        (
            (secret(2), "a/x.png"),
            read,
            (signed, NOW),
            refused.clone(),
            "another secret",
        ),
        (
            (secret(1), "b/x.png"),
            read,
            (signed, NOW),
            refused.clone(),
            "another key",
        ),
        (
            (secret(1), "a/x.png"),
            Access::Write,
            (signed, NOW),
            refused.clone(),
            "to write",
        ),
        (
            (secret(1), "a/x.png"),
            read,
            (None, NOW),
            refused.clone(),
            "unsigned",
        ),
        (
            (secret(1), "a/x.png"),
            read,
            (Some(principal(2)), NOW),
            refused.clone(),
            "another signer",
        ),
        (
            (secret(1), "a/y"),
            read,
            (signed, NOW.saturating_add(999)),
            Ok(()),
            "before it expires",
        ),
        (
            (secret(1), "a/x.png"),
            read,
            (signed, NOW.saturating_add(1000)),
            refused.clone(),
            "expired",
        ),
    ];
    for (asked, access, by, expected, why) in cases {
        assert_eq!(
            redeems(&outside, asked, access, by).await,
            expected,
            "{why}"
        );
    }
    Vouchers::of(&mine)
        .revoke(&bucket("attached"), secret(1).id())
        .await
        .unwrap();
    assert_eq!(
        redeems(&outside, (secret(1), "a/x.png"), read, (signed, NOW)).await,
        refused,
        "revoked"
    );
}

#[tokio::test]
async fn a_voucher_to_write_puts_the_object_charged_to_the_bucket_owner() {
    let (mine, outside) = vouching().await;
    let attached = bucket("attached");
    let until = Moment::from_millis(NOW.saturating_add(1000));
    let voucher = Voucher::new("", Access::Write, until, Holder::Bearer).unwrap();
    vouch(&mine, &secret(3), &voucher).await;
    let at = (&attached, &key("b"));
    let reach = Vouchers::of(&outside)
        .redeem(
            at,
            Access::Write,
            Claimant::Holder(&secret(3), None),
            moment(NOW),
        )
        .await
        .unwrap();
    let entry = reach
        .put(Upload::of(b"body".to_vec()), When::Absent, moment(NOW))
        .await
        .unwrap();
    assert_eq!(reach.get().await, Ok(entry));
    assert_eq!(
        mine.get(&attached, &key("b")).await.map(|e| e.size()),
        Ok(4)
    );
    let mut filling = reach.filling().await.unwrap();
    reach.fill(&mut filling, b"again").await.unwrap();
    let refilled = reach
        .finish(filling, Upload::of(Vec::new()), (When::Always, moment(NOW)))
        .await
        .unwrap();
    assert_eq!(refilled.size(), 5);
    let long = varied(MOST_INLINE + 1);
    let held = reach
        .put(Upload::of(long.clone()), When::Always, moment(NOW))
        .await
        .unwrap();
    assert_eq!(
        reach.read(&held, 0..held.size()).await.unwrap(),
        long,
        "a body in chunks, held and read as the owner"
    );
    let elsewhere = Catalog::new(Memory::default());
    elsewhere.create(&attached, moment(NOW)).await.unwrap();
    let stray = elsewhere.filling((&attached, &key("c"))).await.unwrap();
    assert_eq!(
        reach
            .finish(stray, Upload::of(Vec::new()), (When::Always, moment(NOW)))
            .await
            .map(drop),
        Err(Refused::Unvouched),
        "a body for another key"
    );
    let theirs = Catalog::new(Memory::default().of_app("other".parse().unwrap()));
    assert_eq!(
        Vouchers::of(&theirs)
            .vouch(&attached, secret(4).id(), &voucher)
            .await,
        Err(Refused::NoSuchBucket)
    );
}

#[tokio::test]
async fn a_voucher_lets_nothing_in_a_bucket_made_again_by_its_name() {
    let (mine, outside) = vouching().await;
    let attached = bucket("attached");
    let until = Moment::from_millis(NOW.saturating_add(1000));
    let voucher = Voucher::new("", Access::Read, until, Holder::Bearer).unwrap();
    vouch(&mine, &secret(5), &voucher).await;
    assert_eq!(
        Vouchers::of(&outside)
            .vouch(&attached, secret(6).id(), &voucher)
            .await,
        Err(Refused::Owned),
        "only the owner vouches"
    );
    mine.delete(&attached, &key("a/x.png")).await.unwrap();
    mine.remove(&attached).await.unwrap();
    let at = (&attached, &key("a/x.png"));
    let gone = Vouchers::of(&outside)
        .redeem(
            at,
            Access::Read,
            Claimant::Holder(&secret(5), None),
            moment(NOW),
        )
        .await
        .map(drop);
    assert_eq!(gone, Err(Refused::Unvouched), "no bucket");
    mine.create(&attached, moment(NOW.saturating_add(1)))
        .await
        .unwrap();
    let again = Vouchers::of(&outside)
        .redeem(
            at,
            Access::Read,
            Claimant::Holder(&secret(5), None),
            moment(NOW),
        )
        .await
        .map(drop);
    assert_eq!(again, Err(Refused::Unvouched), "made again");
}

fn places(names: &[&str]) -> std::collections::BTreeSet<PlaceName> {
    names.iter().map(|name| name.parse().unwrap()).collect()
}

#[tokio::test]
async fn a_bucket_is_copied_to_the_places_named_last() {
    let catalog = catalog_with(&["notes", "notes-2"]).await;
    let copying = Copying::of(&catalog);
    let notes = bucket("notes");
    assert_eq!(copying.places(&notes).await, Ok(places(&[])));
    for named in [places(&["b2", "fil-one"]), places(&["b2", "home"])] {
        copying.keep(&notes, &named).await.unwrap();
        assert_eq!(copying.places(&notes).await, Ok(named));
    }
    assert_eq!(copying.places(&bucket("notes-2")).await, Ok(places(&[])));
    let absent = copying.keep(&bucket("absent"), &places(&["b2"])).await;
    assert_eq!(absent, Err(Refused::NoSuchBucket));
    for bad in ["", "B2", "b/2", "b_2", &"a".repeat(64)] {
        assert!(bad.parse::<PlaceName>().is_err(), "{bad}");
    }
    assert_eq!("b2".parse::<PlaceName>().unwrap().to_string(), "b2");
}

#[tokio::test]
async fn what_a_copy_holds_is_forgotten_with_the_bucket() {
    let catalog = catalog_with(&["notes"]).await;
    let copying = Copying::of(&catalog);
    let (notes, b2) = (bucket("notes"), "b2".parse().unwrap());
    let made = catalog.bucket(&notes).await.unwrap().created();
    copying.keep(&notes, &places(&["b2"])).await.unwrap();
    assert_eq!(copying.copied(&notes, &b2).await, Ok(None));
    let mut copied = Copied::new(made, Moment::from_millis(NOW + 5), "page".to_owned());
    copied.objects = 3;
    copied.bytes = 4;
    copied.lacking = 1;
    copying.note((&notes, &b2), &copied).await.unwrap();
    assert_eq!(copying.copied(&notes, &b2).await, Ok(Some(copied.clone())));
    let home = "home".parse().unwrap();
    assert_eq!(copying.copied(&notes, &home).await, Ok(None), "there alone");
    copying.keep(&notes, &places(&[])).await.unwrap();
    assert_eq!(
        copying.copied(&notes, &b2).await,
        Ok(None),
        "with the place"
    );

    copying.keep(&notes, &places(&["b2"])).await.unwrap();
    copying.note((&notes, &b2), &copied).await.unwrap();
    catalog.remove(&notes).await.unwrap();
    catalog.create(&notes, moment(NOW)).await.unwrap();
    assert_eq!(copying.places(&notes).await, Ok(places(&[])));
    assert_eq!(copying.copied(&notes, &b2).await, Ok(None));
    // As a copy that was under way notes it late.
    copying.note((&notes, &b2), &copied).await.unwrap();
    catalog.remove(&notes).await.unwrap();
    catalog.create(&notes, moment(NOW + 1)).await.unwrap();
    copying.note((&notes, &b2), &copied).await.unwrap();
    assert_eq!(copying.copied(&notes, &b2).await, Ok(None), "of another");
}

#[tokio::test]
async fn a_copy_reads_a_bucket_an_app_owns() {
    let memory = Memory::default();
    let theirs = Catalog::new(memory.of_app("mail".parse().unwrap()));
    theirs.create(&bucket("notes"), moment(NOW)).await.unwrap();
    let long = vec![5; MOST_INLINE + 1];
    let _a = put(&theirs, ("notes", "a"), b"short").await;
    let b = put(&theirs, ("notes", "b"), &long).await;
    let outside = Catalog::new(memory.clone());
    let (notes, contents) = (bucket("notes"), Contents::of(&outside));
    assert_eq!(outside.bucket(&notes).await, Err(Refused::Owned));
    let all = contents.objects(&notes, None).await.unwrap();
    let keys: Vec<_> = all.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(keys, ["a", "b"]);
    let rest = contents.objects(&notes, Some(&key("a"))).await.unwrap();
    assert_eq!(rest, [(key("b"), b.clone())]);
    assert_eq!(contents.objects(&notes, Some(&key("b"))).await, Ok(vec![]));
    assert_eq!(
        contents.object(&notes, &key("b")).await,
        Ok(Some(b.clone()))
    );
    assert_eq!(contents.object(&notes, &key("c")).await, Ok(None));
    let name = ChunkName::of(&long);
    let lies = vec![(None, Body::Chunks(vec![name]))];
    assert_eq!(contents.bodies(&notes, &b).await, Ok(lies));
    let at = (&notes, &key("b"));
    let chunk = contents.chunk(at, name).await.unwrap().unwrap();
    assert_eq!(chunk.as_bytes(), long);
    memory.lose(name);
    assert_eq!(contents.chunk(at, name).await, Ok(None));
}

#[tokio::test]
async fn a_shard_tells_how_far_the_copies_are_from_a_few_keys() {
    let catalog = catalog_with(&["empty", "notes", "notes-2"]).await;
    let copying = Copying::of(&catalog);
    let (notes, b2) = (bucket("notes"), "b2".parse::<PlaceName>().unwrap());
    let made = catalog.bucket(&notes).await.unwrap().created();
    for named in 0..50 {
        let to = key(&format!("a{named}"));
        for bucket in [&notes, &bucket("empty")] {
            let upload = Upload::of(b"body".to_vec());
            let put = catalog.put((bucket, &to), upload, When::Always, moment(NOW));
            let _entry = put.await.unwrap();
        }
    }
    copying
        .keep(&notes, &places(&["b2", "home"]))
        .await
        .unwrap();
    let copied = Copied::new(made, Moment::from_millis(NOW + 5), "page".to_owned());
    copying.note((&notes, &b2), &copied).await.unwrap();
    let other = bucket("notes-2");
    copying.keep(&other, &places(&["b2"])).await.unwrap();

    let found = catalog.store().scan(b"", b"\xff", 1000).await.unwrap();
    let mut keys: std::collections::BTreeMap<_, _> = found.into_iter().collect();
    let asks = std::cell::Cell::new(0);
    let told = |held: &std::collections::BTreeMap<Vec<u8>, Vec<u8>>| {
        asks.set(0);
        standings(|from| {
            asks.set(asks.get() + 1);
            assert!(asks.get() < 20, "more than a few keys are read");
            let first = held.range(from.to_vec()..).next();
            Ok::<_, ()>(first.map(|(key, value)| (key.clone(), value.clone())))
        })
        .unwrap()
    };
    let asked = |bucket: &BucketName, place: &str| {
        let place = place.parse::<PlaceName>().unwrap();
        (bucket.clone(), place, Standing::Asked)
    };
    let of_then = Standing::Copied(copied.through);
    let all = [
        asked(&other, "b2"),
        asked(&notes, "b2"),
        asked(&notes, "home"),
        (notes.clone(), b2, of_then),
    ];
    assert_eq!(told(&keys), all);

    // What another wrote there is passed over, and ends where the catalog does.
    for (stray, value) in [
        ("objects/notes/a", ""),
        ("objects/notes/c/NOT A PLACE", ""),
        ("objects/notes/r/home", "no record"),
        ("objects/notes/z", ""),
        ("objects/stray", ""),
        ("objects/NO/c/b2", ""),
        ("objectz/notes/c/b3", ""),
    ] {
        let _before = keys.insert(stray.into(), value.into());
    }
    assert_eq!(told(&keys), all);
    let none = standings(|_| Err::<Option<(Vec<u8>, Vec<u8>)>, _>("unread"));
    assert_eq!(none, Err("unread"));
}
