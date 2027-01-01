//! Apps of spaces that share a shard: installed, called and moved through a
//! client.

use std::ops::Bound;
use std::sync::Arc;

use futures_util::FutureExt as _;
use oleaph_bft::{Disallowed, Ledger, Tenant};
use oleaph_consensus::{
    Duty, FastPath, Members, NodeId, Reads, Recorded, Replicated, Route, Transaction, Watched,
};
use oleaph_shard::{Reading, Shard, SpaceId};
use oleaph_storage::{
    Abort, Access, AppName, Barred, Command, Deadline, Digest, Fielded, Install, Interpreted,
    KeyValue, Lacked, Outcome, Packed, Prefix, Shown, Version,
};
use oleaph_turns::Whose;
use oleaph_watches::Watches;

use super::{
    EAST, Noon, Roads, SHOP, Town, WEST, client, guest, name, opens, ready, shares, steward,
};
use crate::fixture;
use crate::remote::{Call, Reply};
use crate::signed::apps::{Houses, told_of};
use crate::{Client, Controller, Direct, Error, Shards as _};

mod live;

/// A member that keeps a ledger, as it answers what is asked of apps.
#[derive(Debug)]
struct Member(Ledger, Arc<Watches>);

/// No transactions: a client builds its own.
#[derive(Debug)]
struct Nothing;

impl Transaction for Nothing {
    fn get(&mut self, _key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn range(
        &mut self,
        _start: Bound<&[u8]>,
        _end: Bound<&[u8]>,
    ) -> oleaph_consensus::Result<Vec<KeyValue>> {
        Ok(Vec::new())
    }

    fn put(&mut self, _key: impl Into<Vec<u8>>, _value: impl Into<Vec<u8>>) {}

    fn delete(&mut self, _key: impl Into<Vec<u8>>) {}

    async fn commit(self) -> oleaph_consensus::Result<Version> {
        Ok(Version::ZERO)
    }
}

impl FastPath for Member {}

impl Recorded for Member {}

impl Watched for Member {
    fn watches(&self) -> Option<Arc<Watches>> {
        Some(Arc::clone(&self.1))
    }
}

impl Replicated for Member {
    type Medium = Fielded;
    type Txn<'replica> = Nothing;

    const READS: Reads = Reads::Decided;

    fn node(&self) -> NodeId {
        NodeId::new(1)
    }

    fn shard(&self) -> Shard {
        self.0.shard().clone()
    }

    fn moment(&self) -> Deadline {
        super::ATTESTED.moment()
    }

    fn route(&self) -> Route {
        Route::Here
    }

    fn duty(&self) -> Duty {
        Duty::Mine
    }

    fn members(&self) -> Members {
        Members::new(
            std::iter::empty().collect(),
            std::iter::empty().collect(),
            0,
        )
    }

    async fn begin(&self) -> oleaph_consensus::Result<Nothing> {
        Ok(Nothing)
    }

    async fn read<R: Send>(
        &self,
        read: impl FnOnce(Reading<'_, Fielded>) -> R + Send,
    ) -> oleaph_consensus::Result<R> {
        Ok(read(self.0.reading()))
    }

    async fn read_apart<R: Send + 'static>(
        &self,
        _whose: Whose,
        read: impl FnOnce(Reading<'_, Fielded>) -> R + Send + 'static,
    ) -> oleaph_consensus::Result<R> {
        Ok(read(self.0.reading().copied()))
    }

    async fn pledge(&self, moment: Deadline) -> oleaph_consensus::Result<Deadline> {
        Ok(moment)
    }

    async fn propose(&self, command: Command) -> oleaph_consensus::Result<Outcome> {
        let is_of_a_space = Tenant::of(&command).is_some();
        assert!(is_of_a_space, "a client signs what it writes: {command:?}");
        // The shard says so of one that is not there.
        Ok(Outcome::Aborted(UNALLOWED))
    }
}

impl Houses for Member {
    /// None is signed here.
    fn vouches(&self, _call: &oleaph_storage::Call) -> Result<(), Disallowed> {
        Ok(())
    }

    fn lacked(&self, next: Option<(Option<&Prefix>, &AppName)>, parts: &[Digest]) -> Vec<Lacked> {
        self.0.lacked(next, parts)
    }

