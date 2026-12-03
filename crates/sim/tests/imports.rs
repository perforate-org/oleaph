//! Imports: a crash fault tolerant namespace's operator carries a span
//! of its keys into a Byzantine fault tolerant shard, which takes it only
//! once a feed of its terms lets the operator in, lands it whole at one
//! version, and lands it fresh only into an empty span.

use oleaph_bft::{Landing, Unimported};
use oleaph_client::{Call, Carriage, Reply, Shards as _, Uncarried};
use oleaph_raft::openraft::AsyncRuntime as _;
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Committee, Faults, Outcome};
use oleaph_storage::{End, Span, WriteBatch};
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
        for (key, value) in WRITTEN.into_iter().chain([(&b"zebra"[..], &b"9"[..])]) {
            let batch = WriteBatch::new().put(key, value);
            assert_eq!(cluster.write(batch).await, Outcome::Acked, "write");
        }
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
        let nothing = Carriage::new(
            NamespaceId::DEFAULT,
            committee.namespace(),
            Span::new("m", End::Before(b"n".to_vec())).expect("a span"),
            Landing::Fresh,
        );
        assert_eq!(
            client.carry(&nothing).await,
            Err(Uncarried::Empty),
            "nothing to carry"
        );
        cluster.shutdown().await.expect("shutdown");
    });
}
