//! Whose commands wait together on a shard that spaces share.

use oleaph_crypto::Principal;
use oleaph_shard::Applied;
use oleaph_storage::Outcome;

use super::*;
use crate::fixture::client;
use crate::order::{Ingress, Nonce};
use crate::replica::{Quota, Residence, Shared, Tenancy, Tenant};

/// The tests' client writes to it.
const SHOP: Tenant = Tenant::new(7);
/// The client of seed 3 does.
const GAME: Tenant = Tenant::new(8);

/// A ledger that `SHOP` and `GAME` share, with no limit either reaches.
const SHARED: Shape = (
    |_plain| {
        let owners = [(SHOP, caller()), (GAME, client(3))];
        let records = owners
            .into_iter()
            .fold(WriteBatch::new(), |batch, (tenant, key)| {
                let writer = Principal::of(&key.verifying_key());
                let opened = Residence::opened(Tenancy::new([writer]));
                opened.put(tenant, batch).unwrap()
            });
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Write::Kv(records)).unwrap();
        let quota = Quota::new(1 << 40, 1 << 40);
        let rules = Shared::new(ShardId::new(2)).on(quota);
        Ledger::new(state).ruled(Arc::new(rules))
    },
    |config| config,
);

/// The `nonce`th write of `tenant`'s key `a`, of `len` bytes, as `sender`
/// asks for it.
fn write(sender: &SigningKey, tenant: Tenant, nonce: u8, len: usize) -> Ingress {
    let batch = WriteBatch::new().put(tenant.key(b"a"), vec![nonce; len]);
    let command = Write::Kv(batch).encode().unwrap().payload().to_vec();
    let sender = Principal::of(&sender.verifying_key());
    Ingress::new(Time::new(EXPIRY), Nonce::new([nonce; 16]), sender, command)
}

/// The version that the command `waited` waits for made.
fn version(waited: &mut Waited<'_>) -> Version {
    match poll(waited) {
        Some(Ok(Settled::Applied(Applied::Data(Outcome::Committed(version))))) => version,
        other => panic!("{other:?}"),
    }
}

/// The lane that `replica` has `order` wait in at `now`.
fn lane(replica: &Replica<Bus>, order: &Order, now: u64) -> Lane {
    replica.abridged(order.encode(), Time::new(now)).1
}

#[test]
fn a_command_waits_with_its_spaces_if_one_who_may_write_there_signed_it() {
    let cluster = Cluster::shaped(SHARED);
    let replica = cluster.replica(1);
    let (ann, bob) = (caller(), client(3));
    let signed = |key: &SigningKey, ingress| {
        lane(
            replica,
            &Order::Command(SignedIngress::sign(key, &whom(), ingress)),
            1,
        )
    };
    let shop = Lane::Tenant(SHOP.get());
    assert_eq!(signed(&ann, write(&ann, SHOP, 1, 1)), shop);
    assert_eq!(
        signed(&bob, write(&bob, GAME, 1, 1)),
        Lane::Tenant(GAME.get())
    );
    assert_eq!(signed(&bob, write(&bob, SHOP, 1, 1)), Lane::Strangers);
    // Neither another's name nor a space that is not there helps.
    assert_eq!(signed(&bob, write(&ann, SHOP, 2, 1)), Lane::Strangers);
    let nowhere = write(&ann, Tenant::new(9), 1, 1);
    assert_eq!(signed(&ann, nowhere), Lane::Strangers);
    let garbled = ingress(EXPIRY, 1, b"?".to_vec());
    assert_eq!(signed(&ann, garbled), Lane::Strangers);

    let batch = |first, second| {
        let both = vec![write(&ann, first, 1, 1), write(&ann, second, 2, 1)];
        let batch = SignedBatch::sign(&ann, &whom(), both).unwrap();
        lane(replica, &Order::Batch(batch), 1)
    };
    assert_eq!(batch(SHOP, GAME), shop);
    assert_eq!(batch(GAME, SHOP), Lane::Strangers);
}

