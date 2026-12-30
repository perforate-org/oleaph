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
    /// The versions of the app, if it has it.
    kept: Option<Editions>,
    /// What it has of the app's data in a format of before.
    left: Left,
}

/// Shards of four members each.
struct Committees {
    held: Mutex<BTreeMap<ShardId, Held>>,
    lie: Option<Lie>,
    /// Why no token is taken, if none is.
    distrusts: Option<&'static str>,
    /// Why no version is put in place, if none is.
    outruns: Option<&'static str>,
    /// What no member answers when it is brought, if there is something.
    mute: Option<Delivery>,
    /// Why no version is kept to be tried, if none is.
    unread: Option<&'static str>,
    /// What the honest members were brought.
    brought: Mutex<Vec<&'static str>>,
    /// The shard of the app's first key.
    holder: u64,
    /// The shards whose honest members were told to put a version in place.
    told: Mutex<Vec<ShardId>>,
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
            kept: Some(Editions::new(before())),
            left: Left::Nothing,
        };
        let ids = (1..=shards).map(ShardId::new);
        Self {
            held: Mutex::new(ids.map(|id| (id, held.clone())).collect()),
            lie: None,
            distrusts: None,
            outruns: None,
            mute: None,
            unread: None,
            brought: Mutex::default(),
            holder: 1,
            told: Mutex::default(),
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
        if debut == Debut::Trial {
            held.pass = None;
        }
        if let Some(kept) = held.kept.as_mut() {
            kept.take(body(), debut);
        }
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
            Delivery::Token(commission) if *commission == closing() => {
                if let Some(why) = self.distrusts {
                    return Noted::Refused(why.to_owned());
                }
                held.kept = None;
                ("end", Noted::Taken)
            }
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
            Delivery::Trial(pass) => {
                assert_eq!(pass, PASS);
                let keep = || {
                    // The pass stays, by which it goes live.
                    let told = Self::all(Debut::Trial, held);
                    held.pass = Some(pass);
                    told
                };
                ("trial", self.unread.map_or_else(keep, refused))
            }
            Delivery::Format(pass) => {
                assert_eq!(pass, PASS);
                let went = held.pass.take().is_some();
                let told = if went {
                    Noted::Taken
                } else {
                    refused("no pass")
                };
                ("format", told)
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
        Some(ShardId::new(self.holder))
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
        let Held { kept, left, .. } = self.held.lock()[&shard].clone();
        Some(kept.map_or(Reply::Refused(Abort::Uninstalled), |kept| {
            Reply::Editions(Box::new(kept), left)
        }))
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
        let mute = self.mute.as_ref().map(|it| it.encode().unwrap());
        if mute.map(Publishing::Delivery) == Some(asked.clone()) {
            return None;
        }
        let told = self.at(shard, |held| self.answer(held, asked.clone()));
        if asked == Publishing::Delivery(Delivery::Version(PASS).encode().unwrap()) {
            self.told.lock().push(shard);
        }
        Some(Reply::Noted(told))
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

/// The token of a job that closes the pull request that the app is for.
fn closing() -> Commission {
    let ask = Ask::new(
        PublisherId::new([1; 16]),
        Right::Closing(7),
        Contents::NONE,
        0,
    );
    Commission::bare("token".to_owned(), None, ask)
}

fn app() -> AppName {
    "shop".parse().unwrap()
}

fn cargo() -> Cargo<'static> {
    Cargo::new((commission(), PASS), (app(), debut()), body())
}

fn bring(shards: &Committees, parts: &[Packed]) -> Result<Brought, Error> {
    let bearer = Bearer::new(shards);
    let bringing = cargo().with(parts);
    let brought = bearer.bring(SpaceId::DEFAULT, &bringing).now_or_never();
    brought.expect("nothing to wait for")
}

fn close(shards: &Committees) -> Result<Brought, Error> {
    let bearer = Bearer::new(shards);
    let app = app();
    let closed = bearer.close(SpaceId::DEFAULT, (closing(), &app));
    closed.now_or_never().expect("nothing to wait for")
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
        assert_eq!(held.kept.as_ref().unwrap().live(), body());
    }
    let on = |what| brought.iter().rposition(|it| *it == what);
    let format = brought.iter().position(|it| *it == "format");
    assert!(on("version") < format, "all run it before one goes on");
    assert_eq!(count("trial"), 0, "no data of before is left");
    // Of four, two say it alike of each shard, as one may lie.
    assert_eq!(count("format"), 4);
    assert_eq!(bring(&shards, &[]), Ok(Brought::InPlace), "again");
    let again = std::mem::take(&mut *shards.brought.lock());
    assert_eq!(
        again,
        ["token", "format"].repeat(4),
        "one may have broken off"
    );
}

/// Two shards, of which the second has some of the app's data in a format of
/// before.
fn rewriting() -> Committees {
    let shards = Committees::new(2);
    shards.at(ShardId::new(2), |held| held.left = Left::Some);
    shards
}

