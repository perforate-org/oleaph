//! Bringing versions to a shard that spaces share, whose members answer from
//! memory, and of which one may lie.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_bft::{Commission, Pass};
use oleaph_jobs::{Ask, Contents, PublisherId, Right};
use oleaph_meta::Assurance;
use oleaph_shard::Shard;
use oleaph_storage::{AppName, Deadline, Digest, Manifest, Packed, Readiness, SpaceId, TxnId};
use parking_lot::Mutex;

use super::super::Bearer;
use super::*;

const BODY: &[u8] = b"the next version";
/// The shard, as this client alone knows it and as all do.
const KNOWN: ShardId = ShardId::new(1 << 63);
const SHARED: ShardId = ShardId::new(9);

fn commission() -> Commission {
    let body = Digest::component(BODY);
    let contents = Contents::new(body.bytes().try_into().unwrap(), [0; 32]);
    let ask = Ask::new(PublisherId::new([1; 16]), Right::Live, contents, 1);
    Commission::new("token".to_owned(), None, ask, Manifest::of(BODY).0)
}

/// A shard of four members, the first of which may lie.
#[derive(Default)]
struct Hall {
    /// What the first says to all that it is brought, if it lies.
    lie: Option<Noted>,
    has_part: Mutex<Vec<Packed>>,
    /// The step that the shard refuses, if it refuses one.
    refuses: Option<Step>,
    /// How many times the space has to wait before its next step.
    waits: AtomicUsize,
    /// What the honest members were brought.
    brought: Mutex<Vec<&'static str>>,
}

impl Hall {
    fn take(&self, bytes: &[u8]) -> Reply {
        let one_less = |left: usize| left.checked_sub(1);
        let (set, fetch) = (Ordering::Relaxed, Ordering::Relaxed);
        if self.waits.fetch_update(set, fetch, one_less).is_ok() {
            return Reply::Refused(Abort::Barred(Barred::Spent));
        }
        let consignment = Consignment::decode(bytes).unwrap();
        let is = |step: Step| consignment == Consignment::new(commission(), step);
        if self.refuses.clone().is_some_and(is) {
            return Reply::Noted(Noted::Refused("no".to_owned()));
        }
        let part = Packed::plain(BODY);
        let known = [
            ("part", Step::Part(part.clone())),
            ("ready", Step::Ready),
            ("version", Step::Version),
            ("format", Step::Format),
        ];
        let (what, _) = known
            .into_iter()
            .find(|(_, step)| is(step.clone()))
            .unwrap();
        if what == "part" {
            *self.has_part.lock() = vec![part];
        }
        self.brought.lock().push(what);
        Reply::Noted(Noted::Taken)
    }
}

impl Shards for Hall {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(KNOWN)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Bft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        vec![Shard::whole(SpaceId::DEFAULT, KNOWN)]
    }

    fn known_as(&self, shard: ShardId) -> ShardId {
        assert_eq!(shard, KNOWN);
        SHARED
    }

    async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
        panic!("{call:?} was asked of whoever answers")
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(1)
    }

    async fn pause(&self, length: Duration) {
        assert_eq!(length, SHARE_AGAIN);
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        Some((1..=4).map(NodeId::new).collect())
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let Request::Shard(KNOWN, call) = request else {
            panic!("{request:?}");
        };
        if matches!(call, Call::Readiness(_)) {
            return Some(Reply::Readiness(Some(Readiness::Ready)));
        }
        if let Call::Parting(Parting::Lacking { app, .. }) = call {
            assert_eq!(app, Some(shop()));
            let is_there = !self.has_part.lock().is_empty();
            let lacked = if is_there { Vec::new() } else { lacked() };
            return Some(Reply::Parted(Parted::Lacking(lacked)));
        }
        let Call::Publish(Publishing::Delivery(bytes)) = call else {
            panic!("{call:?}");
        };
        let lie = self.lie.clone().filter(|_| node == NodeId::new(1));
        Some(lie.map_or_else(|| self.take(&bytes), Reply::Noted))
    }
}

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn lacked() -> Vec<Lacked> {
    vec![Lacked::new(Digest::component(BODY), None)]
}

