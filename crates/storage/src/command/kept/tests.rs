use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::{Cohort, Share};
use oleaph_graph::EdgeIntents;
use proptest::prelude::*;

use super::Procedures;
use super::area::Installed;
use super::modules::Held;
use super::running::leaving::Leaving;
use super::shadow::Shadowing;
use super::usage::Usage;
use crate::Incoming;
use crate::across::Deadline;
use crate::command::app::{AppName, Resident};
use crate::command::body::{Access, Digest, Writing};
use crate::command::call::Call;
use crate::command::install::{
    Allowance, Bodies, Candidate, Config, Curb, Editions, Fuel, Heap, Install, Lineup, Listed,
    Pausing, ReadFuel, Reads, Revision, Searchable, Start,
};
use crate::command::outcall::mail::Mail;
use crate::command::outcall::message::{Delivery, MessageId, Took};
use crate::command::outcall::{Method, Outcall, OutcallId, Recipient, Request, Sent};
use crate::command::script::asked::Asked;
use crate::outcome::{Abort, Interpreted};
use crate::span::Prefix;
use crate::version::Version;

/// `outcalls`, asked for by a call of `app` whose first key is the first of
/// all.
fn sent_by(app: &str, outcalls: Vec<Outcall>) -> Vec<(Vec<u8>, Sent)> {
    let app: AppName = app.parse().unwrap();
    let sent = outcalls.into_iter();
    sent.map(|outcall| (Vec::new(), Sent::new(app.clone(), outcall)))
        .collect()
}

#[test]
fn an_area_knows_the_keys_that_the_members_look_at() {
    let area = Prefix::new(b"shop/");
    let own = |key: &[u8]| Installed::is_for_members(area.strip(key).unwrap());
    assert!(own(&Installed::publishers(&area)));
    assert!(own(&Installed::rollouts(&area)));
    assert!(!own(&Installed::key(&area)));
    assert!(!own(&Installed::made_of(&area)));
}

proptest! {
    #[test]
    fn procedures_round_trip(bodies in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..16), 0..4)) {
        let mut procedures = Procedures::default();
        for body in &bodies {
            procedures.keep(Digest::component(body), body);
        }
        let mut out = Vec::new();
        procedures.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Procedures::decode(&mut reader).unwrap(), procedures);
        prop_assert!(reader.finish().is_ok());
    }
}

#[test]
fn a_body_is_kept_once_under_its_digest() {
    let mut procedures = Procedures::default();
    procedures.keep(Digest::component(b"a"), b"a");
    procedures.keep(Digest::component(b"a"), b"other");
    assert_eq!(
        procedures.get(Digest::component(b"a")).as_deref(),
        Some(&b"a"[..])
    );
    assert_eq!(procedures.get(Digest::component(b"b")), None);
}

#[test]
fn a_body_whose_digest_is_not_its_own_does_not_decode() {
    let mut procedures = Procedures::default();
    procedures.keep(Digest::component(b"b"), b"a");
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Err(DecodeError::Invalid)
    );
}

#[test]
fn bodies_out_of_order_do_not_decode() {
    let mut out = 2_u32.to_le_bytes().to_vec();
    let (mut first, mut second) = (b"x".to_vec(), b"y".to_vec());
    if Digest::component(&first) < Digest::component(&second) {
        std::mem::swap(&mut first, &mut second);
    }
    for body in [&first, &second] {
        Digest::component(body).encode(&mut out);
        oleaph_codec::put_bytes(&mut out, body).unwrap();
    }
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Err(DecodeError::Invalid)
    );
}

#[test]
fn a_shard_keeps_an_apps_digest_and_not_its_body() {
    let body = b"the body of an app kept by its digest".to_vec();
    let mut procedures = Procedures::default();
    procedures.install(Install::App {
        app: "shop".parse().unwrap(),
        body: body.clone(),
    });
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert!(
        !out.windows(body.len()).any(|window| window == body),
        "its body lies among the process's modules"
    );
    assert_eq!(Procedures::decode(&mut Reader::new(&out)), Ok(procedures));
}

