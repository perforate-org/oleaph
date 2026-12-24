//! Ranges read from the one shard that holds them.

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::NamespaceId;
use oleaph_storage::{End, KeyValue, Span, Version};

use super::super::Direct;
use super::{Scripted, begun, misrouted, stretch};
use crate::remote::{Call, Reply};
use crate::shards::Error;
use crate::shards::pauses::TRIES;

fn members() -> Span {
    Span::new("f:", End::Before(b"f;".to_vec())).unwrap()
}

fn range(shards: &Scripted) -> Result<Vec<KeyValue>, Error> {
    Direct::new(shards)
        .range(NamespaceId::DEFAULT, &members())
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_range_on_a_cft_shard_is_one_call() {
    let entries = vec![(b"f:a".to_vec(), b"1".to_vec())];
    let shards = Scripted::new([Reply::Entries(entries.clone())]);
    assert_eq!(range(&shards), Ok(entries));
    assert_eq!(*shards.calls.lock(), [Call::LatestRange(members())]);
}

#[test]
fn a_range_on_a_byzantine_shard_is_read_at_the_version_begun() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Entries(Vec::new())])
    };
    assert_eq!(range(&shards), Ok(Vec::new()));
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::Begin,
            Call::Scan {
                at: Version::new(4),
                span: members(),
            }
        ]
    );
}

#[test]
fn a_span_past_the_end_of_its_shard_is_not_asked_for_again() {
    let end = End::Before(b"f:m".to_vec());
    let split = Reply::Misrouted(stretch(1, b"", end));
    let shards = Scripted::new([split]);
    let read = range(&shards);
    assert!(matches!(read, Err(Error::Misrouted(_))), "{read:?}");
    assert_eq!(shards.calls.lock().len(), 1, "one call");
    assert!(shards.pauses.lock().is_empty(), "no pause");
}

#[test]
fn a_range_moves_on_from_a_split_and_stops_at_other_failures() {
    let shards = Scripted::new([misrouted(), Reply::Entries(Vec::new())]);
    assert_eq!(range(&shards), Ok(Vec::new()), "again after the split");
    assert_eq!(shards.pauses.lock().len(), 1, "after one pause");
    let failing = Scripted::new([Reply::Failed("no".to_owned())]);
    assert!(range(&failing).is_err());
    assert_eq!(failing.calls.lock().len(), 1, "not tried again");
    let splitting = Scripted::new(std::iter::repeat_n(misrouted(), TRIES + 1));
    assert!(
        matches!(range(&splitting), Err(Error::Misrouted(_))),
        "gives up"
    );
}
