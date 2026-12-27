//! Imports: a crash fault tolerant namespace's operator carries a span
//! of its keys into a Byzantine fault tolerant shard, which takes it only
//! once a feed of its terms lets the operator in, lands it whole at one
//! version, and lands it fresh only into an empty span. The keys leave
//! where they came from once the import is sealed, and stay there if it
//! is not.

use oleaph_bft::{Landing, Unimported};
use oleaph_client::{Call, Carriage, Client, Reply, Shards as _, Uncarried};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::NamespaceId;
use oleaph_sim::{Carrier, Cluster, Committee, Faults, Outcome, SimClock};
use oleaph_storage::{Abort, End, Span, Version, WriteBatch};
use openraft_rt_sim::SimRuntime;

/// The keys the operator writes, and the values.
const WRITTEN: [(&[u8], &[u8]); 3] = [(b"apple", b"1"), (b"banana", b"2"), (b"cherry", b"3")];

// A fast check, so that a carrier that routes the committee's shard to
// the cluster fails here instead of leaving every import to time out.
#[test]
fn a_client_reads_the_committee_s_shard() {
    SimRuntime::with_seed(40).block_on(async {
        let mut cluster = Cluster::start(40, 3, Faults::default()).expect("start");
        cluster.settle().await.expect("settle");
        let committee = Committee::charter(&cluster, 40, None)
            .await
            .expect("chartered");
        let client = committee.carrier(&cluster, 40);
        assert!(client.learn().await, "the client learns");
        assert_eq!(
            scan(&client, committee.namespace(), (Version::ZERO, Span::FULL)).await,
            Some(Reply::Entries(Vec::new())),
            "it answers, holding nothing yet"
        );
        cluster.shutdown().expect("shutdown");
    });
}

#[test]
fn an_operator_carries_a_span_of_its_keys_into_a_bft_shard() {
    SimRuntime::with_seed(41).block_on(async {
        let mut cluster = Cluster::start(41, 3, Faults::default()).expect("start");
        cluster.settle().await.expect("settle");
        write(&cluster, &WRITTEN).await;
        write(&cluster, &[(b"zebra", b"9")]).await;
        let committee = Committee::charter(&cluster, 41, None)
            .await
            .expect("chartered");
        let client = committee.carrier(&cluster, 41);
        assert!(client.learn().await, "the client learns");
        let span = Span::new("a", End::Before(b"d".to_vec())).expect("a span");
        let carriage = Carriage::new(
            NamespaceId::DEFAULT,
            committee.namespace(),
            span.clone(),
            Landing::Fresh,
        );
        assert_eq!(
            client.carry(&carriage).await,
            Err(Uncarried::Refused(Unimported::Unfed)),
            "no feed lets the operator in yet"
        );
        // The import it did not take left the span where it was, unlocked.
        write(&cluster, &WRITTEN).await;
        let _serial = committee.feed(NamespaceId::DEFAULT).await.expect("fed");
        let carried = client.carry(&carriage).await.expect("carried");
        let shard = client
            .locate(committee.namespace(), b"apple")
            .expect("the shard");
        let landed = Call::Scan {
            at: carried.at(),
            window: span.clone().into(),
        };
        let expected = WRITTEN
            .iter()
            .map(|(key, value)| (key.to_vec(), value.to_vec()))
            .collect();
        assert_eq!(
            client.call(shard, landed).await,
            Some(Reply::Entries(expected)),
            "the span landed whole, and nothing after it"
        );
        let source = client
            .locate(NamespaceId::DEFAULT, b"apple")
            .expect("the shard it came from");
        let left = |at| Call::Scan {
            at,
            window: Span::FULL.into(),
        };
        assert_eq!(
            client
                .call(source, left(carried.cleared().expect("cleared")))
                .await,
            Some(Reply::Entries(vec![(b"zebra".to_vec(), b"9".to_vec())])),
            "it left where it came from, and only it"
        );
        assert_eq!(
            client.carry(&carriage).await,
            Err(Uncarried::Empty),
            "nothing is left to carry"
        );
        write(&cluster, &WRITTEN).await;
        assert_eq!(
            client.carry(&carriage).await,
            Err(Uncarried::Refused(Unimported::Occupied)),
            "a fresh import lands only in an empty span"
        );
        let replace = Carriage::new(
            NamespaceId::DEFAULT,
            committee.namespace(),
            span,
            Landing::Replace,
        );
        let again = client.carry(&replace).await.expect("replaced");
        assert!(again.at() > carried.at(), "at a later version");
        one_at_a_time(&cluster, &committee, &client, &replace).await;
        let large = Span::new("p", End::Before(b"q".to_vec())).expect("a span");
        Box::pin(in_pieces((&cluster, &committee), &client, large)).await;
        let copied = Span::new("r", End::Before(b"s".to_vec())).expect("a span");
        Box::pin(copies_and_patches((&cluster, &committee), &client, copied)).await;
        let stopped = Span::new("t", End::Before(b"u".to_vec())).expect("a span");
        Box::pin(stops_where_occupied(
            (&cluster, &committee),
            &client,
            stopped,
        ))
        .await;
        let empty = Span::new("m", End::Before(b"n".to_vec())).expect("a span");
        let occupied = Span::new("a", End::Before(b"d".to_vec())).expect("a span");
        split_ahead(&client, &committee, (occupied, empty.clone())).await;
        Box::pin(refused(&client, &committee, empty)).await;
        let _unfed = committee.unfeed(NamespaceId::DEFAULT).await.expect("unfed");
        write(&cluster, &WRITTEN).await;
        assert_eq!(
            client.carry(&replace).await,
            Err(Uncarried::Refused(Unimported::Unfed)),
            "a feed taken away lets no import open"
        );
        cluster.shutdown().expect("shutdown");
    });
}

