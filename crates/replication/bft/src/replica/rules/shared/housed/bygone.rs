//! Tests of spaces that are brought back as they were.

use std::sync::Arc;

use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Install, Installed, Packed, Span, Window, WriteBatch};

use super::{
    Bygone, Errand, Ledger, Move, NUMBER, Prices, Quota, Residence, SECOND, SHOP, Shared, Tenancy,
    Till, awaited, bytes, called, holding, in_all, install, kept_by, leaving_by, me, proof, ran,
    says, shown, tenancy, told, within,
};
use crate::committee::Vouchers;
use crate::dag::Recollection;
use crate::replica::rules::fixture::peer;

const BODY: &[u8] = b"the app as it was";
const PAST: u64 = 3;

fn rules() -> Shared {
    Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0))
}

/// Shard 3, which has had the shop since it noted `a`, in second 100.
fn past() -> Ledger {
    let opened = Residence::opened(Tenancy::new([me()]));
    let batch = opened.put(SHOP, WriteBatch::new()).unwrap();
    let batch = batch.put(SHOP.fence(), Vec::new());
    let mut past = holding(PAST, rules(), batch);
    let commands = vec![install(SHOP, BODY), called(SHOP, "note", "a")];
    assert_eq!(told(&ran(&mut past, 100, commands)), [None, None]);
    past
}

/// Shard 2, which has the shop now, and asks shard 1 to bring it back as it was
/// on shard 3 in second 130.
fn giver() -> Ledger {
    let from = Move::new(NUMBER, ShardId::new(2));
    let at = Deadline::from_nanos(130 * SECOND);
    let bygone = Bygone::new(ShardId::new(PAST), at, [peer(PAST).name()].into());
    leaving_by(&Errand::Recall(SHOP, from, bygone))
}

/// Shard 1, which began to.
fn taker(giver: &Ledger) -> Ledger {
    let mut taker = holding(1, rules(), WriteBatch::new());
    let errand = Span::only(&Errand::key(ShardId::new(1), 0));
    assert_eq!(
        shown(&mut taker, (Vec::new(), proof(giver, 2, &errand.into()))),
        ""
    );
    taker
}

/// What `taker` asks of the past.
fn wanted(taker: &Ledger) -> Window {
    let awaited = awaited(taker).unwrap();
    awaited.recalled(SHOP).unwrap().2
}

/// Why `taker` does not begin with what `past`, as shard `id`, shows by the word
/// of `vouchers`, and with what it came to by second `later`.
fn begun(taker: &mut Ledger, (past, id, later): (&Ledger, u64, u64), vouchers: Vouchers) -> String {
    let mut since = past.clone();
    let _none = ran(&mut since, later, Vec::new());
    let any = Span::only(&SHOP.record()).into();
    let signed = proof(&since, id, &any).proofs()[0].clone();
    let past = Recollection::new(past.clone(), Vec::new(), (signed, vouchers));
    let (testimony, grounds) = past.begin(SHOP).unwrap();
    shown(taker, (testimony.to_bytes().unwrap(), grounds.unwrap()))
}

/// Why `taker` does not take the next of what `past` held.
fn further(taker: &mut Ledger, past: &Ledger) -> String {
    let window = wanted(taker);
    // Whose word it comes with is no matter.
    shown(taker, (SHOP.landing(), proof(past, 9, &window)))
}

/// Why `taker` does not take the body of the app that `past` proves.
fn part(taker: &mut Ledger, past: &Ledger) -> String {
    let command = within(SHOP, Install::Part(Packed::plain(BODY)));
    let payload = command.encode().unwrap().payload().to_vec();
    let key = Span::only(&Installed::made_of(&SHOP.prefix()));
    shown(taker, (payload, proof(past, 9, &key.into())))
}

/// Why `ledger` does not take what `other`, shard `id`, says of the shop.
fn told_of(ledger: &mut Ledger, other: &Ledger, id: u64) -> String {
    let record = Span::only(&SHOP.record()).into();
    shown(ledger, (SHOP.landing(), proof(other, id, &record)))
}

