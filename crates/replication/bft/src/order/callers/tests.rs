//! Which chains are kept, and what an order looks like without its own.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use proptest::prelude::*;

use super::{ABRIDGED, CHUNK, Callers, IDLE, LAG, ROOM, Unknown};
use crate::fixture::key;
use crate::order::{Ingress, Nonce, Order, SignedBatch, SignedIngress};
use crate::view::Time;

fn at(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

/// A chain that takes `len` bytes, told apart by `mark`.
fn chain(mark: u8, len: usize) -> Vec<u8> {
    vec![mark; len]
}

/// An order of a batch that carries `chain`.
fn order(chain: &[u8]) -> Vec<u8> {
    [&[super::BATCH], chain, b"rest"].concat()
}

/// Whether `callers` abridge an order of `chain` that expires at `expiry`.
fn known(callers: &Callers, chain: &[u8], expiry: Time) -> bool {
    let order = order(chain);
    let abridged = callers.abridge(&order, chain, expiry);
    if let Some(abridged) = &abridged {
        assert_eq!(callers.whole(abridged).unwrap(), order, "whole again");
    }
    abridged.is_some()
}

fn there_and_back(callers: &Callers) -> Callers {
    let mut own = Vec::new();
    let chunks = callers.encode(&mut own).unwrap();
    let mut reader = Reader::new(&own);
    let mut chunks = chunks.iter().map(Vec::as_slice);
    let back = Callers::decode(&mut reader, &mut chunks).unwrap();
    reader.finish().unwrap();
    assert!(chunks.next().is_none(), "no chunk is left");
    back
}

#[test]
fn an_order_of_a_caller_heard_before_travels_by_its_number() {
    let shard = Shard::whole(NamespaceId::new(7), ShardId::new(40));
    let key = key(1);
    let sender = Principal::of(&key.verifying_key());
    let ingress = |number| Ingress::new(at(60), Nonce::new([number; 16]), sender, vec![number; 9]);
    let alone = SignedIngress::sign(&key, &shard, ingress(1));
    let chain = alone.chain();
    let batch = SignedBatch::sign(&key, &shard, vec![ingress(2), ingress(3)]).unwrap();
    assert_eq!(batch.chain(), chain);
    let mut callers = Callers::default();
    for order in [Order::Command(alone.clone()), Order::Batch(batch)] {
        let bytes = order.encode();
        let fresh = Callers::default();
        assert_eq!(fresh.abridged(&order, bytes.clone()), bytes, "not heard");
        callers.hear(&chain, at(0));
        let abridged = callers.abridged(&order, bytes.clone());
        assert_eq!(abridged.len(), bytes.len() - chain.len() + 9);
        assert_eq!(callers.whole(&abridged).unwrap(), bytes);
        assert_eq!(callers.whole(&bytes).unwrap(), bytes, "whole already");
        assert_eq!(fresh.whole(&abridged), Err(Unknown));
        assert!(Order::decode(&abridged).is_err(), "no order by itself");
    }
    // Grounds come before the chain: such an order travels whole.
    let grounded = Order::Grounded(alone, vec![1]);
    assert_eq!(
        callers.abridged(&grounded, grounded.encode()),
        grounded.encode()
    );
}

#[test]
fn a_batch_travels_by_number_only_if_its_last_ingress_expires_in_time() {
    let shard = Shard::whole(NamespaceId::new(7), ShardId::new(40));
    let key = key(1);
    let sender = Principal::of(&key.verifying_key());
    let late = Time::ZERO.after(IDLE).after(Duration::from_nanos(1));
    let ingress = |expiry| Ingress::new(expiry, Nonce::fresh(), sender, vec![1]);
    let batch = SignedBatch::sign(&key, &shard, vec![ingress(late), ingress(at(1))]).unwrap();
    let mut callers = Callers::default();
    callers.hear(&batch.chain(), at(0));
    let order = Order::Batch(batch);
    assert_eq!(callers.abridged(&order, order.encode()), order.encode());
}

#[test]
fn what_is_no_abridged_order_is_not_made_whole() {
    let mut callers = Callers::default();
    callers.hear(b"chain", at(0));
    let abridged = |tag| [&[ABRIDGED][..], &[0; 8], &[tag], b"rest"].concat();
    assert_eq!(
        callers.whole(&abridged(super::COMMAND)).unwrap().as_ref(),
        [&[super::COMMAND], &b"chainrest"[..]].concat()
    );
    assert_eq!(callers.whole(&abridged(1)), Err(Unknown), "of another kind");
    assert_eq!(callers.whole(&[ABRIDGED, 0]), Err(Unknown), "cut short");
    assert_eq!(
        callers.whole(&[&[ABRIDGED][..], &[0; 8]].concat()),
        Err(Unknown)
    );
    assert_eq!(callers.whole(&[]).unwrap().as_ref(), b"", "nothing");
}

#[test]
fn the_longest_unheard_go_when_a_new_one_finds_no_room() {
    let mut callers = Callers::default();
    let quarter = ROOM.div_euclid(4);
    for mark in 0..4 {
        callers.hear(&chain(mark, quarter), at(u64::from(mark)));
    }
    assert!((0..4).all(|mark| known(&callers, &chain(mark, quarter), at(60))));
    // The first is heard again, later than its number says.
    callers.hear(&chain(0, quarter), at(100));
    let soon = Time::ZERO.after(IDLE).after(Duration::from_secs(1));
    callers.hear(&chain(8, 1), soon);
    assert!(!known(&callers, &chain(8, 1), soon), "none was idle yet");
    let later = soon.after(Duration::from_nanos(1));
    callers.hear(&chain(8, 1), later);
    assert!(known(&callers, &chain(8, 1), later));
    let kept = |mark| {
        let name = *blake3::hash(&chain(mark, quarter)).as_bytes();
        callers.numbers.contains_key(&name)
    };
    assert_eq!([0, 1, 2, 3].map(kept), [true, false, true, true]);
    assert_eq!(callers.taken, 3 * quarter + 1);
}

#[test]
fn as_many_go_as_a_new_one_needs_and_none_for_one_too_long() {
    let mut callers = Callers::default();
    let quarter = ROOM.div_euclid(4);
    for mark in 0..4 {
        callers.hear(&chain(mark, quarter), at(0));
    }
    let later = at(1).after(IDLE);
    let before = callers.clone();
    callers.hear(&chain(9, ROOM + 1), later);
    assert_eq!(callers, before, "it would not fit alone");
    callers.hear(&chain(9, 2 * quarter), later);
    assert_eq!(callers.known.len(), 3);
    assert_eq!(callers.taken, ROOM);
    assert_eq!(before.known.len(), 4, "a copy stays as it was");
}

#[test]
fn when_a_caller_was_heard_is_not_written_down_with_every_order() {
    let mut callers = Callers::default();
    let own = chain(1, 10);
    callers.hear(&own, at(0));
    let first = callers.clone();
    callers.hear(&own, Time::ZERO.after(LAG));
    assert!(
        Arc::ptr_eq(&callers.known, &first.known),
        "a minute at most"
    );
    callers.hear(&own, at(61));
    assert!(known(&callers, &own, at(61).after(IDLE)));
    assert!(!known(&callers, &own, at(62).after(IDLE)));
    assert_eq!(callers.known.len(), 1);
}

#[test]
fn the_chains_go_in_chunks_and_what_does_not_add_up_is_refused() {
    let mut callers = Callers::default();
    assert_eq!(there_and_back(&callers), callers, "none");
    for mark in 0..5 {
        callers.hear(&chain(mark, CHUNK.div_euclid(2)), at(u64::from(mark)));
    }
    let mut own = Vec::new();
    assert_eq!(callers.encode(&mut own).unwrap().len(), 3);
    assert_eq!(there_and_back(&callers), callers);
    let mut full = Callers::default();
    full.hear(&chain(0, CHUNK.saturating_sub(4)), at(0));
    full.hear(&chain(1, 1), at(1));
    assert_eq!(full.encode(&mut own).unwrap().len(), 2, "a chunk is full");
    let read = |next: u64, numbers: &[u64], chunk: &[u8]| {
        let mut listed = next.to_le_bytes().to_vec();
        listed.extend(u32::try_from(numbers.len()).unwrap().to_le_bytes());
        for number in numbers {
            listed.extend(number.to_le_bytes());
            listed.extend([0; 8]);
        }
        Callers::decode(&mut Reader::new(&listed), &mut std::iter::once(chunk)).map(drop)
    };
    let two = [1, 0, 0, 0, 5, 1, 0, 0, 0, 6];
    assert_eq!(read(2, &[0, 1], &two), Ok(()));
    assert_eq!(read(1, &[0, 1], &two), Err(DecodeError::Invalid), "ahead");
    assert_eq!(read(2, &[1, 1], &two), Err(DecodeError::Invalid), "twice");
    assert_eq!(read(3, &[0], &two), Err(DecodeError::Trailing), "one more");
    assert_eq!(read(3, &[0, 1, 2], &two), Err(DecodeError::Truncated));
}

proptest! {
    /// However callers come and go, an order that was abridged is made
    /// whole for as long as it may apply, no number is given twice, and a
    /// ledger that starts from a checkpoint goes on alike.
    #[test]
    fn an_abridged_order_is_made_whole_until_it_expires(
        heard in proptest::collection::vec((0_u8..12, 0_u64..600), 1..40),
        lifetime in 1_u64..1200,
    ) {
        let len = ROOM.div_euclid(5);
        let mut callers = Callers::default();
        let mut now = 0_u64;
        let mut pending: Vec<(u64, Vec<u8>, Vec<u8>)> = Vec::new();
        let mut given: BTreeMap<super::Number, u8> = BTreeMap::new();
        for (mark, passed) in heard {
            now = now.saturating_add(passed);
            callers.hear(&chain(mark, len), at(now));
            callers = there_and_back(&callers);
            prop_assert!(callers.taken <= ROOM);
            for (number, caller) in &*callers.known {
                let its = caller.chain[0];
                prop_assert_eq!(*given.entry(*number).or_insert(its), its);
            }
            pending.retain(|(expiry, ..)| *expiry >= now);
            for (_, abridged, whole) in &pending {
                prop_assert!(callers.whole(abridged).unwrap() == whole.as_slice());
            }
            let own = chain(mark, len);
            let whole = order(&own);
            let expiry = now.saturating_add(lifetime);
            if let Some(abridged) = callers.abridge(&whole, &own, at(expiry)) {
                pending.push((expiry, abridged, whole));
            }
        }
    }
}
