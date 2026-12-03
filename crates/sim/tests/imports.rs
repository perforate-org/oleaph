//! Imports: a crash fault tolerant namespace's operator carries a span
//! of its keys into a Byzantine fault tolerant shard, which takes it only
//! once a feed of its terms lets the operator in, lands it whole at one
//! version, and lands it fresh only into an empty span. The keys leave
//! where they came from once the import is sealed, and stay there if it
//! is not.

use oleaph_bft::{Landing, Unimported};
use oleaph_client::{Call, Carriage, Client, Reply, Shards as _, Uncarried};
use oleaph_raft::openraft::AsyncRuntime as _;
use oleaph_shard::NamespaceId;
use oleaph_sim::{Carrier, Cluster, Committee, Faults, Outcome, SimClock};
use oleaph_storage::{Abort, End, Span, WriteBatch};
use openraft_rt_sim::SimRuntime;

/// The keys the operator writes, and the values.
const WRITTEN: [(&[u8], &[u8]); 3] = [(b"apple", b"1"), (b"banana", b"2"), (b"cherry", b"3")];

#[test]
fn an_operator_carries_a_span_of_its_keys_into_a_bft_shard() {
    SimRuntime::with_seed(41).block_on(async {
        let mut cluster = Cluster::start(41, 3, Faults::default())
            .await
            .expect("start");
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
            span: span.clone(),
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
            span: Span::FULL,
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
        let empty = Span::new("m", End::Before(b"n".to_vec())).expect("a span");
        let occupied = Span::new("a", End::Before(b"d".to_vec())).expect("a span");
        split_ahead(&client, &committee, (occupied, empty.clone())).await;
        refused(&client, &committee, empty).await;
        cluster.shutdown().await.expect("shutdown");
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
    let asked = || {
        let divisions = committee.divisions();
        divisions.len() == committee.members().len()
            && divisions.iter().all(|division| {
                division
                    .as_ref()
                    .is_some_and(|division| division.at() == b"n")
            })
    };
    for _ in 0..30 {
        if asked() {
            break;
        }
        SimRuntime::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert!(
        asked(),
        "every member endorses it: {:?}",
        committee.divisions()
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
