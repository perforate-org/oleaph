use crate::order::Legend;
use oleaph_levels::Level;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;

use oleaph_crypto::{Broken, Chain, Delegation, Principal, SignedDelegation, SigningKey, Trust};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Call, Command, Deadline, Face, Forged, RequestHead, SpaceId, WriteBatch};
use oleaph_web::Unproven;

use super::{Asked, Docket, Gist, Illegible, Signed};
use crate::fixture::{caller, ingress, kept, key, shard, vouchers, whom};
use crate::order::callers::Callers;
use crate::order::{Forgery, Ingress, Nonce, Order, SignedBatch, SignedIngress};
use crate::view::Time;

const KEYS: Trust = Trust::keys_only();

fn signed(ingress: Ingress) -> Order {
    Order::Command(SignedIngress::sign(&caller(), &whom(), ingress))
}

/// An ingress whose command is a call that `by` signed the request for, to
/// buy of the shop of the games, until the ninth millisecond.
fn asking(by: &SigningKey) -> Ingress {
    let request = RequestHead::new(
        ("POST", "node", "/games/shop/buy"),
        Vec::new(),
        Deadline::from_millis(9),
    )
    .sign(b"", Chain::direct(key(1).verifying_key()), by)
    .unwrap();
    let app = "shop".parse().unwrap();
    let call = oleaph_web::proven(request, b"", ("games", &app), Face::Procedures).unwrap();
    let command = Command::Call(call).encode().unwrap();
    ingress(1, 1, command.payload().to_vec())
}

/// The same command, which the key that signed its request hands in itself.
fn by_itself(ingress: &Ingress) -> Ingress {
    let sender = Principal::of(&key(1).verifying_key());
    let nonce = Nonce::new([1; 16]);
    Ingress::new(ingress.expiry(), nonce, sender, ingress.command().to_vec())
}

#[test]
fn a_call_that_nothing_tells_apart_is_by_its_ingress() {
    let app = "shop".parse().unwrap();
    let call = Call::app(app, Vec::new(), Vec::new(), Vec::new());
    let command = |of| Command::Call(of).encode().unwrap().payload().to_vec();
    let asks = |ingress: &Ingress| {
        Asked::of(ingress, Level::FIRST)
            .call()
            .and_then(Call::request)
    };
    let first = ingress(1, 1, command(call.clone()));
    let told = asks(&first);
    assert!(told.is_some());
    assert_eq!(asks(&first), told, "the same whenever it is read");
    assert_ne!(asks(&ingress(2, 1, command(call.clone()))), told);

    let numbered = call.told_apart([1; 16]);
    assert_eq!(
        asks(&ingress(1, 1, command(numbered.clone()))),
        numbered.request()
    );
}

#[test]
fn what_an_ingress_asks_is_read_again_by_another_level() {
    let one = ingress(1, 1, b"put".to_vec());
    let order = signed(one.clone());
    let level = |by| {
        let first = vec![Asked::of(&one, Level::FIRST)];
        let gist = Gist::known((order.clone(), by), first);
        gist.asked
            .iter()
            .map(|asked| asked.level)
            .collect::<Vec<_>>()
    };
    assert_eq!(level(Level::FIRST), [Level::FIRST]);
    let second = Level::FIRST.next();
    assert_eq!(level(second), [second]);
}

#[test]
fn a_docket_is_read_once_until_it_forgets() {
    let order = signed(ingress(1, 1, b"put".to_vec()));
    let docket = Docket::new(order.encode());
    let copy = docket.clone();
    let callers = Callers::default();
    let first = docket.read(Legend::new(&callers, Level::FIRST)).unwrap();
    assert_eq!(**first, order);
    assert!(
        Arc::ptr_eq(
            &first,
            &copy.read(Legend::new(&callers, Level::FIRST)).unwrap()
        ),
        "shared"
    );
    copy.forget();
    let again = docket.read(Legend::new(&callers, Level::FIRST)).unwrap();
    assert!(!Arc::ptr_eq(&first, &again), "read anew");
    assert_eq!(**again, order);
    let garbled = Docket::new(b"junk".to_vec()).read(Legend::new(&callers, Level::FIRST));
    assert_eq!(garbled.map(drop), Err(Illegible::Garbled));
}