fn bring(hall: &Hall, parts: &[Packed], debut: Debut) -> Result<Brought, Error> {
    let pass = Pass::new([7; 32]);
    let cargo = Cargo::new(
        (commission(), pass),
        (shop(), debut),
        Digest::component(BODY),
    );
    let cargo = cargo.with(parts);
    let bearer = Bearer::new(hall);
    let brought = bearer.bring(SpaceId::DEFAULT, &cargo).now_or_never();
    brought.expect("nothing to wait for")
}

fn parts() -> [Packed; 1] {
    [Packed::plain(BODY)]
}

#[test]
fn a_version_runs_once_two_members_say_so_of_each_step() {
    let hall = Hall::default();
    let lacking = Brought::Lacking(lacked());
    assert_eq!(bring(&hall, &[], Debut::Live), Ok(lacking));
    assert!(hall.brought.lock().is_empty(), "nothing without the parts");
    assert_eq!(bring(&hall, &parts(), Debut::Live), Ok(Brought::InPlace));
    let brought = std::mem::take(&mut *hall.brought.lock());
    let [part, twice @ ..] = brought.as_slice() else {
        panic!("{brought:?}");
    };
    assert_eq!(*part, "part", "one is brought it");
    assert_eq!(
        twice,
        [["ready"; 2], ["version"; 2], ["format"; 2]].concat()
    );
}

#[test]
fn a_candidate_leaves_the_format_as_it_is() {
    let hall = Hall::default();
    assert_eq!(bring(&hall, &parts(), Debut::Trial), Ok(Brought::InPlace));
    assert!(!hall.brought.lock().contains(&"format"), "none runs it yet");
}

#[test]
fn one_member_that_lies_changes_nothing() {
    for lie in [Noted::Taken, Noted::Refused("a lie".to_owned())] {
        let hall = Hall {
            lie: Some(lie.clone()),
            ..Hall::default()
        };
        let brought = bring(&hall, &parts(), Debut::Live);
        assert_eq!(brought, Ok(Brought::InPlace), "{lie:?}");
        let last = hall.brought.lock().last().copied();
        assert_eq!(last, Some("format"), "{lie:?}: an honest one has it");
    }
}

#[test]
fn what_the_shard_refuses_ends_it() {
    let part = Step::Part(Packed::plain(BODY));
    for step in [part, Step::Ready, Step::Version, Step::Format] {
        let hall = Hall {
            refuses: Some(step.clone()),
            ..Hall::default()
        };
        let brought = bring(&hall, &parts(), Debut::Live);
        assert_eq!(brought, Ok(Brought::Refused("no".to_owned())), "{step:?}");
    }
}

#[test]
fn a_space_that_used_up_its_share_is_waited_for() {
    let after = |waits| Hall {
        waits: AtomicUsize::new(waits),
        ..Hall::default()
    };
    let brought = bring(&after(SHARES), &parts(), Debut::Live);
    assert_eq!(brought, Ok(Brought::InPlace));
    let for_ever = bring(&after(usize::MAX), &parts(), Debut::Live);
    assert_eq!(for_ever, Err(Error::Uncertain), "but not for ever");
}

#[test]
fn an_app_for_a_pull_request_is_not_there_to_remove() {
    let hall = Hall::default();
    let app = shop();
    let bearer = Bearer::new(&hall);
    let closed = bearer.close(SpaceId::DEFAULT, (commission(), &app));
    let closed = closed.now_or_never().expect("nothing to wait for");
    let why = "on a shard that spaces share, no app runs for a pull request";
    assert_eq!(closed, Ok(Brought::Refused(why.to_owned())));
}
