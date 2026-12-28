//! What a replica tells of the calls its shard owes its apps.

use oleaph_storage::Call;

use super::*;
use crate::replica::fixture::{controlling, install, proving, shop, side};
use crate::replica::{Handler, Turn};

/// Where the other shard starts: between the keys the app's handler writes.
const HALF: &[u8] = b"app/shop/d";

#[test]
fn a_replica_knows_the_handlers_it_is_to_run_across_shards_and_vouches_for_no_unsigned_call() {
    let half = |_| {
        let state = ShardState::new(side(HALF, 1), KvState::default());
        Ledger::new(state).on(controlling(proving()))
    };
    let cluster = Cluster::shaped((half, |config| config));
    let prefixes = [b"count".to_vec()].to_vec();
    let later = [b"0 count said".to_vec()].to_vec();
    let later = Call::app(shop(), b"later".to_vec(), prefixes, later);
    for (nonce, command) in [(1, install()), (2, Write::Call(later.clone()))] {
        let bytes = command.encode().unwrap().payload().to_vec();
        let signed = SignedIngress::sign(
            &caller(),
            &kept(&side(HALF, 1)),
            ingress(EXPIRY, nonce, bytes),
        );
        let ran = cluster.finish(cluster.replica(1).offer(signed)).unwrap();
        assert!(matches!(ran, Settled::Applied(_)), "{ran:?}");
        cluster.carry();
    }
    let mut now = 0;
    for node in 1..=4 {
        let replica = cluster.replica(node);
        let handlers = replica.handlers();
        assert_eq!(handlers.len(), 1, "{node}: {handlers:?}");
        let turn = handlers.first().map(Handler::turn);
        now += usize::from(turn == Some(Turn::Now));
        assert!(replica.vouches(&later).is_err(), "nobody signed it");
    }
    assert_eq!(now, 1, "one of them goes first");
}