/// The lineup after `changes` changes: the apps that run the version of a
/// body, and those left as they are.
fn lineup(changes: u64, apps: &[(&str, Option<&[u8]>)]) -> Install {
    let listed = |body: Option<&[u8]>| {
        body.map_or(Listed::Awaited, |body| {
            Listed::Recorded(Editions::new(Digest::component(body)))
        })
    };
    let apps = apps
        .iter()
        .map(|&(name, body)| (name.parse().unwrap(), listed(body)));
    Install::Versions(Lineup::new(Revision::new(changes), apps.collect()))
}

/// The apps of `procedures`, each with the version it runs.
fn running(procedures: &Procedures) -> Vec<(&str, Digest)> {
    procedures
        .apps()
        .map(|(app, editions)| (app.as_str(), editions.live()))
        .collect()
}

#[test]
fn an_app_of_a_later_record_stays_when_an_earlier_one_comes() {
    let of = |body: &[u8]| Editions::new(Digest::component(body));
    let shop: AppName = "shop".parse().unwrap();
    let cart: AppName = "cart".parse().unwrap();
    let newer = of(b"two").writes(Writing::FIRST.stamped());
    let mut procedures = Procedures::default();
    let part = BTreeMap::from([
        (cart.clone(), Listed::Awaited),
        (shop.clone(), Listed::Recorded(newer.clone())),
    ]);
    procedures.install(Install::Versions(Lineup::new(Revision::new(2), part)));
    assert_eq!(procedures.revision(), Revision::new(0), "cart is behind");
    let late = Install::Setup {
        revision: Revision::new(1),
        app: shop.clone(),
        editions: of(b"one"),
    };
    assert!(!procedures.meets(&late));
    let before = [cart, shop.clone()].map(|app| (app, Listed::Recorded(of(b"one"))));
    let before = Lineup::new(Revision::new(1), before.into());
    procedures.install(Install::Versions(before));
    let kept = procedures.apps().find(|(app, _)| **app == shop);
    assert_eq!(kept.map(|(_, editions)| editions), Some(&newer));
}

#[test]
fn a_lineup_replaces_every_app_and_what_one_gone_was_granted() {
    let [one, two, cart] = [b"one".as_slice(), b"two", b"cart"];
    let mut procedures = Procedures::default();
    procedures.install(lineup(1, &[("cart", Some(cart)), ("shop", Some(one))]));
    for app in ["cart", "shop"] {
        procedures.install(Install::Grants {
            app: app.parse().unwrap(),
            grants: "read:users/".parse().unwrap(),
        });
    }
    procedures.install(lineup(3, &[("mail", Some(cart)), ("shop", Some(two))]));
    assert_eq!(
        running(&procedures),
        [
            ("mail", Digest::component(cart)),
            ("shop", Digest::component(two))
        ]
    );
    assert_eq!(procedures.revision(), Revision::new(3));
    let granted: Vec<&str> = procedures.grants().map(|(app, _)| app.as_str()).collect();
    assert_eq!(granted, ["shop"], "one that stays keeps its grants");
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(Procedures::decode(&mut Reader::new(&out)), Ok(procedures));
}

#[test]
fn a_shard_holds_the_bodies_of_every_version_of_its_apps_alone() {
    let shop: AppName = "shop".parse().unwrap();
    let holds = |procedures: &Procedures, bodies: &[&[u8]]| {
        procedures.held == Held::of(bodies.iter().map(|body| Digest::component(body)))
    };
    let mut procedures = Procedures::default();
    let app = |body: &[u8]| Install::App {
        app: shop.clone(),
        body: body.to_vec(),
    };
    procedures.install(app(b"first"));
    procedures.install(app(b"second"));
    assert!(holds(&procedures, &[b"second", b"first"]));
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    let read = Procedures::decode(&mut Reader::new(&out)).unwrap();
    assert!(holds(&read, &[b"second", b"first"]), "read back");
    procedures.install(Install::Removal(shop.clone()));
    assert!(holds(&procedures, &[]));
    procedures.install(lineup(1, &[("shop", Some(b"third"))]));
    assert!(holds(&procedures, &[b"third"]));

    let setup = Install::Setup {
        revision: Revision::new(1),
        app: shop.clone(),
        editions: Editions::new(Digest::component(b"fourth")).at(Start::Starting(1)),
    };
    let (begun, _call) = procedures.begin(shop, setup);
    assert!(holds(&procedures, &[b"fourth"]), "for its setup");
    procedures.settle(begun, Some(&Abort::Unstarted(Vec::new())));
    assert!(holds(&procedures, &[b"third"]), "as it was before");
}

