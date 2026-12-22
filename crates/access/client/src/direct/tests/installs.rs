//! What a controller tells the shards of a Byzantine fault tolerant
//! namespace, against shards that answer from a script.

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Command, Digest, Fuel, Install, Limits, Outcome, Sizes, Version, Writers};
use parking_lot::Mutex;

use super::{Scripted, TRIES};
use crate::direct::installs::Controller;
use crate::remote::{Call, Reply};
use crate::shards::Error;

/// A shard that applied an install.
fn applied() -> Reply {
    Reply::Applied(Outcome::Committed(Version::new(1)))
}

/// Shards of a Byzantine fault tolerant namespace, as each look finds
/// them, which answer `replies`.
fn committees(looks: &[&[u64]], replies: Vec<Reply>) -> Scripted {
    let looks = looks.iter().map(|ids| {
        ids.iter()
            .map(|id| Shard::whole(NamespaceId::DEFAULT, ShardId::new(*id)))
            .chain([Shard::whole(NamespaceId::new(9), ShardId::new(99))])
            .collect()
    });
    Scripted {
        assurance: Some(Assurance::Bft),
        looks: Mutex::new(looks.collect()),
        ..Scripted::new(replies)
    }
}

/// What installing `install` came to, and which shard was told what.
fn installing(
    shards: &Scripted,
    install: &Install,
) -> (Result<(), Error>, Vec<(ShardId, Install)>) {
    let ended = Controller::new(shards)
        .install(NamespaceId::DEFAULT, install)
        .now_or_never()
        .expect("ends");
    let calls = std::mem::take(&mut *shards.calls.lock());
    let steps = calls.into_iter().filter_map(|call| match call {
        Call::Propose(Command::Install(step)) => Some(step),
        Call::Begin | _ => None,
    });
    let told = std::mem::take(&mut *shards.asked.lock());
    (ended, told.into_iter().zip(steps).collect())
}

#[test]
fn a_body_goes_to_every_shard_in_parts() {
    let app = || "shop".parse().unwrap();
    let body: Vec<u8> = [vec![1; Install::PART], vec![2; 3]].concat();
    let steps = [
        Install::Part(vec![1; Install::PART]),
        Install::Part(vec![2; 3]),
        Install::Assembly {
            app: app(),
            parts: vec![
                Digest::component(&vec![1; Install::PART]),
                Digest::component(&[2; 3]),
            ],
        },
    ];
    let on = |shard| steps.clone().map(|step| (ShardId::new(shard), step));
    // The second shard split off the first before the first was told.
    let shards = committees(&[&[1], &[1, 2], &[1, 2]], vec![applied(); 6]);
    let install = Install::App { app: app(), body };
    let (ended, told) = installing(&shards, &install);
    assert_eq!(ended, Ok(()), "installed");
    assert!(told == [on(1), on(2)].concat(), "{} steps", told.len());
}

#[test]
fn an_install_whose_end_is_not_told_starts_over() {
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let lost = Reply::Discarded(None);
    let replies = vec![applied(), lost, applied(), applied()];
    let (ended, told) = installing(&committees(&[&[1], &[1]], replies), &install);
    assert_eq!(ended, Ok(()), "in the end");
    let steps = told.iter().map(|(_, step)| step).collect::<Vec<_>>();
    let parted = Install::in_parts("shop".parse().unwrap(), b"body");
    assert_eq!(steps, [&parted[0], &parted[1], &parted[0], &parted[1]]);
}

#[test]
fn an_install_whose_end_is_never_told_is_given_up_on() {
    let fuel = Install::Fuel(Fuel::new(5));
    let shards = committees(&[&[1]], vec![Reply::Discarded(None); TRIES + 1]);
    let (ended, told) = installing(&shards, &fuel);
    assert_eq!(ended, Err(Error::Uncertain), "given up on");
    assert_eq!(told.len(), TRIES, "tries");
}

#[test]
fn an_install_a_shard_refuses_is_not_tried_again() {
    let install = Install::Writers(Writers::Apps);
    let refused = Reply::Failed("the sender may not write to the shard".to_owned());
    let shards = committees(&[&[1, 2]], vec![refused, applied()]);
    let (ended, told) = installing(&shards, &install);
    assert!(matches!(ended, Err(Error::Failed(_))), "{ended:?}");
    assert_eq!(told, [(ShardId::new(1), install)], "nothing after");
}

#[test]
fn a_namespace_that_is_not_bft_or_has_no_shards_is_told_nothing() {
    let fuel = Install::Fuel(Fuel::new(5));
    let whole = NamespaceId::DEFAULT;
    for (shards, error) in [
        (Scripted::new([applied()]), Error::Recorded(whole)),
        (committees(&[&[]], vec![applied()]), Error::Unmapped(whole)),
    ] {
        assert_eq!(installing(&shards, &fuel), (Err(error), Vec::new()));
    }
}

#[test]
fn what_a_bft_shard_would_not_heed_is_not_told() {
    let app = "shop".parse().unwrap();
    let limits = Limits::NONE;
    for install in [
        Install::Limits { app, limits },
        Install::Sizes(Sizes::DEFAULT),
    ] {
        let shards = committees(&[&[1], &[1]], vec![applied()]);
        let (ended, told) = installing(&shards, &install);
        assert!(matches!(ended, Err(Error::Failed(_))), "{ended:?}");
        assert_eq!(told, [], "{install:?}");
    }
}