/// Writes each of `entries` to the default namespace of `cluster`.
async fn write(cluster: &Cluster, entries: &[(&[u8], &[u8])]) {
    for (key, value) in entries {
        let batch = WriteBatch::new().put(*key, *value);
        assert_eq!(cluster.write(batch).await, Outcome::Acked, "write");
    }
}

/// Two clients carry the span `replace` names at once: the first to lock
/// it carries it, and the other finds it locked.
async fn one_at_a_time(
    cluster: &Cluster,
    committee: &Committee,
    client: &Client<Carrier<'_>, SimClock>,
    replace: &Carriage,
) {
    write(cluster, &WRITTEN).await;
    let other = committee.carrier(cluster, 42);
    assert!(other.learn().await, "the other client learns");
    let (first, second) = Box::pin(futures_util::future::join(
        client.carry(replace),
        other.carry(replace),
    ))
    .await;
    let locked = [&first, &second]
        .into_iter()
        .filter(|each| matches!(each, Err(Uncarried::Unfrozen(Abort::Locked { .. }))))
        .count();
    assert!(first.is_ok() || second.is_ok(), "{first:?} {second:?}");
    assert_eq!(locked, 1, "{first:?} {second:?}");
}

/// `client` carries a span too large for one piece in several, one after
/// another: every key lands, and leaves where it came from.
async fn in_pieces(
    (cluster, committee): (&Cluster, &Committee),
    client: &Client<Carrier<'_>, SimClock>,
    span: Span,
) {
    // Values large enough that the keys come in a parcel each.
    let large = vec![7_u8; 3 << 19];
    let keys: [&[u8]; 3] = [b"p1", b"p2", b"p3"];
    let entries: Vec<(&[u8], &[u8])> = keys.iter().map(|key| (*key, large.as_slice())).collect();
    write(cluster, &entries).await;
    let carriage = Carriage::new(
        NamespaceId::DEFAULT,
        committee.namespace(),
        span.clone(),
        Landing::Fresh,
    )
    // Two parcels to a piece: the first two keys, then the last.
    .in_pieces_of((3 << 20) + 16);
    let carried = client.carry(&carriage).await;
    assert!(
        matches!(&carried, Ok(carried) if carried.pieces() == 2 && carried.staged() == 3),
        "{carried:?}"
    );
    let Ok(carried) = carried else {
        return;
    };
    // Before the last piece, the client asked a split where it begins.
    endorsed(committee, b"p3").await;
    let expected = keys
        .iter()
        .map(|key| (key.to_vec(), large.clone()))
        .collect();
    let at = carried.at();
    assert_eq!(
        scan(client, committee.namespace(), (at, span.clone())).await,
        Some(Reply::Entries(expected)),
        "every piece landed"
    );
    assert!(carried.cleared().is_some(), "cleared");
    if let Some(cleared) = carried.cleared() {
        assert_eq!(
            scan(client, NamespaceId::DEFAULT, (cleared, span)).await,
            Some(Reply::Entries(Vec::new())),
            "and left"
        );
    }
}