#[test]
fn an_order_that_asks_for_a_value_reads_as_it_did() {
    let order = signed(ingress(1, 1, b"put".to_vec()));
    let docket = Docket::new(order.encode());
    let callers = Callers::default();
    let legend = Legend::new(&callers, Level::FIRST);
    let first = docket.read(legend).unwrap();
    let asks = docket.clone().asking();
    assert_eq!(asks.as_bytes().len(), docket.as_bytes().len() + 1);
    assert!(Arc::ptr_eq(&first, &asks.read(legend).unwrap()), "known");
    let sent = Docket::new(asks.as_bytes().to_vec());
    assert_eq!(**sent.read(legend).unwrap(), order);
    let bare = Docket::new(Order::Ask.encode());
    assert_eq!(**bare.read(legend).unwrap(), Order::Ask);
}

#[test]
fn what_was_read_counts_only_while_the_shard_keeps_the_same_chains() {
    let order = signed(ingress(1, 1, b"put".to_vec()));
    let mut callers = Callers::default();
    callers.hear(&order.keys().unwrap(), Time::ZERO);
    let docket = Docket::abridged(
        Gist::of(order.clone(), Level::FIRST),
        order.encode(),
        &callers,
    );
    assert!(docket.as_bytes().len() < order.encode().len());
    let first = docket.read(Legend::new(&callers, Level::FIRST)).unwrap();
    assert_eq!(**first, order);
    let unknown = docket.read(Legend::new(&Callers::default(), Level::FIRST));
    assert_eq!(unknown.map(drop), Err(Illegible::Unknown), "none by it");
    // Another ledger's copy of the same chain is as good.
    let mut alike = Callers::default();
    alike.hear(&order.keys().unwrap(), Time::ZERO);
    assert!(Arc::ptr_eq(
        &first,
        &docket.read(Legend::new(&alike, Level::FIRST)).unwrap()
    ));
    // The number stands for another's chain there.
    let mut others = Callers::default();
    let other = SignedIngress::sign(&key(2), &whom(), ingress(1, 1, Vec::new()));
    others.hear(&other.chain(), Time::ZERO);
    others.sit(&vouchers(), Time::ZERO);
    let theirs = docket.read(Legend::new(&others, Level::FIRST)).unwrap();
    assert_ne!(**theirs, order);
    let spoken = theirs.spoken((&shard(), &others), Time::ZERO, &KEYS);
    assert_eq!(spoken.map(|_| ()), Err(Forgery::Sender), "a forgery");
}

#[test]
fn an_order_whose_writer_is_kept_as_a_user_alone_travels_whole() {
    let request = asking(&key(1));
    let order = SignedIngress::sign(&key(1), &whom(), by_itself(&request));
    let mut callers = Callers::default();
    callers.hear_user(&order.chain(), Time::ZERO);
    let order = Order::Command(order);
    let docket = Docket::abridged(
        Gist::of(order.clone(), Level::FIRST),
        order.encode(),
        &callers,
    );
    assert_eq!(docket.as_bytes(), order.encode(), "no number is its own");
    assert_eq!(
        **docket.read(Legend::new(&callers, Level::FIRST)).unwrap(),
        order
    );
    let anew = Docket::from(docket.as_bytes())
        .read(Legend::new(&callers, Level::FIRST))
        .unwrap();
    assert_eq!(**anew, order, "as every other member reads it");
}

#[test]
fn whether_an_order_speaks_is_asked_of_the_time_and_the_shard_each_time() {
    let link = Delegation::new(key(2).verifying_key(), 10);
    let chain = Chain::new(
        caller().verifying_key(),
        vec![SignedDelegation::sign(&caller(), link)],
    );
    let elsewhere = Shard::whole(SpaceId::new(9), shard().id());
    let another = Shard::whole(shard().space(), ShardId::new(9));
    let many = vec![
        ingress(1, 1, b"put".to_vec()),
        ingress(1, 2, b"put".to_vec()),
    ];
    let one = SignedIngress::delegated(chain.clone(), &key(2), &whom(), many[0].clone());
    let batch = SignedBatch::delegated(chain, &key(2), &whom(), many.clone()).unwrap();
    for (order, count) in [(Order::Command(one), 1), (Order::Batch(batch), 2)] {
        let gist = Docket::new(order.encode())
            .read(Legend::new(&Callers::default(), Level::FIRST))
            .unwrap();
        let mut callers = Callers::default();
        callers.sit(&vouchers(), Time::ZERO);
        let spoken = |shard: &Shard, time| {
            let spoken = gist.spoken((shard, &callers), Time::new(time), &KEYS)?;
            Ok(spoken.map(|(ingress, _)| ingress.clone()).collect())
        };
        let late = Err(Forgery::Delegation(Broken::Expired(0)));
        assert_eq!(spoken(&shard(), 11), late, "before any other asks");
        assert_eq!(spoken(&shard(), 10), Ok(many[..count].to_vec()));
        assert_eq!(spoken(&shard(), 11), late, "it was good before");
        assert_eq!(spoken(&elsewhere, 10), Err(Forgery::Signature));
        assert_eq!(spoken(&another, 10), Err(Forgery::Signature));
        assert_eq!(spoken(&shard(), 10), Ok(many[..count].to_vec()));
    }
}