#[test]
fn a_version_is_tried_on_each_shard_first_if_one_may_not_read_the_data() {
    let shards = rewriting();
    assert_eq!(bring(&shards, &parts()), Ok(Brought::InPlace));
    let brought = std::mem::take(&mut *shards.brought.lock());
    let steps = brought
        .into_iter()
        .filter(|it| !["token", "part"].contains(it));
    let expected = [["trial"; 2], ["version"; 2], ["format"; 2], ["format"; 2]];
    assert!(steps.eq(expected.concat()));
}

#[test]
fn a_version_that_does_not_read_the_data_of_a_shard_runs_on_none() {
    let shards = Committees {
        unread: Some("it does not read format 2"),
        ..rewriting()
    };
    let refused = Brought::Refused("it does not read format 2".to_owned());
    assert_eq!(bring(&shards, &parts()), Ok(refused));
    assert!(!shards.brought.lock().contains(&"version"), "none runs it");
}

#[test]
fn a_shard_whose_members_do_not_answer_may_have_yet_to_go_on() {
    let shards = Committees {
        mute: Some(Delivery::Format(PASS)),
        ..Committees::new(1)
    };
    assert_eq!(bring(&shards, &parts()), Err(Error::Uncertain));
}

#[test]
fn a_candidate_changes_no_format() {
    let shards = rewriting();
    let tried = Cargo {
        debut: Debut::Trial,
        ..cargo()
    };
    let parts = parts();
    let bearer = Bearer::new(&shards);
    let cargo = tried.with(&parts);
    let brought = bearer.bring(SpaceId::DEFAULT, &cargo);
    assert_eq!(brought.now_or_never(), Some(Ok(Brought::InPlace)));
    let taken = std::mem::take(&mut *shards.brought.lock());
    let is_apart = |it: &&str| ["trial", "format"].contains(it);
    assert!(!taken.iter().any(is_apart), "{taken:?}");
}

#[test]
fn one_member_that_lies_keeps_nothing_back() {
    for lie in [Lie::Whole, Lie::Lacking, Lie::Refused, Lie::Silent] {
        let shards = Committees::new(1).lying(lie);
        assert_eq!(bring(&shards, &[]), Ok(lacking()), "{lie:?}");
        assert_eq!(bring(&shards, &parts()), Ok(Brought::InPlace), "{lie:?}");
        let kept = shards.at(ShardId::new(1), |held| held.kept.clone());
        assert_eq!(kept.unwrap().live(), body());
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
fn the_shard_that_sets_an_app_up_is_told_of_its_version_first() {
    let on = |debut, outruns| {
        let shards = Committees {
            holder: 2,
            outruns,
            ..Committees::new(3)
        };
        let cargo = Cargo { debut, ..cargo() };
        let parts = parts();
        let cargo = cargo.with(&parts);
        let bearer = Bearer::new(&shards);
        let brought = bearer.bring(SpaceId::DEFAULT, &cargo);
        let brought = brought.now_or_never().expect("nothing to wait for");
        let mut told: Vec<_> = shards.told.lock().iter().map(|shard| shard.get()).collect();
        told.dedup();
        (brought, told)
    };
    let everywhere = |told| (Ok(Brought::InPlace), told);
    assert_eq!(on(Debut::Live, None), everywhere(vec![2, 1, 3]));
    assert_eq!(
        on(Debut::Trial, None),
        everywhere(vec![1, 2, 3]),
        "no setup"
    );
    let failed = "the app's setup failed: no currency";
    let refused = Ok(Brought::Refused(failed.to_owned()));
    assert_eq!(
        on(Debut::Live, Some(failed)),
        (refused, vec![2]),
        "no other"
    );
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
        let has = bearer
            .is_at(ShardId::new(1), Goal::Placed(&tried))
            .now_or_never();
        has.expect("nothing to wait for")
    };
    assert_eq!(has(), Ok(false));
    let keep = |debut| {
        shards.at(ShardId::new(1), |held| {
            let mut kept = Editions::new(before());
            kept.take(body(), debut);
            held.kept = Some(kept);
        });
    };
    keep(Debut::Trial);
    assert_eq!(has(), Ok(true));
    let live = bearer
        .is_at(ShardId::new(1), Goal::Placed(&cargo()))
        .now_or_never();
    assert_eq!(live, Some(Ok(false)), "it is not live by that");
    keep(Debut::Live);
    assert_eq!(has(), Ok(true), "more than was asked");
}

#[test]
fn every_shard_removes_what_a_token_closes() {
    for lie in [
        None,
        Some(Lie::Whole),
        Some(Lie::Refused),
        Some(Lie::Silent),
    ] {
        let shards = Committees {
            lie,
            ..Committees::new(2)
        };
        assert_eq!(close(&shards), Ok(Brought::InPlace), "{lie:?}");
        assert_eq!(std::mem::take(&mut *shards.brought.lock()), ["end", "end"]);
        assert_eq!(close(&shards), Ok(Brought::InPlace), "again");
        assert!(shards.brought.lock().is_empty(), "nothing is brought then");
    }
    let refusing = Committees {
        distrusts: Some("expired"),
        ..Committees::new(1)
    };
    let refused = Brought::Refused("expired".to_owned());
    assert_eq!(close(&refusing), Ok(refused));
    let unmapped = Err(Error::Unmapped(SpaceId::DEFAULT));
    assert_eq!(close(&Committees::new(0)), unmapped);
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