#[test]
fn a_space_is_brought_back_only_from_the_moment_and_shard_asked_for() {
    let (mut past, giver) = (past(), giver());
    let mut taker = taker(&giver);
    let before = past.clone();
    let noted = vec![called(SHOP, "note", "b")];
    assert_eq!(told(&ran(&mut past, 131, noted)), [None]);
    let here = awaited(&taker).unwrap();
    let (from, state, _) = here.recalled(SHOP).unwrap();
    assert_eq!((from.shard(), state), (ShardId::new(PAST), None));
    assert_eq!(here.chunk(SHOP), None, "nothing of its giver");
    assert!(!here.is_copied(SHOP));

    says(&further(&mut taker, &before), "no proof shows more");
    for (held, (id, later), word) in [
        (&past, (PAST, 132), peer(PAST)),   // after the moment
        (&before, (PAST, 129), peer(PAST)), // it may have changed since
        (&before, (PAST, 130), peer(1)),    // another's word
        (&before, (1, 130), peer(PAST)),    // not theirs
        (&giver, (PAST, 130), peer(PAST)),  // of another shard
        (&before, (1, 130), peer(1)),       // nobody asked for theirs
    ] {
        says(
            &begun(&mut taker, (held, id, later), word),
            "no proof shows t7 as it was",
        );
    }
    says(&part(&mut taker, &before), "no proof shows it is of t7");
    assert_eq!(begun(&mut taker, (&before, PAST, 140), peer(PAST)), "");
    let known = awaited(&taker).unwrap().recalled(SHOP).unwrap().1;
    assert_eq!(known.unwrap(), before.attested());
    says(
        &begun(&mut taker, (&before, PAST, 140), peer(PAST)),
        "found already",
    );
}

#[test]
fn a_space_comes_back_as_it_was_to_those_it_is_of_now() {
    let (mut past, mut giver) = (past(), giver());
    let prices = Prices::new(1, 1 << 30, 1);
    let mut taker = taker(&giver).ruled(Arc::new(rules().paid_at(Till::new(me(), prices))));
    let before = past.clone();
    let later = vec![called(SHOP, "note", "b")];
    assert_eq!(told(&ran(&mut past, 131, later)), [None]);
    assert_eq!(begun(&mut taker, (&before, PAST, 140), peer(PAST)), "");

    says(&further(&mut taker, &past), "no proof shows more");
    says(&further(&mut taker, &before), "no part");
    says(&part(&mut taker, &past), "no proof shows it is of t7");
    assert_eq!(part(&mut taker, &before), "");
    assert_eq!(further(&mut taker, &before), "");
    let near = awaited(&taker).unwrap();
    assert!(near.is_copied(SHOP) && near.recalled(SHOP).is_none());
    assert_eq!(near.chunk(SHOP), Some(Span::only(&SHOP.record()).into()));
    says(
        &told_of(&mut taker, &giver, 2),
        "no proof shows that s2 let t7 go",
    );

    assert_eq!(told_of(&mut giver, &taker, 1), "", "it lets go");
    assert_eq!(told_of(&mut taker, &giver, 2), "");
    assert_eq!(awaited(&taker), None, "it is there");
    for key in [b"said".as_slice(), b"count"] {
        let held = kept_by(&taker, SHOP, key);
        assert!(held.is_some());
        assert_eq!(held, kept_by(&before, SHOP, key));
    }
    assert_ne!(
        kept_by(&past, SHOP, b"said"),
        kept_by(&taker, SHOP, b"said")
    );
    assert_eq!(bytes(&taker, SHOP), bytes(&before, SHOP));
    assert_eq!(in_all(&taker), bytes(&taker, SHOP));
    let trace = tenancy(&taker, SHOP).trace().lately(0).collect::<Vec<_>>();
    assert_eq!(trace, [ShardId::new(2)], "where it was until now");
}
