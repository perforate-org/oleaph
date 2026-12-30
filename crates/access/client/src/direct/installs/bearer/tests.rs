//! Bringing versions to members that answer from memory, of which one may lie.

use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_jobs::{Ask, Contents, PublisherId, Right};
use oleaph_meta::{Assurance, Left};
use oleaph_shard::Shard;
use oleaph_storage::{Deadline, Editions, Manifest, Readiness, TxnId};
use parking_lot::Mutex;

use super::*;

const BODY: &[u8] = b"the next version";
const PASS: Pass = Pass::new([7; 32]);
/// The member that lies, if one does: the first to be asked.
const LIAR: u64 = 1;

/// What the member that lies says, whatever it is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lie {
    /// It says that its shard has all it needs.
    Whole,
    /// It says that its shard lacks everything.
    Lacking,
    /// It says that its shard takes nothing.
    Refused,
    /// It says nothing.
    Silent,
}

/// What a shard holds.
#[derive(Debug, Clone)]
struct Held {
    /// The pass that a version comes by, if one does.
    pass: Option<Pass>,
    part: Option<Packed>,
    kept: Editions,
}

/// Shards of four members each.
struct Committees {
    held: Mutex<BTreeMap<ShardId, Held>>,
    lie: Option<Lie>,
    /// Why no token is taken, if none is.
    distrusts: Option<&'static str>,
    /// Why no version is put in place, if none is.
    outruns: Option<&'static str>,
    /// What the honest members were brought.
    brought: Mutex<Vec<&'static str>>,
}

fn before() -> Digest {
    Digest::component(b"the version before")
}

fn body() -> Digest {
    Digest::component(BODY)
}

impl Committees {
    fn new(shards: u64) -> Self {
        let held = Held {
            pass: None,
            part: None,
            kept: Editions::new(before()),
        };
        let ids = (1..=shards).map(ShardId::new);
        Self {
            held: Mutex::new(ids.map(|id| (id, held.clone())).collect()),
            lie: None,
            distrusts: None,
            outruns: None,
            brought: Mutex::default(),
        }
    }

    fn lying(self, lie: Lie) -> Self {
        Self {
            lie: Some(lie),
            ..self
        }
    }

    fn all(debut: Debut, held: &mut Held) -> Noted {
        if held.part.is_none() {
            return Noted::Refused("a part is missing".to_owned());
        }
        held.pass = None;
        held.kept.take(body(), debut);
        Noted::Taken
    }

    fn answer(&self, held: &mut Held, asked: Publishing) -> Noted {
        if let Publishing::Lacking(pass) = asked {
            assert_eq!(Pass::new(pass), PASS);
            let lacked = std::iter::once(Lacked::new(body(), None));
            let lacked = lacked.filter(|_| held.part.is_none()).collect();
            return Noted::Lacking(held.pass.map(|_| lacked));
        }
        let Publishing::Delivery(bytes) = asked else {
            panic!("{asked:?} was asked");
        };
        let refused = |why: &str| Noted::Refused(why.to_owned());
        let (what, told) = match Delivery::decode(&bytes).unwrap() {
            Delivery::Token(commission) => {
                assert_eq!(commission, Box::new(self::commission()));
                held.pass = self.distrusts.is_none().then_some(PASS);
                ("token", self.distrusts.map_or(Noted::Taken, refused))
            }
            Delivery::Part(pass, part) => {
                assert_eq!((pass, &part), (PASS, &Packed::plain(BODY)));
                held.part = Some(part);
                ("part", Noted::Taken)
            }
            Delivery::Version(pass) => {
                assert_eq!(pass, PASS);
                let all = || Self::all(debut(), held);
                ("version", self.outruns.map_or_else(all, refused))
            }
            other => panic!("{other:?} was brought"),
        };
        self.brought.lock().push(what);
        told
    }

    /// Does `change` to what `shard` holds.
    fn at<T>(&self, shard: ShardId, change: impl FnOnce(&mut Held) -> T) -> T {
        change(self.held.lock().get_mut(&shard).unwrap())
    }
}

impl Shards for Committees {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::new(1))
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Bft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        let held = self.held.lock();
        held.keys()
            .map(|id| Shard::whole(SpaceId::DEFAULT, *id))
            .collect()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        assert!(matches!(call, Call::Editions(_)), "{call:?}");
        let kept = self.held.lock()[&shard].kept.clone();
        Some(Reply::Editions(Box::new(kept), Left::Nothing))
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(1)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        Some((1..=4).map(NodeId::new).collect())
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let Request::Shard(shard, call) = request else {
            panic!("{request:?}");
        };
        if call == Call::Readiness(body()) {
            return Some(Reply::Readiness(Some(Readiness::Ready)));
        }
        let Call::Publish(asked) = call else {
            panic!("{call:?}");
        };
        if let Some(lie) = self.lie.filter(|_| node == NodeId::new(LIAR)) {
            let lacked = Noted::Lacking(Some(match lie {
                Lie::Whole => Vec::new(),
                Lie::Lacking | Lie::Refused => vec![Lacked::new(body(), None)],
                Lie::Silent => return None,
            }));
            return Some(Reply::Noted(match (asked, lie) {
                (Publishing::Lacking(_), _) => lacked,
                (_, Lie::Refused) => Noted::Refused("a lie".to_owned()),
                _ => Noted::Taken,
            }));
        }
        Some(Reply::Noted(
            self.at(shard, |held| self.answer(held, asked)),
        ))
    }
}