#[test]
fn a_lineup_of_an_earlier_revision_changes_nothing() {
    let [old, new] = [b"old".as_slice(), b"new"];
    let mut procedures = Procedures::default();
    procedures.install(lineup(4, &[("shop", Some(new))]));
    let now = procedures.clone();
    procedures.install(lineup(3, &[("shop", Some(old))]));
    assert_eq!(procedures, now);
}

#[test]
fn an_app_that_went_alone_comes_back_with_the_lineup_it_was_in() {
    let mut procedures = Procedures::default();
    let whole = lineup(4, &[("shop", Some(b"new".as_slice()))]);
    procedures.install(whole.clone());
    let before = procedures.clone();
    procedures.install(Install::Erasure("shop".parse().unwrap()));
    assert_eq!(running(&procedures), []);
    assert_eq!(procedures.revision(), Revision::new(4));
    procedures.install(whole);
    assert_eq!(procedures, before);
}

#[test]
fn a_shard_is_at_a_revision_once_it_took_every_app_of_it() {
    let [old, new, cart] = [b"old".as_slice(), b"new", b"cart"];
    let mut procedures = Procedures::default();
    procedures.install(lineup(1, &[("shop", Some(old))]));
    let part = [("cart", Some(cart)), ("mail", None), ("shop", None)];
    procedures.install(lineup(2, &part));
    assert_eq!(
        running(&procedures),
        [
            ("cart", Digest::component(cart)),
            ("shop", Digest::component(old))
        ]
    );
    assert_eq!(procedures.revision(), Revision::new(1), "shop is behind");
    procedures.install(lineup(2, &[("cart", Some(cart)), ("shop", Some(new))]));
    assert_eq!(procedures.revision(), Revision::new(2));
    let half = procedures.split_off(b"m", Usage::default());
    assert_eq!(half.revision(), Revision::new(2), "as both halves are");
}

#[test]
fn apps_out_of_order_do_not_decode() {
    let mut procedures = Procedures::default();
    for app in ["b", "a"] {
        procedures.install(Install::App {
            app: app.parse().unwrap(),
            body: b"x".to_vec(),
        });
    }
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    let decoded = Procedures::decode(&mut Reader::new(&out)).unwrap();
    assert_eq!(decoded, procedures, "kept in order");
    let named = |name: u8| {
        out.windows(5)
            .position(|window| window == [1, 0, 0, 0, name])
            .unwrap()
    };
    let (first, second) = (named(b'a'), named(b'b'));
    let mut swapped = out.clone();
    swapped[first + 4] = b'b';
    swapped[second + 4] = b'a';
    assert_eq!(
        Procedures::decode(&mut Reader::new(&swapped)),
        Err(DecodeError::Invalid)
    );
    let mut twice = out.clone();
    twice[second + 4] = b'a';
    assert_eq!(
        Procedures::decode(&mut Reader::new(&twice)),
        Err(DecodeError::Invalid),
        "one app twice"
    );
}

#[test]
fn a_shard_is_searchable_as_installed_last() {
    let mut procedures = Procedures::default();
    assert_eq!(procedures.searchable(), Searchable::Not);
    procedures.install(Install::Searchable(Searchable::Text));
    assert_eq!(procedures.searchable(), Searchable::Text);
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    let mut reader = Reader::new(&out);
    assert_eq!(Procedures::decode(&mut reader), Ok(procedures.clone()));
    assert!(reader.finish().is_ok());
    procedures.install(Install::Searchable(Searchable::Not));
    assert_eq!(procedures.searchable(), Searchable::Not);
}

