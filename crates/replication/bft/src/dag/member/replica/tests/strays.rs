//! A replica that applied another state than the others.

use super::{Cluster, PLAIN, When, put};
use crate::dag::Weight;

/// Four replicas that applied `value` and signed that they did.
fn signed(value: &[u8]) -> Cluster {
    let cluster = Cluster::when(PLAIN, When::AtOnce);
    cluster.run(1, put(1, "a", value));
    for _ in 0..4 {
        cluster.beat();
    }
    cluster
}

#[test]
fn a_replica_whose_state_is_not_what_a_quorum_signed_says_so() {
    let unsigned = Cluster::when(PLAIN, When::AtOnce);
    assert_eq!(unsigned.replica(2).strays(), None, "nobody signed anything");
    let (cluster, others) = (signed(b"1"), signed(b"2"));
    let replica = cluster.replica(2);
    assert_eq!(replica.strays(), None);
    let attested = others.replica(2).inner.lock().attested.clone();
    replica.inner.lock().attested = attested;
    let height = others.replica(2).attested(Weight::Quorum).unwrap();
    assert_eq!(replica.strays(), Some(height.applied().height()));
}