/// `client` copies a span, and later copies it again as a patch: the
/// second stages only the parcel that changed, and the span stays where
/// it came from.
async fn copies_and_patches(
    (cluster, committee): (&Cluster, &Committee),
    client: &Client<Carrier<'_>, SimClock>,
    span: Span,
) {
    // Values large enough that the keys come in a parcel each.
    let (old, new) = (vec![1_u8; 3 << 19], vec![2_u8; 3 << 19]);
    let keys: [&[u8]; 3] = [b"r1", b"r2", b"r3"];
    let entries: Vec<(&[u8], &[u8])> = keys.iter().map(|key| (*key, old.as_slice())).collect();
    write(cluster, &entries).await;
    let copy = Carriage::new(
        NamespaceId::DEFAULT,
        committee.namespace(),
        span.clone(),
        Landing::Patch,
    )
    .keeping();
    let first = client.carry(&copy).await;
    assert!(
        matches!(&first, Ok(first) if first.staged() == 3 && first.cleared().is_none()),
        "every parcel, the first time: {first:?}"
    );
    write(cluster, &[(b"r2", new.as_slice())]).await;
    let second = client.carry(&copy).await;
    assert!(
        matches!(&second, Ok(second) if second.staged() == 1),
        "only what changed: {second:?}"
    );
    let Ok(second) = second else {
        return;
    };
    let expected: Vec<_> = [(b"r1", &old), (b"r2", &new), (b"r3", &old)]
        .into_iter()
        .map(|(key, value)| (key.to_vec(), value.clone()))
        .collect();
    assert_eq!(
        scan(client, committee.namespace(), (second.at(), span.clone())).await,
        Some(Reply::Entries(expected.clone())),
        "the span as it is now"
    );
    assert_eq!(
        scan(client, NamespaceId::DEFAULT, (second.read_at(), span)).await,
        Some(Reply::Entries(expected)),
        "and still where it came from"
    );
}

/// `client` carries a span in pieces into a shard that already holds a
/// key of its last piece: each piece lands only over its own keys, so
/// those before land and leave, and the last is refused and stays.
async fn stops_where_occupied(
    (cluster, committee): (&Cluster, &Committee),
    client: &Client<Carrier<'_>, SimClock>,
    span: Span,
) {
    // Values large enough that the keys come in a parcel each.
    let large = vec![5_u8; 3 << 19];
    let keys: [&[u8]; 3] = [b"t1", b"t2", b"t3"];
    let entries: Vec<(&[u8], &[u8])> = keys.iter().map(|key| (*key, large.as_slice())).collect();
    write(cluster, &entries).await;
    let last = Span::new("t3", End::Before(b"t4".to_vec()));
    let copy = last.map(|last| {
        Carriage::new(
            NamespaceId::DEFAULT,
            committee.namespace(),
            last,
            Landing::Fresh,
        )
        .keeping()
    });
    let Some(copy) = copy else {
        return;
    };
    assert!(client.carry(&copy).await.is_ok(), "the last key copied");
    let carriage = Carriage::new(
        NamespaceId::DEFAULT,
        committee.namespace(),
        span.clone(),
        Landing::Fresh,
    )
    .in_pieces_of(1);
    assert_eq!(
        client.carry(&carriage).await,
        Err(Uncarried::Refused(Unimported::Occupied)),
        "the last piece lands over a key"
    );
    let begun = match client.locate(NamespaceId::DEFAULT, b"t1") {
        Some(source) => client.call(source, Call::Begin).await,
        None => None,
    };
    assert!(matches!(begun, Some(Reply::Begun { .. })), "{begun:?}");
    let Some(Reply::Begun { at, .. }) = begun else {
        return;
    };
    assert_eq!(
        scan(client, NamespaceId::DEFAULT, (at, span)).await,
        Some(Reply::Entries(vec![(b"t3".to_vec(), large)])),
        "the pieces before it left"
    );
}