#[test]
fn a_shard_allows_what_was_installed_last() {
    let mut procedures = Procedures::default();
    assert_eq!(procedures.allowance(), Allowance::DEFAULT);
    procedures.install(Install::Fuel(Fuel::new(7)));
    procedures.install(Install::ReadFuel(ReadFuel::MOST));
    let heap = Heap::new(9).unwrap();
    procedures.install(Install::Heap(heap));
    procedures.install(Install::Bodies(Bodies::MOST));
    let allowance = Allowance::new(Fuel::new(7), ReadFuel::MOST, heap, Bodies::MOST);
    assert_eq!(procedures.allowance(), allowance);
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    let mut reader = Reader::new(&out);
    assert_eq!(Procedures::decode(&mut reader), Ok(procedures.clone()));
    assert!(reader.finish().is_ok());
    let call = Call::procedure(
        Digest::component(b"x"),
        b"p".to_vec(),
        Vec::new(),
        Vec::new(),
    );
    let kept = procedures.resolve(&call, Deadline::from_millis(0)).unwrap();
    assert_eq!((kept.allowance(), kept.body()), (allowance, None));
}

#[test]
fn messages_taken_split_with_the_keys_of_their_calls() {
    let mut low = Procedures::default();
    let delivery = |id: u8| Delivery::new(MessageId::new([id; 20]), Deadline::from_millis(9));
    let reply = Interpreted::Replied(b"ok".to_vec());
    for (id, home) in [(1, b"a"), (2, b"z")] {
        let took = Took::new(delivery(id), home.to_vec(), reply.clone());
        low.received.took(took, (Version::new(3), Deadline::ZERO));
    }
    let high = low.split_off(b"m", Usage::default());
    let taken = Some((Version::new(3), reply));
    let recalled = |half: &Procedures| [1, 2].map(|id| half.received.recall(delivery(id)));
    assert_eq!(recalled(&low), [taken.clone(), None], "below the split");
    assert_eq!(recalled(&high), [None, taken], "from it on");
}

#[test]
fn what_is_to_be_tried_stays_where_it_was_answered() {
    let mut low = Procedures::default();
    let two = Candidate::new(Digest::component(b"two"), Cohort::new(3, Share::NOBODY));
    let shop: AppName = "shop".parse().unwrap();
    let call = Call::app(shop.clone(), Vec::new(), Vec::new(), Vec::new());
    let asked = Shadowing::new(two, &call, Deadline::from_millis(5_000));
    low.shadows.offer(Resident::new(None, &shop), asked);
    let high = low.split_off(b"m", Usage::default());
    assert!(high.shadowing().is_none(), "it has other keys");
    assert!(low.shadowing().is_some());
}

#[test]
fn an_outbox_keeps_each_outcall_until_answered_and_splits_by_its_handler() {
    let mut procedures = Procedures::default();
    let asked = |prefix: &[u8]| {
        Outcall::to(
            Recipient::Web(Request::new(Method::Get, "https://x", 1)),
            b"h",
        )
        .with_prefixes(vec![prefix.to_vec()])
    };
    procedures.outbox.put(
        (Version::new(3), Deadline::ZERO),
        sent_by("shop", vec![asked(b"a"), asked(b"m")]),
    );
    procedures.outbox.put(
        (Version::new(4), Deadline::ZERO),
        sent_by(
            "cart",
            vec![Outcall::to(
                Recipient::Web(Request::new(Method::Get, "", 1)),
                b"h",
            )],
        ),
    );
    let ids: Vec<OutcallId> = procedures.outbox().map(|(id, _)| id).collect();
    let (first, second, third) = (
        OutcallId::new(Version::new(3), 0),
        OutcallId::new(Version::new(3), 1),
        OutcallId::new(Version::new(4), 0),
    );
    assert_eq!(ids, [first, second, third]);
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Ok(procedures.clone())
    );
    let mut low = procedures.clone();
    let high = low.split_off(b"app/shop/m", Usage::default());
    let awaited = |half: &Procedures| half.outbox().map(|(id, _)| id).collect::<Vec<_>>();
    assert_eq!(
        awaited(&low),
        [first, third],
        "below the split, or the area of an app below it"
    );
    assert_eq!(awaited(&high), [second]);
    let sent = Sent::new("shop".parse().unwrap(), asked(b"m"));
    let now = Deadline::ZERO;
    let mut joined = low;
    joined.join(high, Version::new(9));
    let came = OutcallId::new(Version::new(9), 0);
    assert_eq!(awaited(&joined), [first, third, came], "as of when it came");
    assert_eq!(joined.awaiting(came, now), Ok(&sent));
    assert_eq!(procedures.awaiting(second, now), Ok(&sent));
    procedures.forget(second);
    assert_eq!(
        procedures.awaiting(second, now),
        Err(Abort::Unawaited),
        "once"
    );
    let mut one = Procedures::default();
    one.outbox.put(
        (Version::new(1), Deadline::ZERO),
        sent_by("shop", vec![asked(b"a")]),
    );
    let mut bytes = Vec::new();
    one.encode(&mut bytes).unwrap();
    let mut none = Vec::new();
    Procedures::default().encode(&mut none).unwrap();
    // The count of the outbox is where the two part, and its entry is all
    // that one is longer by.
    let head = bytes
        .iter()
        .zip(&none)
        .position(|(with, without)| with != without)
        .unwrap();
    let (head, outbox) = bytes.split_at(head);
    let (entry, rest) = outbox[4..].split_at(bytes.len() - none.len());
    let listed = |entries: &[&[u8]]| {
        let count = u32::try_from(entries.len()).unwrap().to_le_bytes();
        [head, &count, &entries.concat(), rest].concat()
    };
    assert_eq!(listed(&[entry]), bytes);
    let twice = listed(&[entry, entry]);
    assert_eq!(
        Procedures::decode(&mut Reader::new(&twice)),
        Err(DecodeError::Invalid),
        "an id twice"
    );
}