#[test]
fn a_user_s_request_is_asked_of_the_time_the_name_and_the_face_each_time() {
    let asked = Asked::of(&asking(&key(1)), Level::FIRST);
    let call = asked.request().unwrap();
    let on =
        |name, face, now| asked.is_by_user(call, (name, face), (Deadline::from_millis(now), &KEYS));
    let late = Err(Unproven::Forged(Forged::Expiry));
    assert_eq!(on("games", Face::Procedures, 10), late);
    assert_eq!(on("games", Face::Procedures, 9), Ok(()));
    assert_eq!(on("games", Face::Procedures, 10), late, "good before");
    assert_eq!(on("other", Face::Procedures, 9), Err(Unproven::Another));
    assert_eq!(on("games", Face::Handler, 9), Err(Unproven::Another));
    assert_eq!(on("games", Face::Procedures, 9), Ok(()));
    let stolen = Asked::of(&asking(&key(2)), Level::FIRST);
    let theirs = stolen.is_by_user(
        stolen.request().unwrap(),
        ("games", Face::Procedures),
        (Deadline::from_millis(9), &KEYS),
    );
    assert_eq!(theirs, Err(Unproven::Forged(Forged::Signature)));
}

#[test]
fn an_ingress_asks_what_its_command_says() {
    let put = Command::Kv(WriteBatch::new().put("a", "1"));
    let bytes = put.clone().encode().unwrap().payload().to_vec();
    let asked = Asked::of(&ingress(1, 1, bytes), Level::FIRST);
    assert_eq!(asked.command(), Some(put));
    assert!(!asked.installs() && asked.decides().is_none());
    assert_eq!(asked.request(), None, "it calls no app");
    let garbled = Asked::of(&ingress(1, 1, b"junk".to_vec()), Level::FIRST);
    assert_eq!((garbled.command(), garbled.request()), (None, None));
}

#[test]
fn dockets_are_told_apart_by_their_bytes() {
    let [one, same, other] = [[1], [1], [2]].map(|bytes| Docket::from(&bytes[..]));
    assert_eq!(one, same);
    assert_ne!(one, other);
    assert!(one < other && one.partial_cmp(&same).is_some_and(Ordering::is_eq));
    assert_eq!(BTreeSet::from([&one, &same, &other]).len(), 2);
    let hash = |docket: &Docket| {
        let mut hasher = DefaultHasher::new();
        docket.hash(&mut hasher);
        hasher.finish()
    };
    assert_eq!(hash(&one), hash(&same));
    assert_ne!(hash(&one), hash(&other));
    assert_eq!(format!("{one:?}"), "Docket([1])");
}

#[test]
fn whom_an_order_is_signed_for_is_found_once_as_long_as_it_may_be_for_the_same() {
    let order = signed(ingress(1, 1, b"put".to_vec()));
    let elsewhere = kept(&Shard::whole(SpaceId::new(9), shard().id()));
    let found = Signed::of(&order, &[elsewhere, whom()]);
    assert_eq!(found, Signed::For(Some(whom())));
    assert!(found.answers(&[whom()]), "still for it");
    assert!(!found.answers(&[elsewhere]), "no more");
    let forged = Signed::of(&order, &[elsewhere]);
    assert_eq!(forged, Signed::Forged(vec![elsewhere], Forgery::Signature));
    assert!(forged.answers(&[elsewhere]), "still for none of them");
    assert!(!forged.answers(&[elsewhere, whom()]), "one more");
    let unsigned = Signed::of(&Order::Tick, &[]);
    assert_eq!(unsigned, Signed::For(None));
    assert!(unsigned.answers(&[whom()]), "whoever it is");
}
