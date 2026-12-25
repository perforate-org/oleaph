//! What an order looks like without its chains, and made whole again.

use std::borrow::Cow;
use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_crypto::{Chain, Delegation, Principal, SignedDelegation, SigningKey};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Command, Deadline, Face, RequestHead};

use super::shelf::{IDLE, Number};
use super::{ABRIDGED, APART, Abridging, Callers, USERS_LONGEST, Unknown};
use crate::fixture::key;
use crate::order::{Ingress, Nonce, Order, SignedBatch, SignedIngress, encoded};
use crate::view::Time;

fn at(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

fn shard() -> Shard {
    Shard::whole(NamespaceId::new(7), ShardId::new(40))
}

/// An ingress of [`key`] 1 that expires at `expiry`, with `command`.
fn ingress(expiry: Time, command: Vec<u8>) -> Ingress {
    let sender = Principal::of(&key(1).verifying_key());
    Ingress::new(expiry, Nonce::fresh(), sender, command)
}

/// The command that carries a request `by` signed.
fn asking(by: &SigningKey) -> Vec<u8> {
    let post = ("POST", "node", "/games/shop/buy?arg=1");
    let request = RequestHead::new(post, Vec::new(), Deadline::from_millis(9))
        .sign(b"", Chain::direct(by.verifying_key()), by)
        .unwrap();
    let app = "shop".parse().unwrap();
    let call = oleaph_web::proven(request, b"", ("games", &app), Face::Procedures).unwrap();
    Command::Call(call).encode().unwrap().payload().to_vec()
}

/// The chain of `by`'s key alone, as it encodes.
fn direct(by: &SigningKey) -> Vec<u8> {
    encoded(&Chain::direct(by.verifying_key()))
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
fn an_order_of_callers_heard_before_travels_by_their_numbers() {
    let alone = SignedIngress::sign(&key(1), &shard(), ingress(at(60), vec![1; 9]));
    let chain = alone.chain();
    let commands = [
        vec![2; 9],
        asking(&key(2)),
        asking(&key(3)),
        asking(&key(2)),
    ];
    let ingresses = commands.map(|command| ingress(at(60), command)).to_vec();
    let batch = SignedBatch::sign(&key(1), &shard(), ingresses).unwrap();
    let request = SignedIngress::sign(&key(1), &shard(), ingress(at(60), asking(&key(2))));
    // Which orders carry how many chains of the writer and of the user that
    // the callers get to know.
    for (order, users) in [
        (Order::Command(alone.clone()), 0),
        (Order::Batch(batch), 2),
        (Order::Command(request), 1),
    ] {
        let bytes = order.encode();
        let mut callers = Callers::default();
        assert_eq!(callers.abridged(&order, bytes.clone()), bytes, "not heard");
        // Five bytes for the tag and the count, and twelve for each number.
        callers.hear_user(&direct(&key(2)), at(0));
        let user = direct(&key(2)).len();
        let abridged = callers.abridged(&order, bytes.clone());
        if users > 0 {
            assert_eq!(abridged.len(), bytes.len() + 5 - users * (user - 12));
        } else {
            assert_eq!(abridged, bytes);
        }
        assert_eq!(callers.whole(&abridged).unwrap(), bytes, "users alone");
        callers.hear(&chain, at(0));
        let shorter = callers.abridged(&order, bytes.clone());
        let left = bytes.len() + 5 - (chain.len() - 12) - users * (user - 12);
        assert_eq!(shorter.len(), left);
        assert_eq!(callers.whole(&shorter).unwrap(), bytes);
        assert_eq!(callers.whole(&bytes).unwrap(), bytes, "whole already");
        assert_eq!(there_and_back(&callers), callers);
        assert_eq!(there_and_back(&callers).whole(&shorter).unwrap(), bytes);
        assert_eq!(Callers::default().whole(&shorter), Err(Unknown));
        assert!(Order::decode(&shorter).is_err(), "no order by itself");
    }
    // Grounds come before the chain: such an order travels whole.
    let mut callers = Callers::default();
    callers.hear(&chain, at(0));
    let grounded = Order::Grounded(alone, vec![1]);
    assert_eq!(
        callers.abridged(&grounded, grounded.encode()),
        grounded.encode()
    );
}

#[test]
fn a_batch_travels_by_number_only_if_its_last_ingress_expires_in_time() {
    let late = Time::ZERO.after(IDLE).after(Duration::from_nanos(1));
    let ingresses = vec![ingress(late, asking(&key(2))), ingress(at(1), vec![1])];
    let batch = SignedBatch::sign(&key(1), &shard(), ingresses).unwrap();
    let mut callers = Callers::default();
    callers.hear(&batch.chain(), at(0));
    callers.hear_user(&direct(&key(2)), at(0));
    let order = Order::Batch(batch);
    assert_eq!(callers.abridged(&order, order.encode()), order.encode());
}

#[test]
fn a_user_s_long_chain_is_not_kept() {
    let now = at(0);
    let spoken = |links: u64| {
        let delegated = (1..links).map(|by| {
            let next = Delegation::new(key(by + 1).verifying_key(), 9);
            SignedDelegation::sign(&key(by), next)
        });
        Chain::new(key(1).verifying_key(), delegated.collect())
    };
    let mut callers = Callers::default();
    let kept = [1, 2, 3].map(|links| {
        let chain = encoded(&spoken(links));
        callers.hear_user(&chain, now);
        let kept = callers.users.lasting(&chain, now).is_some();
        assert_eq!(kept, chain.len() <= USERS_LONGEST, "{}", chain.len());
        kept
    });
    assert_eq!(kept, [true, true, false], "a key that speaks for another");
    assert_eq!(callers.writers, super::Shelf::default(), "no writer's");
}

/// An abridged order of `rest`, with the chain of the number given at each
/// of `places`.
fn abridged(places: &[(u32, u64)], rest: &[u8]) -> Vec<u8> {
    let mut out = vec![ABRIDGED];
    out.extend(u32::try_from(places.len()).unwrap().to_le_bytes());
    for (at, number) in places {
        out.extend(at.to_le_bytes());
        out.extend(number.to_le_bytes());
    }
    out.extend(rest);
    out
}

/// Callers that know the writer and the user of [`WRITER`] and [`user`].
fn knowing() -> Callers {
    let mut callers = Callers::default();
    callers.hear(WRITER, at(0));
    callers.hear_user(&direct(&key(2)), at(0));
    callers
}

const WRITER: &[u8] = b"the writer's";

fn user() -> Vec<u8> {
    direct(&key(2))
}

#[test]
fn chains_go_back_where_they_were_and_nowhere_else() {
    let callers = knowing();
    let whole = |places: &[(u32, u64)], rest: &[u8]| {
        let short = abridged(places, rest);
        callers.whole(&short).map(Cow::into_owned)
    };
    let rest = [7; 200];
    let (user, apart) = (user(), u32::try_from(APART).unwrap());
    assert_eq!(whole(&[], &rest).unwrap(), rest);
    assert_eq!(
        whole(&[(1, 0), (1 + apart, 0)], &rest).unwrap(),
        [&[7], WRITER, &[7; APART], &user, &[7; 199 - APART]].concat()
    );
    assert_eq!(
        whole(&[(200, 0)], &rest).unwrap(),
        [&rest[..], &user].concat(),
        "at the end"
    );
    assert_eq!(whole(&[(201, 0)], &rest), Err(Unknown), "past the end");
    assert_eq!(whole(&[(0, 0)], &rest), Err(Unknown), "before the tag");
    assert_eq!(
        whole(&[(1, 0), (apart, 0)], &rest),
        Err(Unknown),
        "too near"
    );
    assert_eq!(whole(&[(100, 0), (1, 0)], &rest), Err(Unknown), "backwards");
    assert_eq!(whole(&[(1, 1)], &rest), Err(Unknown), "no such writer");
    assert_eq!(whole(&[(2, 1)], &rest), Err(Unknown), "no such user");
    let cut = abridged(&[(1, 0)], b"");
    for length in 1..cut.len() {
        assert_eq!(callers.whole(&cut[..length]), Err(Unknown), "{length}");
    }
    assert_eq!(callers.whole(&[]).unwrap().as_ref(), b"", "nothing");
}

#[test]
fn chains_nearer_than_they_may_be_stay() {
    let callers = knowing();
    let user = user();
    for (gap, places) in [(APART - 1, 1), (APART, 2)] {
        let whole = [&[7], WRITER, &vec![8; gap], &user, b"rest"].concat();
        let mut short = Abridging::new(&whole);
        short.leave_out(WRITER, Number::default());
        short.leave_out(b"not in it", Number::default());
        short.leave_out(&user, Number::default());
        assert_eq!(short.places.len(), places, "{gap}");
        assert_eq!(callers.whole(&short.finish().unwrap()).unwrap(), whole);
    }
    // The first may be anywhere.
    let whole = [&[7, 7], &user[..]].concat();
    let mut short = Abridging::new(&whole);
    short.leave_out(&user, Number::default());
    assert_eq!(callers.whole(&short.finish().unwrap()).unwrap(), whole);
    assert_eq!(Abridging::new(&whole).finish(), None, "nothing left out");
}
