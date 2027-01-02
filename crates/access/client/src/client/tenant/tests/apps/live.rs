//! Reads by the app of a space that shares a shard, whose answers are to be
//! kept up to date.

use std::collections::BTreeSet;

use oleaph_bft::Tenant;
use oleaph_consensus::NodeId;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Access, Caller as By, Chance, Interpreted, Outcome, Prefix, Version};
use oleaph_watches::{Heard, Holder, Number, Placed, Watches};

use super::super::{
    ATTESTED, EAST, SHOP, Town, WEST, guest, key, name, opens, principal, ready, shares, steward,
};
use super::{Caller, Member, UNALLOWED, adds, counted, counter, installs, told_of};
use crate::Shards as _;
use crate::remote::{Call, Findings, Heed, Kept, Live, Read, Reply, What};
use crate::shards::voices::{Attended, Trusting, Voice};

const NODE: Holder = Holder::new(7);

/// Has the counter tell, to `caller`.
fn tell(caller: By) -> oleaph_storage::Call {
    let call = oleaph_storage::Call::app(counter(), b"tell".to_vec(), Vec::new(), Vec::new());
    call.with_access(Access::Read).by(caller)
}

fn live(call: oleaph_storage::Call) -> Live {
    let read = Read::app((ATTESTED.moment(), Chance::Missing), call).unwrap();
    Live::read(NODE, Number::new(1), read)
}

/// What the counter of `space` tells, and who says when that changed.
fn follows(client: &Caller, space: SpaceId, trusting: Trusting<'_>) -> (Outcome, Vec<Voice>) {
    let shard = client.locate(space, b"").unwrap();
    let attended = ready(client.attend(shard, live(tell(By::Anonymous)), trusting));
    let Some(Attended::By(all)) = attended else {
        panic!("nobody watches: {attended:?}");
    };
    let mut found = None;
    let mut voices = Vec::new();
    for (voice, told) in all {
        let (_reign, what) = told.into_parts();
        let What::Kept(Kept {
            placed: Placed::Watching,
            findings: Findings::Outcome(outcome),
            ..
        }) = what
        else {
            panic!("it is not watched: {what:?}");
        };
        assert_eq!(
            *found.get_or_insert_with(|| outcome.clone()),
            outcome,
            "alike"
        );
        voices.push(voice);
    }
    (found.unwrap(), voices)
}

/// What an app replied whose call came to `outcome`.
fn replied(outcome: Outcome) -> Interpreted {
    if let Outcome::Called { reply, .. } = outcome {
        reply
    } else {
        panic!("it replied nothing: {outcome:?}");
    }
}

#[test]
fn the_members_of_a_shared_shard_watch_what_the_app_of_a_space_read() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let _added = adds(&ann, shop, "1").unwrap();
    let nobody = BTreeSet::new();
    let (outcome, voices) = follows(&ann, shop, Trusting::Shard(&nobody));
    assert_eq!(replied(outcome), counted("1"));
    assert_eq!(voices.len(), 2, "f + 1");

    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    let _more = adds(&ann, shop, "2").unwrap();
    let (later, _) = follows(&ann, shop, Trusting::Shard(&nobody));
    assert_eq!(replied(later), counted("12"), "where it is now");
}

#[test]
fn a_node_that_is_believed_alone_watches_for_the_app_of_a_space() {
    let town = Town::new();
    let ann = guest(&town, 1).beside(NodeId::new(3));
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let (_outcome, voices) = follows(&ann, shop, Trusting::Beside);
    assert_eq!(voices, [Voice::Member(NodeId::new(3))]);
}

/// What `member` answers `live`.
fn told(member: &Member, live: Live) -> Reply {
    use futures_util::FutureExt as _;
    let told = told_of(member, Call::Live(Box::new(live))).now_or_never();
    told.expect("it waits for nothing")
}

/// A member of `shard` as `town` has it.
fn member(town: &Town, shard: ShardId) -> Member {
    Member(town.as_it_is(shard), std::sync::Arc::default())
}

/// Has `watches` tell that the space moved, by the version `at`.
fn moves(watches: &Watches, at: Version) {
    let mut noting = watches.noting(at).unwrap();
    noting.key(&SHOP.record());
    noting.done(ATTESTED.moment());
}

#[test]
fn a_member_tells_once_the_space_whose_app_it_watches_for_moves_away() {
    let town = Town::new();
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let member = member(&town, EAST);
    let read = |area: &Prefix| told(&member, live(tell(By::Anonymous)).under(area).unwrap());
    let Reply::Told(kept) = read(&SHOP.prefix()) else {
        panic!("the space is there");
    };
    let (reign, _) = kept.into_parts();
    let absent = read(&Tenant::new(9).prefix());
    assert_eq!(absent, Reply::Refused(UNALLOWED), "no such space");
    assert_eq!(read(&Prefix::new(b"")), Reply::Refused(UNALLOWED));

    let next = Version::new(member.0.kv().version().get() + 1);
    moves(&member.1, next);
    let heed = Heed::new((reign, Heard::default()), ATTESTED.moment());
    let Reply::Told(changes) = told(&member, Live::heed(NODE, heed)) else {
        panic!("it tells of changes");
    };
    let (_, What::Changes(changes)) = changes.into_parts() else {
        panic!("it was asked for changes");
    };
    let numbers: Vec<_> = changes.words.iter().map(|word| word.number).collect();
    assert_eq!(numbers, [Number::new(1)]);
}

#[test]
fn a_member_takes_no_node_s_word_for_who_reads() {
    let town = Town::new();
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let claimed = tell(By::Principal(principal(&key(5))));
    let live = live(claimed).under(&SHOP.prefix()).unwrap();
    let refused = Reply::Failed("who calls has to have signed it".to_owned());
    assert_eq!(told(&member(&town, EAST), live), refused);
}

#[test]
fn a_member_keeps_what_the_app_of_a_space_comes_to_for_that_space_alone() {
    let town = Town::new();
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let member = member(&town, EAST);
    let has = || {
        let call = oleaph_storage::Call::app(counter(), b"kept".to_vec(), Vec::new(), Vec::new());
        let live = live(call.with_access(Access::Read));
        let Reply::Told(kept) = told(&member, live.under(&SHOP.prefix()).unwrap()) else {
            panic!("the space is there");
        };
        let (_reign, What::Kept(kept)) = kept.into_parts() else {
            panic!("it was read");
        };
        let Findings::Outcome(outcome) = kept.findings else {
            panic!("an app was called");
        };
        replied(outcome)
    };
    let replied = |said: &str| Interpreted::Replied(said.into());
    assert_eq!([(); 2].map(|()| has()), ["made ", "kept "].map(replied));
}
