//! What a controller tells the shards of a version that some people get first.

use oleaph_rollout::{Plan, Rollout, Underway};
use oleaph_shard::Epoch;
use oleaph_storage::{AppName, Barred, Deadline, End, Span, Steer};

use super::*;

fn plan() -> Plan {
    "5% 1m, 50% 1m".parse().unwrap()
}

fn digest() -> Digest {
    Digest::component(b"new")
}

/// The version that it sets out from.
fn old() -> Digest {
    Digest::component(b"old")
}

/// Those of `shards`, where everybody gets `lives`, one on each.
fn running(mut shards: Scripted, lives: &[Digest]) -> Scripted {
    let runs = |live: &Digest| Reply::Editions(Box::new(Editions::new(*live)), Left::Nothing);
    shards.data = Some(Data {
        kept: Mutex::new(lives.iter().map(runs).collect()),
        ..Data::default()
    });
    shards
}

/// The version of the number `turn`, at the step `nth`.
fn at(turn: u64, nth: u8) -> Rollout {
    let underway = Underway::new(plan(), Deadline::ZERO).unwrap();
    let mut rollout = Rollout::new(turn, (digest(), old()), underway);
    for before in 0..nth {
        assert!(rollout.go_on(before, Deadline::ZERO).is_ok());
    }
    rollout
}

fn has(rollout: Option<Rollout>) -> Reply {
    Reply::Rollout(rollout.map(Box::new))
}

/// What a shard was told, and which.
fn told(shards: &Scripted) -> Vec<(ShardId, Steer)> {
    let calls = std::mem::take(&mut *shards.calls.lock());
    let asked = std::mem::take(&mut *shards.asked.lock());
    let told = asked.into_iter().zip(calls);
    let steers = told.filter_map(|(shard, call)| {
        let Call::Propose(Command::Install(Install::Steer { app, steer })) = call else {
            return None;
        };
        assert_eq!(app, shop());
        Some((shard, steer))
    });
    steers.collect()
}

fn shop() -> AppName {
    crate::fixture::shop()
}

fn steering(shards: &Scripted, steer: &Steer) -> Result<(), Error> {
    let steering = Controller::new(shards);
    let app = shop();
    let ended = steering.steer(SpaceId::DEFAULT, &app, steer);
    ended.now_or_never().expect("ends")
}

#[test]
fn a_version_sets_out_on_every_shard_as_one_later_than_any() {
    let begin = Steer::Begin {
        turn: 8,
        digest: digest(),
        base: old(),
        plan: plan(),
    };
    let replies = vec![
        has(Some(at(4, 2))),
        has(Some(at(7, 1))),
        // One shard after another is told.
        has(Some(at(4, 2))),
        applied(),
        has(Some(at(7, 1))),
        applied(),
    ];
    let shards = committees(&[[1, 2].as_slice(); 5], replies);
    // One gave the last one to everybody, and the other not yet.
    let shards = running(shards, &[digest(), old()]);
    let turn = Controller::new(&shards)
        .begin(SpaceId::DEFAULT, &shop(), (digest(), plan()))
        .now_or_never()
        .expect("ends");
    assert_eq!(turn, Ok(8));
    let on = |shard| (ShardId::new(shard), begin.clone());
    assert_eq!(told(&shards), [on(1), on(2)]);
}

#[test]
fn the_first_version_of_a_space_that_is_not_there_does_not_set_out() {
    let shards = committees(&[&[], &[1]], Vec::new());
    let turn = Controller::new(&shards)
        .begin(SpaceId::DEFAULT, &shop(), (digest(), plan()))
        .now_or_never()
        .expect("ends");
    assert_eq!(turn, Err(Error::Unmapped(SpaceId::DEFAULT)));
    let ended = steering(&committees(&[&[]], Vec::new()), &Steer::Stop(1));
    assert_eq!(ended, Err(Error::Unmapped(SpaceId::DEFAULT)));
}

#[test]
fn a_shard_that_did_it_is_not_told_and_one_that_may_not_have_is_told_again() {
    let next = Steer::Next { turn: 3, nth: 0 };
    let replies = vec![
        has(Some(at(3, 1))),
        has(Some(at(3, 0))),
        Reply::Discarded(None),
        has(Some(at(3, 0))),
        Reply::Discarded(None),
        has(Some(at(3, 1))),
    ];
    let shards = committees(&[[1, 2].as_slice(); 3], replies);
    assert_eq!(steering(&shards, &next), Ok(()));
    let to_two = (ShardId::new(2), next.clone());
    assert_eq!(told(&shards), [to_two.clone(), to_two]);

    let refused = Reply::Failed("it is on its way no more".to_owned());
    let refusing = committees(&[[1, 2].as_slice(); 3], vec![has(Some(at(4, 0))), refused]);
    let ended = steering(&refusing, &next);
    assert!(matches!(ended, Err(Error::Failed(_))), "{ended:?}");
    assert_eq!(told(&refusing), [(ShardId::new(1), next)], "nothing after");
}

#[test]
fn a_shard_that_did_it_by_itself_meanwhile_need_not_take_it() {
    let stop = Steer::Stop(3);
    let refused = Abort::Barred(Barred::Unallowed);
    let mut stopped = at(3, 1);
    let _was = stopped.stop();
    let meanwhile = |then: Rollout| {
        let taken = Reply::Applied(Outcome::Aborted(refused.clone()));
        let replies = vec![has(Some(at(3, 1))), taken, has(Some(then))];
        let shards = committees(&[[1].as_slice(); 3], replies);
        let ended = steering(&shards, &stop);
        assert_eq!(told(&shards), [(ShardId::new(1), stop.clone())], "once");
        ended
    };
    assert_eq!(meanwhile(stopped), Ok(()));
    let ended = meanwhile(at(3, 1));
    assert_eq!(ended, Err(Error::Refused(refused.clone())), "it goes on");
}

#[test]
fn a_member_sees_the_other_shards_of_its_space() {
    let here = &Shard::whole(SpaceId::DEFAULT, ShardId::new(2));
    let elsewhere = |member: &Shard, looks: &[&[u64]], replies| {
        let shards = committees(looks, replies);
        let seen = Controller::new(&shards)
            .elsewhere(member, &shop())
            .now_or_never()
            .expect("ends");
        (seen, std::mem::take(&mut *shards.asked.lock()))
    };
    let replies = vec![has(Some(at(3, 1))), Reply::NoReplica];
    let (seen, asked) = elsewhere(here, &[&[1, 2, 3]], replies);
    assert_eq!(seen, Ok(vec![Some(at(3, 1)), None]), "one tells nothing");
    assert_eq!(asked, [ShardId::new(1), ShardId::new(3)]);
    assert_eq!(elsewhere(here, &[&[2]], Vec::new()).0, Ok(Vec::new()));
    let unmapped = Err(Error::Unmapped(SpaceId::DEFAULT));
    assert_eq!(
        elsewhere(here, &[&[1, 3]], Vec::new()).0,
        unmapped,
        "nor itself"
    );
    let left = Span::new("", End::Before(b"m".to_vec())).unwrap();
    let split = Shard::new(SpaceId::DEFAULT, ShardId::new(2), left, Epoch::ZERO);
    let stale = elsewhere(&split, &[&[2]], Vec::new()).0;
    assert_eq!(stale, unmapped, "another holds what it held");
}