    fn part(&self, digest: Digest) -> Option<Packed> {
        self.0.part(digest)
    }
}

/// What a member that keeps `ledger` answers `call`, about apps.
pub(super) fn told(ledger: &Ledger, call: Call) -> Reply {
    let told = told_of(&Member(ledger.clone(), Arc::default()), call).now_or_never();
    told.expect("it waits for nothing")
}

pub(super) fn counter() -> AppName {
    "counter".parse().unwrap()
}

pub(super) type Caller = Client<Roads, Noon>;

/// Has `client` install `body` as the counter of `space`.
pub(super) fn installs(client: &Caller, space: SpaceId, body: &[u8]) -> Result<(), Error> {
    fixture::know();
    let (app, body) = (counter(), body.to_vec());
    ready(Controller::new(client).install(space, &Install::App { app, body }))
}

/// Has `client`, whoever that is, add `more` to what the counter counts.
pub(super) fn adds(client: &Caller, space: SpaceId, more: &str) -> Result<Interpreted, Error> {
    let args = vec![more.as_bytes().to_vec()];
    let call = oleaph_storage::Call::app(counter(), b"add".to_vec(), Vec::new(), args);
    ready(Direct::new(client).run_call(space, &call))
}

/// What the counter of `space` tells `client`.
pub(super) fn tells(client: &Caller, space: SpaceId) -> Result<Interpreted, Error> {
    let call = oleaph_storage::Call::app(counter(), b"tell".to_vec(), Vec::new(), Vec::new());
    ready(Direct::new(client).run_call(space, &call.with_access(Access::Read)))
}

/// What [`tells`] comes to when that is `count`.
pub(super) fn counted(count: &str) -> Interpreted {
    Interpreted::Replied(count.as_bytes().to_vec())
}

const UNALLOWED: Abort = Abort::Barred(Barred::Unallowed);

#[test]
fn anyone_calls_the_app_of_a_space_that_only_its_owner_changes() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| guest(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    let game = opens(&bob, "game").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    assert_eq!(
        adds(&ann, shop, "1"),
        Ok(Interpreted::Replied(b"ok".to_vec()))
    );

    let [theirs, own] = ["shop", "game"].map(|called| ready(bob.resolve(&name(called))).unwrap());
    assert_eq!(own, game);
    assert_eq!(tells(&bob, theirs), Ok(counted("1")));
    assert_eq!(
        adds(&bob, theirs, "2"),
        Ok(Interpreted::Replied(b"ok".to_vec()))
    );
    assert_eq!(tells(&ann, shop), Ok(counted("12")));
    assert_eq!(tells(&bob, theirs), Ok(counted("12")), "and again");
    let read = ready(Direct::new(&bob).get(theirs, b"a"));
    assert_eq!(read, Err(Error::Refused(UNALLOWED)), "nor the keys");
    let changed = installs(&bob, theirs, b"another");
    assert!(changed.is_err(), "{changed:?}");

    assert_eq!(tells(&bob, game), Err(Error::Refused(Abort::Uninstalled)));
    installs(&bob, game, b"counts").unwrap();
    assert_eq!(tells(&bob, game), Ok(counted("")), "it counts on its own");
}

#[test]
fn an_app_of_a_space_says_which_versions_it_has_to_its_owner() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| guest(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    let theirs = ready(bob.resolve(&name("shop"))).unwrap();
    for body in [b"counts", b"recounts".as_slice()] {
        installs(&ann, shop, body).unwrap();
    }
    let digest = Digest::component(b"recounts");
    let kept = ready(Controller::new(&ann).versions(shop, &counter())).unwrap();
    assert_eq!(kept.live(), digest);
    let told = ready(Controller::new(&bob).versions(theirs, &counter()));
    assert_eq!(told, Err(Error::Refused(UNALLOWED)));
    let shown = Shown::from(counter());
    let face = ready(Direct::new(&bob).face(theirs, &shown));
    assert_eq!(
        face.map(|(version, _)| version),
        Ok(digest),
        "anyone calls it"
    );
}

/// Bytes that pack to no fewer.
pub(super) fn noise(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed;
    let next = |_| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        state.to_be_bytes()[0]
    };
    (0..length).map(next).collect()
}

#[test]
fn a_space_takes_its_apps_along_as_it_moves() {
    let town = Town::new();
    shares(&town, WEST);
    let [ann, bob] = [1, 2].map(|seed| guest(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    // The second version goes packed over the first, which the other shard
    // lacks.
    let first = noise(7, 40_000);
    let mut second = first.clone();
    second[9] ^= 1;
    installs(&ann, shop, &first).unwrap();
    installs(&ann, shop, &second).unwrap();
    let part = Digest::component(&second);
    let packed = town.as_it_is(EAST).part(part).unwrap();
    assert_eq!(packed.base(), Some(Digest::component(&first)));
    let _added = adds(&ann, shop, "1").unwrap();
    let theirs = ready(bob.resolve(&name("shop"))).unwrap();
    assert_eq!(tells(&bob, theirs), Ok(counted("1")));

    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    let _more = adds(&ann, shop, "2").unwrap();
    assert_eq!(tells(&bob, theirs), Ok(counted("12")), "where it is now");
    assert!(town.as_it_is(WEST).part(part).is_some());
    super::run_errands(&town);
    assert_eq!(town.as_it_is(EAST).part(part), None, "and nothing is left");
    let own = ann.locate(shop, b"a").unwrap();
    assert_eq!(ann.holders(own).map(|members| members.len()), Some(4));
}

#[test]
fn a_member_runs_nothing_on_what_a_space_that_moved_left_there() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let _added = adds(&ann, shop, "1").unwrap();
    let runs = |shard| {
        let call = oleaph_storage::Call::app(counter(), b"tell".to_vec(), Vec::new(), Vec::new());
        let area = Tenant::new(1).prefix();
        let placed = Command::Call(call).under(&area).unwrap();
        told(&town.as_it_is(shard), Call::Propose(placed))
    };
    let tells = |shard| matches!(runs(shard), Reply::Applied(Outcome::Called { .. }));
    let barred = Reply::Applied(Outcome::Aborted(UNALLOWED));
    assert!(tells(EAST), "{:?}", runs(EAST));

    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    assert_eq!(runs(EAST), barred, "it is another's by now");
    assert!(tells(WEST), "{:?}", runs(WEST));
    super::run_errands(&town);
    assert_eq!(runs(EAST), barred, "nor once nothing is left");
}

#[test]
fn an_app_installed_while_its_space_moves_goes_along() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let _added = adds(&ann, shop, "1").unwrap();
    // After the part of the first version, and the first keys.
    *town.meanwhile.lock() = Some((2, |same| {
        let owner = guest(same, 1);
        let moving = ready(owner.resolve(&name("shop"))).unwrap();
        installs(&owner, moving, b"recounts").unwrap();
    }));
    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    assert!(town.meanwhile.lock().is_none(), "it was installed");
    let _more = adds(&ann, shop, "2").unwrap();
    assert_eq!(tells(&ann, shop), Ok(counted("12")));
    let kept = ready(Controller::new(&ann).versions(shop, &counter())).unwrap();
    assert_eq!(kept.live(), Digest::component(b"recounts"));
}

#[test]
fn an_owner_goes_back_to_a_version_of_an_app_of_a_space() {
    let town = Town::new();
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    for body in [b"counts".as_slice(), b"recounts"] {
        installs(&ann, shop, body).unwrap();
    }
    let digest = Digest::component(b"counts");
    let controller = Controller::new(&ann);
    assert_eq!(ready(controller.approve(shop, counter(), digest)), Ok(()));
    let kept = ready(controller.versions(shop, &counter())).unwrap();
    assert_eq!(kept.live(), digest);
}

#[test]
fn an_owner_is_told_which_shard_has_an_app_of_a_space() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = Arc::new(guest(&town, 1));
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let holds = || {
        let kept = ready(Controller::new(&ann).kept(shop, &counter())).unwrap();
        let shards = kept.into_iter().map(|(shard, _, _)| shard);
        shards.collect::<Vec<_>>()
    };
    assert_eq!(holds(), [EAST]);
    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    assert_eq!(holds(), [WEST]);
}

