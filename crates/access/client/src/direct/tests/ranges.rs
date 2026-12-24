//! Ranges read from the one shard that holds them.

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, ShardId, ShardMap, Split};
use oleaph_storage::{End, KeyValue, Limit, Order, Span, Version, Window};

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
    assert_eq!(*shards.calls.lock(), [Call::LatestRange(members().into())]);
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
                window: members().into(),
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

/// Three shards: one before `g`, one before `p`, and the rest.
fn thirds() -> ShardMap {
    let mut map = ShardMap::new();
    for (at, id) in [("g", 2), ("p", 3)] {
        let left = map.locate(at.as_bytes());
        let halves = left
            .split(&Split::new(at, ShardId::new(id), left.epoch()))
            .unwrap();
        map.split(&halves).unwrap();
    }
    map
}

/// The entries of `keys`, each holding itself.
fn entries(keys: &[&str]) -> Vec<KeyValue> {
    let bytes = |key: &&str| (key.as_bytes().to_vec(), key.as_bytes().to_vec());
    keys.iter().map(bytes).collect()
}

fn between(start: &str, end: &str) -> Span {
    Span::new(start, End::Before(end.into())).unwrap()
}

/// How a read of the entries from `c` to `t` went.
#[derive(Debug, PartialEq, Eq)]
struct Went {
    read: Result<Vec<KeyValue>, Error>,
    /// What was asked of which shard.
    asked: Vec<(u64, Call)>,
}

/// How a read of the entries from `c` to `t` in `order`, up to `limit`, goes
/// when the shards reply with `replies`.
fn windowed(order: Order, limit: Limit, replies: Vec<Reply>) -> Went {
    let shards = Scripted {
        map: Some(thirds()),
        ..Scripted::new(replies)
    };
    let window = Window::new(between("c", "t"), order, limit);
    let read = Direct::new(&shards)
        .window(NamespaceId::DEFAULT, &window)
        .now_or_never()
        .expect("ready");
    let asked = shards
        .asked
        .lock()
        .iter()
        .map(|shard| shard.get())
        .zip(shards.calls.lock().clone())
        .collect();
    Went { read, asked }
}

fn asked_for(shard: u64, span: Span, order: Order, most: u64) -> (u64, Call) {
    let window = Window::new(span, order, Limit::entries(most));
    (shard, Call::LatestRange(window))
}

fn found(keys: &[&str]) -> Reply {
    Reply::Entries(entries(keys))
}

#[test]
fn a_window_is_read_shard_by_shard_until_it_is_full() {
    let three = Limit::entries(3);
    let rising = Order::Ascending;
    assert_eq!(
        windowed(rising, three, vec![found(&["d", "e"]), found(&["h"])]),
        Went {
            read: Ok(entries(&["d", "e", "h"])),
            asked: vec![
                asked_for(1, between("c", "g"), rising, 3),
                asked_for(2, between("g", "p"), rising, 1),
            ],
        },
        "the second for what is left, and the third not at all"
    );
    let falling = Order::Descending;
    assert_eq!(
        windowed(falling, three, vec![found(&["s", "q"]), found(&["n"])]),
        Went {
            read: Ok(entries(&["s", "q", "n"])),
            asked: vec![
                asked_for(3, between("p", "t"), falling, 3),
                asked_for(2, between("g", "p"), falling, 1),
            ],
        },
        "from the last shard back"
    );
}

#[test]
fn a_window_with_fewer_entries_than_asked_for_ends_with_its_span() {
    for (order, shards) in [
        (Order::Ascending, [1, 2, 3]),
        (Order::Descending, [3, 2, 1]),
    ] {
        let went = windowed(order, Limit::NONE, vec![found(&[]); 3]);
        assert_eq!(went.read, Ok(Vec::new()));
        assert!(
            went.asked.iter().map(|(shard, _)| *shard).eq(shards),
            "{order:?}"
        );
    }
}

#[test]
fn a_window_of_nothing_asks_no_shard() {
    let went = windowed(Order::Ascending, Limit::entries(0), Vec::new());
    assert_eq!((went.read, went.asked), (Ok(Vec::new()), Vec::new()));
}

#[test]
fn a_window_reads_a_part_again_after_a_split_and_gives_up_in_the_end() {
    let one = Limit::entries(1);
    let split = windowed(Order::Descending, one, vec![misrouted(), found(&["s"])]);
    assert_eq!((split.read, split.asked.len()), (Ok(entries(&["s"])), 2));
    let splitting = windowed(Order::Ascending, one, vec![misrouted(); TRIES + 1]);
    assert!(
        matches!(splitting.read, Err(Error::Misrouted(_))),
        "gives up"
    );
    let failing = windowed(Order::Ascending, one, vec![Reply::Failed("no".to_owned())]);
    assert!(failing.read.is_err());
    assert_eq!(failing.asked.len(), 1, "not tried again");
}