#[test]
fn grants_decode_once_each_in_order_and_never_empty() {
    let granting = |grants: &str| Install::Grants {
        app: "shop".parse().unwrap(),
        grants: grants.parse().unwrap(),
    };
    let mut procedures = Procedures::default();
    procedures.install(granting("read:users/"));
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Ok(procedures.clone())
    );
    let entry = |install: Install| {
        let mut entry = Vec::new();
        install.encode(&mut entry).unwrap();
        entry
    };
    let granted = entry(granting("read:users/"));
    // The grants, then no messages taken, no daemon heard of, nothing spent,
    // none curbed, none paused, none configured, none rewritten and none that
    // chose how it is read.
    let head = out.len() - 4 - granted.len() - 32;
    let with = |entries: &[Vec<u8>]| {
        let count = u32::try_from(entries.len()).unwrap().to_le_bytes();
        [&out[..head], &count, &entries.concat(), &[0; 32]].concat()
    };
    let read = |bytes: Vec<u8>| Procedures::decode(&mut Reader::new(&bytes));
    let cart = entry(Install::Grants {
        app: "cart".parse().unwrap(),
        grants: "read:a".parse().unwrap(),
    });
    assert!(
        read(with(&[cart.clone(), granted.clone()])).is_ok(),
        "in order"
    );
    assert_eq!(
        read(with(&[granted.clone(), cart])),
        Err(DecodeError::Invalid),
        "out of order"
    );
    assert_eq!(
        read(with(&[granted.clone(), granted])),
        Err(DecodeError::Invalid),
        "one app twice"
    );
    assert_eq!(
        read(with(&[entry(granting(""))])),
        Err(DecodeError::Invalid),
        "granted nothing"
    );
    assert_eq!(
        read(with(&[entry(Install::Removal("shop".parse().unwrap()))])),
        Err(DecodeError::Invalid),
        "not a grant"
    );
}

#[test]
fn a_timer_stays_in_the_outbox_until_it_is_due() {
    let mut procedures = Procedures::default();
    procedures.outbox.put(
        (Version::new(2), Deadline::ZERO),
        sent_by(
            "shop",
            vec![Outcall::to(
                Recipient::Later(Deadline::from_millis(50)),
                b"rang",
            )],
        ),
    );
    let id = OutcallId::new(Version::new(2), 0);
    assert_eq!(
        procedures.awaiting(id, Deadline::from_millis(49)),
        Err(Abort::Early)
    );
    let fired = procedures.awaiting(id, Deadline::from_millis(50)).unwrap();
    assert_eq!(
        fired.outcall().due(),
        Some(Deadline::from_millis(50)),
        "due then"
    );
    assert_eq!(procedures.outbox().count(), 1, "until its handler ran");
    procedures.forget(id);
    assert_eq!(procedures.outbox().count(), 0);
}