/// What `client` reads of `span` at `at` in the shard of `namespace` that
/// holds its start.
async fn scan(
    client: &Client<Carrier<'_>, SimClock>,
    namespace: NamespaceId,
    (at, span): (Version, Span),
) -> Option<Reply> {
    let shard = client.locate(namespace, span.start())?;
    let window = span.into();
    client.call(shard, Call::Scan { at, window }).await
}

/// `client` asks `committee` to split its shard ahead of an import, only
/// in a span that holds no key: not `landed`, where keys landed, but
/// `empty`, which then splits at its end in every member's view.
async fn split_ahead(
    client: &Client<Carrier<'_>, SimClock>,
    committee: &Committee,
    (landed, empty): (Span, Span),
) {
    let into = |span| {
        Carriage::new(
            NamespaceId::DEFAULT,
            committee.namespace(),
            span,
            Landing::Fresh,
        )
    };
    assert_eq!(
        client.divide(&into(landed), b"b").await,
        Err(Uncarried::Refused(Unimported::Occupied)),
        "not where keys landed"
    );
    assert_eq!(client.divide(&into(empty), b"n").await, Ok(()), "asked");
    endorsed(committee, b"n").await;
}

/// Waits until every member of `committee` would endorse a split of its
/// shard at `at`, for 30 seconds at most.
async fn endorsed(committee: &Committee, at: &[u8]) {
    let asked = async || {
        committee.divisions().await.is_ok_and(|divisions| {
            divisions.len() == committee.members().len()
                && divisions.iter().all(|division| {
                    division
                        .as_ref()
                        .is_some_and(|division| division.at() == at)
                })
        })
    };
    for _ in 0..30 {
        if asked().await {
            break;
        }
        SimRuntime::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert!(
        asked().await,
        "every member endorses it: {:?}",
        committee.divisions().await
    );
}

/// What `client` cannot carry, whatever the feeds of `committee` say;
/// `empty` holds no key.
async fn refused(client: &Client<Carrier<'_>, SimClock>, committee: &Committee, empty: Span) {
    let across = Carriage::new(
        NamespaceId::DEFAULT,
        NamespaceId::new(99),
        Span::FULL,
        Landing::Fresh,
    );
    assert_eq!(
        client.carry(&across).await,
        Err(Uncarried::Unknown(NamespaceId::new(99))),
        "a namespace the client does not know"
    );
    let unvouched = Carriage::new(
        NamespaceId::DEFAULT,
        NamespaceId::DEFAULT,
        Span::FULL,
        Landing::Fresh,
    );
    assert_eq!(
        client.carry(&unvouched).await,
        Err(Uncarried::Unvouched(NamespaceId::DEFAULT)),
        "a namespace no committee keeps"
    );
    let backwards = Carriage::new(
        committee.namespace(),
        NamespaceId::DEFAULT,
        Span::FULL,
        Landing::Fresh,
    );
    assert_eq!(
        client.carry(&backwards).await,
        Err(Uncarried::Unmovable(committee.namespace())),
        "a committee's keys are not the operator's to move"
    );
    let nothing = Carriage::new(
        NamespaceId::DEFAULT,
        committee.namespace(),
        empty,
        Landing::Fresh,
    );
    assert_eq!(
        client.carry(&nothing).await,
        Err(Uncarried::Empty),
        "nothing to carry"
    );
}
