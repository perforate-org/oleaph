//! Orders signed for one committee, handed to another.

use std::time::Duration;

use oleaph_crypto::Principal;
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{Command, Outcome, WriteBatch};

use crate::fixture::{DOMAIN, caller, committee, heirs, shard, vouchers};
use crate::order::{Addressee, Forgery, Ingress, LINGER, Nonce, Order, SignedBatch, SignedIngress};
use crate::replica::{LIFETIME, Ledger, Settled};
use crate::view::{Epoch, Time};
use crate::{Domain, Vouchers};

/// The time of the first block.
const START: Time = Time::ZERO;

/// An ingress of the tests' client, which puts a key and expires a lifetime
/// after `now`.
fn write(now: Time, nonce: u8) -> Ingress {
    let command = Command::Kv(WriteBatch::new().put("k", "v")).encode();
    let sender = Principal::of(&caller().verifying_key());
    let bytes = command.unwrap().payload().to_vec();
    Ingress::new(now.after(LIFETIME), Nonce::new([nonce; 16]), sender, bytes)
}

/// One such, alone, and two together, signed at `now` for the first shard of
/// `vouchers`.
fn orders(vouchers: &Vouchers, now: Time) -> Vec<Vec<u8>> {
    let whom = Addressee::new(&shard(), vouchers);
    let alone = SignedIngress::sign(&caller(), &whom, write(now, 1));
    let both = vec![write(now, 2), write(now, 3)];
    let both = SignedBatch::sign(&caller(), &whom, both).unwrap();
    vec![Order::Command(alone).encode(), Order::Batch(both).encode()]
}

/// How many writes `settled` tells to have applied, where no other is but
/// forged.
fn committed(settled: &Settled) -> usize {
    if let Settled::Batch(each) = settled {
        return each.iter().map(committed).sum();
    }
    let forged = matches!(settled, Settled::Forged(Forgery::Signature));
    let data = matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Committed(_)))
    );
    assert!(forged || data, "{settled:?}");
    usize::from(data)
}

/// How many writes of `orders` apply in a block that the committee of
/// `vouchers` decides at `now`.
fn applied(ledger: &mut Ledger, orders: &[Vec<u8>], vouchers: &Vouchers, now: Time) -> usize {
    let orders = orders.iter().map(Vec::as_slice);
    let settled = ledger.advance(now, orders, vouchers).unwrap();
    settled.iter().map(committed).sum()
}

//= docs/architecture.md#consensus
//# a write signed for one cluster applies in no other
#[test]
fn what_is_signed_for_one_cluster_applies_in_no_other() {
    let given = orders(&vouchers(), START);
    let mut here = Ledger::new(ShardState::default());
    assert_eq!(applied(&mut here, &given, &vouchers(), START), 3);
    // The same shard of the same space, by its number, in clusters that
    // differ in their members' keys, or in how they were founded.
    let keys = Vouchers::new(Epoch::new(1), heirs(), DOMAIN);
    let founding = Vouchers::new(Epoch::FIRST, committee(), Domain::new([2; 32]));
    for elsewhere in [keys, founding] {
        let mut there = Ledger::new(ShardState::default());
        assert_eq!(applied(&mut there, &given, &elsewhere, START), 0);
        let own = orders(&elsewhere, START);
        assert_eq!(applied(&mut there, &own, &elsewhere, START), 3);
    }
}

#[test]
fn what_was_signed_for_the_committee_before_applies_for_a_while() {
    let before = vouchers();
    let after = Vouchers::new(Epoch::new(1), heirs(), DOMAIN);
    // It sat for long, with no block to tell so.
    let change = START.after(LINGER.saturating_mul(3));
    let end = change.after(LINGER);
    let late = end.after(Duration::from_nanos(1));
    for (now, taken) in [(change, 3), (end, 3), (late, 0)] {
        let mut ledger = Ledger::new(ShardState::default());
        assert_eq!(applied(&mut ledger, &[], &before, START), 0);
        assert_eq!(applied(&mut ledger, &[], &after, change), 0);
        let given = orders(&before, now);
        assert_eq!(applied(&mut ledger, &given, &after, now), taken, "{now:?}");
    }
}
