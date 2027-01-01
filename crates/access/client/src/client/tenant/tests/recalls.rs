//! Spaces that come back as they were, brought through a client.

use std::collections::BTreeSet;
use std::sync::Arc;

use oleaph_bft::dag::Recollection;
use oleaph_bft::{Claim, Ledger, Time as Moment};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Digest, Span, Window};

use super::apps::{Caller, adds, counted, counter, installs, noise, tells};
use super::{
    DIRECTORY, EAST, NEAR, PAUSE, SHOP, Town, WEST, client, learn, lists, name, opens, ready,
    run_errands, shares,
};
use crate::Controller;
use crate::client::tenant::{Lodges as _, Returning, Unopened};
use crate::proved::fixture::{ATTESTED, certified_by, vouchers};

/// The moment that the second after the first begins.
fn next() -> Deadline {
    let second = ATTESTED.second().checked_add(1).unwrap();
    Deadline::from_nanos(second.checked_mul(1_000_000_000).unwrap())
}

/// Has every shard of `town` go on in the second after the first.
fn goes_on(town: &Town) {
    *town.clock.lock() = Moment::at(next());
}

/// What `past` was as the next second began, by what it became in `town`.
fn as_it_was(town: &Town, past: Ledger) -> Recollection {
    let now = town.as_it_is(past.shard().id());
    let any = Claim::Keys(Window::from(Span::only(&[])));
    let later = certified_by(3, &now, &any, ATTESTED);
    Recollection::new(past, Vec::new(), (later, vouchers()))
}

/// The spaces that a member with the record of `shard` is to bring back.
fn returning(keeper: &Caller, shard: ShardId) -> Vec<Returning> {
    let pasts = BTreeSet::from([shard]);
    ready(keeper.lodging().returning(DIRECTORY, (&pasts, 9))).unwrap()
}

/// Has `happens` happen as somebody pauses next.
fn meanwhile(happens: impl FnOnce() + 'static) {
    PAUSE.set(Some(Box::new(happens)));
}

#[test]
fn a_space_comes_back_with_the_apps_that_it_had() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    // The second version is packed over the first, which the other shard lacks.
    let first = noise(7, 40_000);
    let mut second = first.clone();
    second[9] ^= 1;
    installs(&ann, shop, &first).unwrap();
    installs(&ann, shop, &second).unwrap();
    let before = town.as_it_is(EAST);
    let _added = adds(&ann, shop, "1").unwrap();
    let then = town.as_it_is(EAST);
    goes_on(&town);
    installs(&ann, shop, b"another").unwrap();
    let _more = adds(&ann, shop, "2").unwrap();
    assert_eq!(tells(&ann, shop), Ok(counted("12")));

    let shop_name = name("shop");
    assert_eq!(ready(ann.lodging().recall(&shop_name, next())), Ok(()));
    let keeper = client(&town, 7);
    assert_eq!(returning(&keeper, WEST), [], "it was not there");
    let [back] = returning(&keeper, EAST).try_into().unwrap();
    assert_eq!((back.from().shard(), back.from().at()), (EAST, next()));
    let waited = ready(ann.lodging().returned(&shop_name));
    assert_eq!(waited, Err(Unopened::Unrecorded), "nobody brought it");

    // Once it knows of which state it takes the space, no other will do.
    let then = as_it_was(&town, then);
    let (testimony, shown) = then.begin(SHOP).unwrap();
    let begun = keeper.submit(WEST, testimony.to_bytes().unwrap(), shown.as_ref());
    let _begun = ready(begun).unwrap();
    let before = as_it_was(&town, before);
    let other = ready(keeper.lodging().bring_back(DIRECTORY, &back, &before));
    assert_eq!(other, Err(Unopened::Refused));
    let brought = ready(keeper.lodging().bring_back(DIRECTORY, &back, &then));
    assert_eq!(brought, Ok(()));
    assert_eq!(ready(ann.lodging().returned(&shop_name)), Ok(()));
    assert_eq!(ready(ann.lodging().came(&shop_name)), Ok(()));
    assert_eq!(lists(&town, SHOP).0, WEST);
    assert_eq!(tells(&ann, shop), Ok(counted("1")));
    let versions = ready(Controller::new(&ann).versions(shop, &counter())).unwrap();
    assert_eq!(versions.live(), Digest::component(&second));
    assert_eq!(returning(&keeper, EAST), []);
}

#[test]
fn an_owner_hears_that_a_space_is_not_to_come_back_any_more() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    goes_on(&town);
    let shop = name("shop");
    let lodging = ann.lodging();

    // It waits for nothing when there is nothing to wait for.
    meanwhile(|| panic!("it waits"));
    assert_eq!(ready(lodging.recall(&shop, next())), Ok(()));
    let again = ready(lodging.recall(&shop, next()));
    assert_eq!(again, Err(Unopened::Refused), "it comes back already");

    let other = client(&town, 1);
    let kept = name("shop");
    meanwhile(move || ready(other.lodging().keep(&kept)).unwrap());
    assert_eq!(ready(lodging.returned(&shop)), Err(Unopened::Stayed));
    let cleared = Arc::clone(&town);
    meanwhile(move || {
        run_errands(&cleared);
        learn(&cleared, SHOP);
    });
    let recalled = ready(lodging.recall(&shop, next()));
    assert_eq!(recalled, Ok(()), "once what was to take it let it go");
}

#[test]
fn a_committee_that_is_roused_vouches_for_what_it_has() {
    let town = Town::new();
    let ann = client(&town, 1);
    assert!(ready(ann.rouse(EAST, next())));
    assert!(!ready(ann.rouse(NEAR, next())), "nobody is there");
}