#[test]
fn curbs_decode_once_each_in_order_and_never_free() {
    let curbing = |app: &str, curb: Curb| Install::Curb {
        app: app.parse().unwrap(),
        curb,
    };
    let mut procedures = Procedures::default();
    procedures.install(curbing("shop", Curb::Full));
    procedures.install(curbing("cart", Curb::Exhausted));
    procedures.install(curbing("cart", Curb::Free));
    assert_eq!(
        procedures.curbs().collect::<Vec<_>>(),
        [(&"shop".parse().unwrap(), Curb::Full)],
        "freed"
    );
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Ok(procedures.clone())
    );
    let entry = |install: Install| {
        let mut entry = Vec::new();
        install.encode(&mut entry).unwrap();
        entry
    };
    let full = entry(curbing("shop", Curb::Full));
    // The curbs, then no app paused, none configured, none rewritten and none
    // that chose how it is read.
    let head = out.len() - 4 - full.len() - 16;
    let with = |entries: &[Vec<u8>]| {
        let count = u32::try_from(entries.len()).unwrap().to_le_bytes();
        [&out[..head], &count, &entries.concat(), &[0; 16]].concat()
    };
    let read = |bytes: Vec<u8>| Procedures::decode(&mut Reader::new(&bytes));
    let cart = entry(curbing("cart", Curb::Exhausted));
    assert!(
        read(with(&[cart.clone(), full.clone()])).is_ok(),
        "in order"
    );
    assert_eq!(
        read(with(&[full.clone(), cart])),
        Err(DecodeError::Invalid),
        "out of order"
    );
    assert_eq!(
        read(with(&[full.clone(), full])),
        Err(DecodeError::Invalid),
        "one app twice"
    );
    assert_eq!(
        read(with(&[entry(curbing("shop", Curb::Free))])),
        Err(DecodeError::Invalid),
        "curbed by nothing"
    );
    assert_eq!(
        read(with(&[entry(Install::Removal("shop".parse().unwrap()))])),
        Err(DecodeError::Invalid),
        "not a curb"
    );
    procedures.install(Install::Removal("shop".parse().unwrap()));
    assert_eq!(procedures.curbs().count(), 0, "gone with the app");
}

#[test]
fn how_an_app_is_read_stays_with_the_shard_until_the_app_goes() {
    let shop: AppName = "shop".parse().unwrap();
    let mut procedures = Procedures::default();
    let before = procedures.fingerprint().unwrap();
    procedures.install(Install::Reads {
        app: shop.clone(),
        reads: Reads::OneNode,
    });
    assert_eq!(procedures.reads(&shop), Reads::OneNode);
    assert_ne!(
        procedures.fingerprint().unwrap(),
        before,
        "every shard of a space is to have it alike"
    );
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    let read = Procedures::decode(&mut Reader::new(&out)).unwrap();
    assert_eq!(read, procedures);
    let half = procedures.split_off(b"m", Usage::default());
    assert_eq!(half.reads(&shop), Reads::OneNode, "on both halves");
    procedures.install(Install::Removal(shop.clone()));
    assert_eq!(procedures.reads(&shop), Reads::Agreed, "gone with the app");
}

#[test]
fn an_app_writes_no_entry_that_charges_another() {
    use crate::command::kept::usage::charge::Charge;
    use crate::command::txn::WriteBatch;
    let shop: AppName = "shop".parse().unwrap();
    let body = b"an app that writes objects".to_vec();
    let mut procedures = Procedures::default();
    procedures.install(Install::App {
        app: shop.clone(),
        body: body.clone(),
    });
    procedures.install(Install::Grants {
        app: shop.clone(),
        grants: "write:objects/".parse().unwrap(),
    });
    let entry = |app: &str| {
        let mut value = Vec::new();
        Charge::new(app.parse().unwrap(), 3).encode(&mut value);
        WriteBatch::new().put(b"objects/b/k/a".to_vec(), value)
    };
    let digest = Digest::component(&body);
    assert_eq!(
        procedures.written_by(
            &shop,
            digest.into(),
            (&entry("shop"), &EdgeIntents::default())
        ),
        Ok(())
    );
    assert_eq!(
        procedures.written_by(
            &shop,
            digest.into(),
            (&entry("cart"), &EdgeIntents::default())
        ),
        Err(Abort::Ungranted),
        "another app's charge"
    );
    let deleted = WriteBatch::new().delete(b"objects/b/k/a".to_vec());
    assert_eq!(
        procedures.written_by(&shop, digest.into(), (&deleted, &EdgeIntents::default())),
        Ok(())
    );
}