#[test]
fn what_is_of_no_space_waits_apart() {
    let cluster = Cluster::shaped(SHARED);
    let of = |order: Order| lane(cluster.replica(1), &order, 1);
    let ann = caller();
    let own = SignedIngress::sign(&ann, &whom(), write(&ann, SHOP, 1, 1));
    assert_eq!(of(Order::Grounded(own, Vec::new())), Lane::Strangers);
    assert_eq!(of(Order::Carry(vec![1])), Lane::Strangers);
    assert_eq!(of(Order::Tick), Lane::Node);
    assert_eq!(
        of(Order::Change(change_to(1, &[1, 2, 3, 4]))),
        Lane::Committee
    );
    // On a shard nobody shares, all but what the committee says of itself
    // wait together.
    let alone = Cluster::new();
    let write = Order::Command(put(1, "a", b"1"));
    assert_eq!(lane(alone.replica(1), &write, 1), Lane::Node);
    assert_eq!(
        lane(alone.replica(1), &Order::Carry(vec![1]), 1),
        Lane::Node
    );
    let change = Order::Change(change_to(1, &[1, 2, 3, 4]));
    assert_eq!(lane(alone.replica(1), &change, 1), Lane::Committee);
}

#[test]
fn a_writer_is_taken_for_one_for_a_while() {
    const KEPT: u64 = 10_000_000_000;
    let cluster = Cluster::shaped(SHARED);
    let replica = cluster.replica(1);
    let (ann, eve) = (caller(), client(4));
    let signed = |key: &SigningKey| {
        let ingress = write(key, SHOP, 1, 1);
        Order::Command(SignedIngress::sign(key, &whom(), ingress))
    };
    let Usher::Shared(known) = &replica.usher else {
        panic!("the shard is shared");
    };
    // Eve was one until just now, when the ledger lost her.
    let was = (SHOP, Principal::of(&eve.verifying_key()));
    let _new = known.lock().insert(was, Time::new(5));
    let shop = Lane::Tenant(SHOP.get());
    assert_eq!(lane(replica, &signed(&ann), 5), shop);
    assert_eq!(known.lock().len(), 2, "both");
    assert_eq!(lane(replica, &signed(&eve), 4 + KEPT), shop);
    assert_eq!(lane(replica, &signed(&eve), 5 + KEPT), Lane::Strangers);
    assert_eq!(known.lock().len(), 1, "she is forgotten");
    assert_eq!(lane(replica, &signed(&eve), 5), Lane::Strangers);
    assert_eq!(lane(replica, &signed(&ann), 5 + KEPT), shop, "looked up");
}

#[test]
fn no_more_writers_are_remembered_than_there_is_room_for() {
    let cluster = Cluster::shaped(SHARED);
    let replica = cluster.replica(1);
    let Usher::Shared(known) = &replica.usher else {
        panic!("the shard is shared");
    };
    let writer = Principal::of(&caller().verifying_key());
    let others = (100..100 + 4096).map(|of| ((Tenant::new(of), writer), Time::new(1)));
    known.lock().extend(others);
    let order = Order::Command(SignedIngress::sign(
        &caller(),
        &whom(),
        write(&caller(), SHOP, 1, 1),
    ));
    assert_eq!(lane(replica, &order, 1), Lane::Tenant(SHOP.get()));
    assert_eq!(known.lock().len(), 1);
}

#[test]
fn a_busy_space_does_not_have_the_others_wait_behind_it() {
    let cluster = Cluster::shaped(SHARED);
    let (ann, bob) = (caller(), client(3));
    let mut hers: Vec<Waited<'_>> = (0..24)
        .map(|nonce| {
            let ingress = write(&ann, SHOP, nonce, 200 * 1024);
            cluster.put(1, SignedIngress::sign(&ann, &whom(), ingress))
        })
        .collect();
    let his = write(&bob, GAME, 1, 1);
    let mut his = cluster.put(1, SignedIngress::sign(&bob, &whom(), his));
    cluster.carry();
    let his = version(&mut his);
    let after = hers.iter_mut().map(version).filter(|of| *of > his).count();
    assert!(after >= 18, "{after} of hers went after his");
}
