//! Apps of spaces that share a shard: installed, called and moved through a
//! client.

use std::ops::Bound;
use std::sync::Arc;

use futures_util::FutureExt as _;
use oleaph_bft::{Disallowed, Ledger};
use oleaph_consensus::{Duty, FastPath, Members, NodeId, Reads, Replicated, Route, Transaction};
use oleaph_shard::{Reading, Shard, SpaceId};
use oleaph_storage::{
    Abort, Access, AppName, Barred, Body, Calling, Command, Deadline, Digest, Fielded, Install,
    Interpret, Interpreted, KeyValue, Lacked, Language, Library, Outcome, Packed, Prefix,
    Readiness, Shown, Version, WriteBatch,
};

use super::{
    EAST, Noon, Roads, SHOP, Town, WEST, client, guest, name, opens, ready, shares, steward,
};
use crate::remote::{Call, Reply};
use crate::signed::apps::{Houses, told_of};
use crate::{Client, Controller, Direct, Error, Shards as _};

/// An app that counts: `add` adds what it is told to what it keeps, and
/// `tell` replies that.
#[derive(Debug)]
struct Counter;

impl Interpret for Counter {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &oleaph_storage::Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let own = [call.area().unwrap_or_default().as_slice(), b"count"].concat();
        let held = session.value(&own).ok().flatten().unwrap_or_default();
        if call.procedure_name() == Some(b"tell") {
            return Interpreted::Replied(held);
        }
        let added = call.args().first().cloned().unwrap_or_default();
        session.write(WriteBatch::new().put(own, [held, added].concat()));
        Interpreted::Replied(Vec::new())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }

    fn prepare(&self, _digest: Digest, _body: Arc<[u8]>) -> Readiness {
        Readiness::Ready
    }
}

/// A member that keeps a ledger, as it answers what is asked of apps.
#[derive(Debug)]
struct Member(Ledger);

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
        read: impl FnOnce(Reading<'_, Fielded>) -> R + Send + 'static,
    ) -> oleaph_consensus::Result<R> {
        Ok(read(self.0.reading().copied()))
    }

    async fn pledge(&self, moment: Deadline) -> oleaph_consensus::Result<Deadline> {
        Ok(moment)
    }

    async fn propose(&self, command: Command) -> oleaph_consensus::Result<Outcome> {
        panic!("a client signs what it writes: {command:?}")
    }
}

impl Houses for Member {
    fn vouches(&self, call: &oleaph_storage::Call) -> Result<(), Disallowed> {
        assert_eq!(call.proof(), None, "none is signed here");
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
    let told = told_of(&Member(ledger.clone()), call).now_or_never();
    told.expect("it waits for nothing")
}

fn counter() -> AppName {
    "counter".parse().unwrap()
}

type Caller = Client<Roads, Noon>;

/// Has `client` install `body` as the counter of `space`.
fn installs(client: &Caller, space: SpaceId, body: &[u8]) -> Result<(), Error> {
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Counter));
    let (app, body) = (counter(), body.to_vec());
    ready(Controller::new(client).install(space, &Install::App { app, body }))
}

/// Has `client`, whoever that is, add `more` to what the counter counts.
fn adds(client: &Caller, space: SpaceId, more: &str) -> Result<Interpreted, Error> {
    let args = vec![more.as_bytes().to_vec()];
    let call = oleaph_storage::Call::app(counter(), b"add".to_vec(), Vec::new(), args);
    ready(Direct::new(client).run_call(space, &call))
}

/// What the counter of `space` tells `client`.
fn tells(client: &Caller, space: SpaceId) -> Result<String, Error> {
    let call = oleaph_storage::Call::app(counter(), b"tell".to_vec(), Vec::new(), Vec::new());
    let told = ready(Direct::new(client).run_call(space, &call.with_access(Access::Read)))?;
    match told {
        Interpreted::Replied(count) => Ok(String::from_utf8(count).unwrap()),
        other => panic!("{other:?}"),
    }
}

const UNALLOWED: Abort = Abort::Barred(Barred::Unallowed);

#[test]
fn anyone_calls_the_app_of_a_space_that_only_its_owner_changes() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| guest(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    let game = opens(&bob, "game").unwrap();
    installs(&ann, shop, b"counts").unwrap();
    assert_eq!(adds(&ann, shop, "1"), Ok(Interpreted::Replied(Vec::new())));

    let [theirs, own] = ["shop", "game"].map(|called| ready(bob.resolve(&name(called))).unwrap());
    assert_eq!(own, game);
    assert_eq!(tells(&bob, theirs), Ok("1".to_owned()));
    assert_eq!(
        adds(&bob, theirs, "2"),
        Ok(Interpreted::Replied(Vec::new()))
    );
    assert_eq!(tells(&ann, shop), Ok("12".to_owned()));
    assert_eq!(tells(&bob, theirs), Ok("12".to_owned()), "and again");
    let read = ready(Direct::new(&bob).get(theirs, b"a"));
    assert_eq!(read, Err(Error::Refused(UNALLOWED)), "nor the keys");
    let changed = installs(&bob, theirs, b"another");
    assert!(changed.is_err(), "{changed:?}");

    assert_eq!(tells(&bob, game), Err(Error::Refused(Abort::Uninstalled)));
    installs(&bob, game, b"counts").unwrap();
    assert_eq!(tells(&bob, game), Ok(String::new()), "it counts on its own");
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
    let kept = ready(Controller::new(&bob).versions(theirs, &counter()));
    assert_eq!(kept, Err(Error::Refused(UNALLOWED)));
    let shown = Shown::from(counter());
    let face = ready(Direct::new(&bob).face(theirs, &shown));
    assert_eq!(face.map(|(shown, _)| shown), Ok(digest), "anyone calls it");
}

/// Bytes that pack to no fewer.
fn noise(seed: u64, length: usize) -> Vec<u8> {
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
    assert_eq!(tells(&bob, theirs), Ok("1".to_owned()));

    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    let _added = adds(&ann, shop, "2").unwrap();
    assert_eq!(tells(&bob, theirs), Ok("12".to_owned()), "where it is now");
    assert!(town.as_it_is(WEST).part(part).is_some());
    super::run_errands(&town);
    assert_eq!(town.as_it_is(EAST).part(part), None, "and nothing is left");
    let own = ann.locate(shop, b"a").unwrap();
    assert_eq!(ann.holders(own).map(|members| members.len()), Some(4));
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
    let absent = face(oleaph_bft::Tenant::new(9).prefix());
    assert_eq!(absent, Reply::Refused(UNALLOWED));
    let whole = face(Prefix::new(b""));
    assert_eq!(whole, Reply::Refused(UNALLOWED), "of no space");
}