#[test]
fn an_app_that_is_not_set_up_writes_nothing() {
    use crate::command::txn::WriteBatch;
    let shop: AppName = "shop".parse().unwrap();
    let digest = Digest::component(b"an app with a setup");
    let written = |start: Start| {
        let mut procedures = Procedures::default();
        procedures.install(Install::Setup {
            revision: Revision::default(),
            app: shop.clone(),
            editions: Editions::new(digest).at(start),
        });
        let batch = WriteBatch::new().put(shop.area(), "v");
        procedures.written_by(&shop, digest.into(), (&batch, &EdgeIntents::default()))
    };
    assert_eq!(written(Start::Starting(1)), Err(Abort::Starting));
    assert_eq!(written(Start::Running), Ok(()));
}

#[test]
fn an_app_writes_beside_the_graph_as_far_as_it_writes_the_graph() {
    use crate::command::txn::WriteBatch;
    let shop: AppName = "shop".parse().unwrap();
    let body = b"an app that writes GQL".to_vec();
    let mut procedures = Procedures::default();
    procedures.install(Install::App {
        app: shop.clone(),
        body: body.clone(),
    });
    let digest = Digest::component(&body);
    let mut writes = |grants: &str, key: Vec<u8>| {
        procedures.install(Install::Grants {
            app: shop.clone(),
            grants: grants.parse().unwrap(),
        });
        let batch = WriteBatch::new().put(key, "v");
        procedures.written_by(&shop, digest.into(), (&batch, &EdgeIntents::default()))
    };
    assert_eq!(writes("write-graph", crate::group::catalog()), Ok(()));
    for (grants, key) in [
        ("read-graph", crate::group::catalog()),
        ("write:objects/", crate::group::catalog()),
        ("write-graph", b"objects/b".to_vec()),
    ] {
        let written = writes(grants, key);
        assert_eq!(written, Err(Abort::Ungranted), "{grants}");
    }
}

#[test]
fn a_shard_takes_no_part_that_leaves_more_mails_than_there_is_room_for() {
    let procedures = Procedures::default();
    let asks = |bytes: usize| {
        let request = Request::new(Method::Post, "", 1).with_body(vec![b'x'; bytes]);
        let mail = Mail::new("bot".parse().unwrap(), request);
        let mut asked = Asked::nothing();
        asked.call_out(Outcall::to(Recipient::Daemon(mail), b""));
        let call = Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new());
        Leaving::of(&call, &Interpreted::Replied(Vec::new()), asked)
    };
    assert_eq!(procedures.holds(&asks(1)), Ok(()));
    let over = asks((64 << 20) + 1);
    assert_eq!(procedures.holds(&over), Err(Abort::Overposted));
}

#[test]
fn configs_decode_once_each_in_order_and_never_empty() {
    let telling = |app: &str, config: &[u8]| Install::Config {
        app: app.parse().unwrap(),
        config: Config::new(config).unwrap(),
    };
    let mut procedures = Procedures::default();
    procedures.install(telling("shop", b"{}"));
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Ok(procedures.clone())
    );
    let entry = |install: Install| {
        let mut entry = Vec::new();
        install.encode(&mut entry).unwrap();
        entry
    };
    let shop = entry(telling("shop", b"{}"));
    // The configs, then no app rewritten and none that chose how it is read.
    let head = out.len() - 4 - shop.len() - 8;
    let read = |entries: &[&[u8]]| {
        let count = u32::try_from(entries.len()).unwrap().to_le_bytes();
        let bytes = [&out[..head], &count, &entries.concat(), &[0; 8]].concat();
        Procedures::decode(&mut Reader::new(&bytes))
    };
    let cart = entry(telling("cart", b"1"));
    let empty = entry(telling("cart", b""));
    assert!(read(&[&cart, &shop]).is_ok(), "in order");
    for (entries, what) in [
        ([&shop, &cart], "out of order"),
        ([&shop, &shop], "twice"),
        ([&empty, &shop], "says nothing"),
    ] {
        let entries = entries.map(Vec::as_slice);
        assert_eq!(read(&entries), Err(DecodeError::Invalid), "{what}");
    }
}