#[test]
fn a_member_tells_of_no_app_of_a_space_that_is_not_there() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let ledger = town.as_it_is(EAST);
    let face = |area: Prefix| {
        let asked = Call::Face(Shown::from(counter()));
        told(&ledger, Call::Within(area, Box::new(asked)))
    };
    assert!(matches!(face(SHOP.prefix()), Reply::Face(..)));
    let absent = face(Tenant::new(9).prefix());
    assert_eq!(absent, Reply::Refused(UNALLOWED));
    let whole = face(Prefix::new(b""));
    assert_eq!(whole, Reply::Refused(UNALLOWED), "of no space");
}

#[test]
fn an_app_of_a_shared_shard_has_its_reads_answered_by_one_node() {
    use oleaph_storage::Reads as Readers;
    let town = Town::new();
    let ann = guest(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    let _added = adds(&ann, shop, "1").unwrap();
    let readers = || {
        let shown = Shown::from(counter());
        let (_digest, faced) = ready(Direct::new(&ann).face(shop, &shown)).unwrap();
        faced.reads()
    };
    assert_eq!(readers(), Readers::Agreed, "unless the owner says");
    let install = Install::Reads {
        app: counter(),
        reads: Readers::OneNode,
    };
    assert_eq!(ready(Controller::new(&ann).install(shop, &install)), Ok(()));
    assert_eq!(readers(), Readers::OneNode);
}