/// How the versions of these tests come.
const fn debut() -> Debut {
    Debut::Live
}

fn commission() -> Commission {
    let contents = Contents::new(body().bytes().try_into().unwrap(), [0; 32]);
    let ask = Ask::new(PublisherId::new([1; 16]), Right::Live, contents, 1);
    Commission::new("token".to_owned(), None, ask, Manifest::of(BODY).0)
}

fn cargo() -> Cargo<'static> {
    let app = "shop".parse().unwrap();
    Cargo::new((commission(), PASS), (app, debut()), body())
}

fn bring(shards: &Committees, parts: &[Packed]) -> Result<Brought, Error> {
    let bearer = Bearer::new(shards);
    let bringing = cargo().with(parts);
    let brought = bearer.bring(SpaceId::DEFAULT, &bringing).now_or_never();
    brought.expect("nothing to wait for")
}

fn parts() -> [Packed; 1] {
    [Packed::plain(BODY)]
}

fn lacking() -> Brought {
    Brought::Lacking(vec![Lacked::new(body(), None)])
}

#[test]
fn a_version_goes_to_every_shard_once_none_lacks_a_part() {
    let shards = Committees::new(2);
    assert_eq!(bring(&shards, &[]), Ok(lacking()));
    assert_eq!(*shards.brought.lock(), ["token", "token"], "one to each");
    assert_eq!(bring(&shards, &parts()), Ok(Brought::InPlace));
    let brought = std::mem::take(&mut *shards.brought.lock());
    let count = |what| brought.iter().filter(|it| **it == what).count();
    assert_eq!([count("part"), count("version")], [2, 2], "one to each");
    for held in shards.held.lock().values() {
        assert_eq!(held.kept.live(), body());
    }
    assert_eq!(bring(&shards, &[]), Ok(Brought::InPlace), "again");
    assert!(shards.brought.lock().is_empty(), "nothing is brought then");
}

#[test]
fn one_member_that_lies_keeps_nothing_back() {
    for lie in [Lie::Whole, Lie::Lacking, Lie::Refused, Lie::Silent] {
        let shards = Committees::new(1).lying(lie);
        assert_eq!(bring(&shards, &[]), Ok(lacking()), "{lie:?}");
        assert_eq!(bring(&shards, &parts()), Ok(Brought::InPlace), "{lie:?}");
        assert_eq!(shards.held.lock()[&ShardId::new(1)].kept.live(), body());
    }
}

#[test]
fn a_token_that_no_shard_takes_brings_nothing() {
    for lie in [None, Some(Lie::Whole), Some(Lie::Lacking)] {
        let shards = Committees {
            distrusts: Some("expired"),
            lie,
            ..Committees::new(2)
        };
        let refused = Brought::Refused("expired".to_owned());
        assert_eq!(bring(&shards, &parts()), Ok(refused), "{lie:?}");
        assert!(!shards.brought.lock().contains(&"part"));
    }
}

#[test]
fn a_version_that_no_shard_puts_in_place_is_told_of() {
    let shards = Committees {
        outruns: Some("the live version changed"),
        ..Committees::new(1)
    };
    let refused = Brought::Refused("the live version changed".to_owned());
    assert_eq!(bring(&shards, &parts()), Ok(refused));
    assert!(shards.brought.lock().contains(&"version"));
}

#[test]
fn a_space_of_no_shards_takes_nothing() {
    let brought = bring(&Committees::new(0), &parts());
    assert_eq!(brought, Err(Error::Unmapped(SpaceId::DEFAULT)));
}

#[test]
fn a_candidate_is_there_once_it_is_kept() {
    let shards = Committees::new(1);
    let bearer = Bearer::new(&shards);
    let tried = Cargo {
        debut: Debut::Trial,
        ..cargo()
    };
    let has = || {
        let has = bearer.has(ShardId::new(1), &tried).now_or_never();
        has.expect("nothing to wait for")
    };
    assert_eq!(has(), Ok(false));
    let keep = |debut| {
        shards.at(ShardId::new(1), |held| {
            held.kept = Editions::new(before());
            held.kept.take(body(), debut);
        });
    };
    keep(Debut::Trial);
    assert_eq!(has(), Ok(true));
    let live = bearer.has(ShardId::new(1), &cargo()).now_or_never();
    assert_eq!(live, Some(Ok(false)), "it is not live by that");
    keep(Debut::Live);
    assert_eq!(has(), Ok(true), "more than was asked");
}

#[test]
fn what_shards_lack_is_told_once() {
    let [one, two, base, other] = [b"1", b"2", b"3", b"4"].map(|part| Digest::component(part));
    let alike = Lacked::new(one, Some(base));
    let unlike = [base, other].map(|base| Lacked::new(two, Some(base)));
    let mut told = united(&[
        vec![alike, unlike[0]],
        vec![alike, unlike[1]],
        vec![unlike[0]],
    ]);
    told.sort_by_key(|part| part.part() != one);
    assert_eq!(told, [alike, Lacked::new(two, None)]);
}