#[test]
fn the_apps_of_a_shard_and_of_an_area_answer_their_own_calls_alone() {
    let app = || "shop".parse::<AppName>().unwrap();
    let mut procedures = Procedures::default();
    procedures.install(Install::App {
        app: app(),
        body: b"a".to_vec(),
    });
    let call = Call::app(app(), Vec::new(), Vec::new(), Vec::new());
    let within = call.clone().within(Prefix::new("a/"));
    assert!(procedures.resolve(&call, Deadline::from_millis(0)).is_ok());
    assert_eq!(
        procedures.resolve(&within, Deadline::from_millis(0)).err(),
        Some(Abort::Uninstalled)
    );
}

//= docs/apps.md#pause-an-app
//# What the app does by itself goes on:** its timers, what it called out for,
//# and what other apps ask of it.
#[test]
fn what_is_paused_is_not_done_for_those_who_ask_until_then() {
    let shop = || "shop".parse::<AppName>().unwrap();
    let at = Deadline::from_millis;
    let mut procedures = Procedures::default();
    let install = Install::App {
        app: shop(),
        body: b"a".to_vec(),
    };
    procedures.install(install);
    let pausing = |change: &str| Install::Pause {
        app: shop(),
        pausing: change.parse::<Pausing>().unwrap(),
    };
    procedures.install(pausing("paused:POST+/buy@100"));
    let buys = || Call::app(shop(), b"buy".to_vec(), Vec::new(), Vec::new());
    let why = |held: &Procedures, call: &Call, now: u64| {
        let resolved = held.resolve(call, at(now));
        resolved.err()
    };
    let paused = Some(Abort::Paused(at(100)));
    assert_eq!(why(&procedures, &buys(), 99), paused);
    assert_eq!(why(&procedures, &buys(), 100), None, "over");
    let looks = buys().with_access(Access::Read);
    assert_eq!(why(&procedures, &looks, 0), None, "it only reads");
    let web = |method: Method, target: &str| {
        let incoming = Incoming::new(method, target, Vec::new(), Vec::new());
        Call::web(shop(), &incoming).unwrap()
    };
    assert_eq!(why(&procedures, &web(Method::Post, "/buy?n=1"), 0), paused);
    assert_eq!(why(&procedures, &web(Method::Get, "/buy"), 0), None);

    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    let read = Procedures::decode(&mut Reader::new(&out));
    assert_eq!(read, Ok(procedures.clone()));

    procedures.install(pausing("paused:/*@200"));
    let all = Some(Abort::Paused(at(200)));
    assert_eq!(why(&procedures, &looks, 0), all);
    let [by_shard, setup] = [
        buys().delivering(Delivery::new(MessageId::new([1; 20]), at(9))),
        Call::setup(shop(), &Config::default()),
    ];
    assert_eq!(why(&procedures, &by_shard, 0), None, "another app asks");
    assert_eq!(why(&procedures, &setup, 0), None);
    procedures.install(pausing("unpaused:/*"));
    assert_eq!(why(&procedures, &looks, 0), None);
    assert_eq!(procedures.pauses_of(&shop()).to_string(), "POST+/buy@100");
    let kept: Vec<_> = procedures.pauses().collect();
    assert_eq!(kept, [(&shop(), &"POST+/buy@100".parse().unwrap())]);
    procedures.install(pausing("pauses:none"));
    assert_eq!(procedures.pauses().count(), 0);
    procedures.install(pausing("paused:/*@200"));
    procedures.install(Install::Removal(shop()));
    assert_eq!(procedures.pauses().count(), 0, "gone with the app");
}
