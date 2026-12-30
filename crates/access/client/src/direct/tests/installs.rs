//! What a controller tells the shards of a Byzantine fault tolerant
//! space, against shards that answer from a script.

use std::collections::VecDeque;

use futures_util::FutureExt as _;
use oleaph_changes::History;
use oleaph_consensus::NodeId;
use oleaph_data::Format;
use oleaph_jobs::PublisherId;
use oleaph_meta::{Assurance, Left, Standing};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Barred, Command, Debut, Digest, Editions, Fuel, Install, Lacked, Limits, Manifest,
    Outcome, Packed, Readiness, Sizes, Version, Writers,
};
use parking_lot::Mutex;

use super::{Scripted, TRIES, misrouted};
use crate::direct::installs::{Controller, SHARES};
use crate::remote::{Call, Noted, Parted, Publishing, Reply};
use crate::shards::Error;

/// What shards tell of the data of an app, apart from the other calls.
#[derive(Default)]
pub(super) struct Data {
    /// What each call for the versions kept is answered in turn, the last for
    /// good: that there are none without any.
    kept: Mutex<VecDeque<Reply>>,
    /// Those calls, and the changes of format, which apply.
    calls: Mutex<Vec<(ShardId, Call)>>,
}

impl Data {
    /// The answer to `call` on `shard`, if it is about the data of an app.
    pub(super) fn answer(&self, shard: ShardId, call: &Call) -> Option<Reply> {
        let reply = match call {
            Call::Editions(_) => {
                let mut kept = self.kept.lock();
                let next = if kept.len() > 1 {
                    kept.pop_front()
                } else {
                    kept.front().cloned()
                };
                next.unwrap_or(Reply::Refused(Abort::Uninstalled))
            }
            Call::Propose(Command::Install(Install::Format { .. })) => {
                Reply::Applied(Outcome::Committed(Version::new(1)))
            }
            Call::Begin | _ => return None,
        };
        self.calls.lock().push((shard, call.clone()));
        Some(reply)
    }
}

/// A shard that applied an install.
fn applied() -> Reply {
    Reply::Applied(Outcome::Committed(Version::new(1)))
}

/// Shards of a Byzantine fault tolerant space, as each look finds
/// them, the last for good, which answer `replies` but tell of an app's data
/// apart.
fn committees(looks: &[&[u64]], replies: Vec<Reply>) -> Scripted {
    // What an app keeps is asked for first.
    let (first, last) = (looks.first(), looks.last());
    let each = first.into_iter().chain(looks);
    let found = each.chain(last.into_iter().cycle().take(16)).map(|ids| {
        ids.iter()
            .map(|id| Shard::whole(SpaceId::DEFAULT, ShardId::new(*id)))
            .chain([Shard::whole(SpaceId::new(9), ShardId::new(99))])
            .collect()
    });
    Scripted {
        assurance: Some(Assurance::Bft),
        looks: Mutex::new(found.collect()),
        data: Some(Data::default()),
        ..Scripted::new(replies)
    }
}

/// What installing `install` came to, and which shard was told what.
fn installing(
    shards: &Scripted,
    install: &Install,
) -> (Result<(), Error>, Vec<(ShardId, Install)>) {
    let ended = Controller::new(shards)
        .install(SpaceId::DEFAULT, install)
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
    let body: Vec<u8> = [vec![1; Packed::PART], vec![2; 3]].concat();
    let parts = vec![
        Digest::component(&vec![1; Packed::PART]),
        Digest::component(&[2; 3]),
    ];
    let manifest = Manifest::new(Digest::component(&body), parts);
    let steps = [
        Install::Part(Packed::new(&vec![1; Packed::PART])),
        Install::Part(Packed::new(&[2; 3])),
        Install::Preparation(manifest.clone()),
        Install::Assembly {
            app: app(),
            debut: Debut::Live,
            manifest,
        },
    ];
    let on = |shard| steps.clone().map(|step| (ShardId::new(shard), step));
    // The second shard split off the first before the first was told.
    let shards = committees(&[&[1], &[1, 2], &[1, 2]], vec![applied(); 8]);
    let install = Install::App { app: app(), body };
    let (ended, told) = installing(&shards, &install);
    assert_eq!(ended, Ok(()), "installed");
    assert!(told == [on(1), on(2)].concat(), "{} steps", told.len());
}

#[test]
fn an_app_goes_first_to_the_shard_that_sets_it_up() {
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let on = |second: &'static [u8], replies: Vec<Reply>, change: &Install| {
        let shards = Scripted {
            second: Some(second),
            ..committees(&[&[1, 2], &[1, 2], &[1, 2]], replies)
        };
        let (ended, told) = installing(&shards, change);
        let mut on: Vec<_> = told.into_iter().map(|(shard, _)| shard.get()).collect();
        on.dedup();
        (ended, on)
    };
    let told = vec![applied(); 6];
    assert_eq!(on(b"app/", told.clone(), &install), (Ok(()), vec![2, 1]));
    assert_eq!(on(b"b", told.clone(), &install), (Ok(()), vec![1, 2]));
    let trial = Install::Trial {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let tried = on(b"app/", told, &trial);
    assert_eq!(tried, (Ok(()), vec![1, 2]), "no setup");

    let failed = Abort::Unstarted(b"no currency".to_vec());
    let aborted = Reply::Applied(Outcome::Aborted(failed.clone()));
    let replies = vec![applied(), applied(), aborted, applied()];
    let refused = on(b"app/", replies, &install);
    assert_eq!(refused, (Err(Error::Refused(failed)), vec![2]), "no other");
}

#[test]
fn a_setup_that_a_full_height_holds_back_is_asked_for_again() {
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let crowded = Reply::Applied(Outcome::Aborted(Abort::Crowded));
    let mut replies = vec![applied(); 6];
    replies[2] = crowded;
    let (ended, told) = installing(&committees(&[&[1], &[1]], replies), &install);
    assert_eq!(ended, Ok(()));
    assert_eq!(told.len(), 6, "its parts too");
}

#[test]
fn an_install_whose_end_is_not_told_starts_over() {
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let lost = Reply::Discarded(None);
    let replies = vec![applied(), lost, applied(), applied(), applied()];
    let (ended, told) = installing(&committees(&[&[1], &[1]], replies), &install);
    assert_eq!(ended, Ok(()), "in the end");
    let steps = told.iter().map(|(_, step)| step).collect::<Vec<_>>();
    let [part, ready, assembly] = &steps_of(&[b"body"], &[b"body"]);
    assert_eq!(steps, [part, ready, part, ready, assembly]);
}

#[test]
fn a_version_to_try_goes_in_parts_too_and_is_told_as_such() {
    let install = Install::Trial {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let shards = committees(&[&[1], &[1]], vec![applied(); 3]);
    let (ended, told) = installing(&shards, &install);
    assert_eq!(ended, Ok(()));
    let steps = told.into_iter().map(|(_, step)| step).collect::<Vec<_>>();
    let [part, ready, assembly] = steps_of(&[b"body"], &[b"body"]);
    let Install::Assembly { app, manifest, .. } = assembly else {
        panic!("{assembly:?}");
    };
    let debut = Debut::Trial;
    let tried = Install::Assembly {
        app,
        debut,
        manifest,
    };
    assert_eq!(steps, [part, ready, tried]);
}

/// The digest of each of `parts`.
fn digests(parts: &[&[u8]]) -> Vec<Digest> {
    parts.iter().map(|part| Digest::component(part)).collect()
}

/// That `parts` are lacking, with nothing to pack them over.
fn whole(parts: &[&[u8]]) -> Vec<Lacked> {
    let digests = digests(parts).into_iter();
    digests.map(|part| Lacked::new(part, None)).collect()
}

/// What a controller tells of the shop's body of `parts`, of which it sends
/// `sent`.
fn steps_of<const N: usize>(parts: &[&[u8]], sent: &[&[u8]]) -> [Install; N] {
    let manifest = Manifest::new(Digest::component(&parts.concat()), digests(parts));
    let sent = sent.iter().map(|part| Install::Part(Packed::new(part)));
    let app = "shop".parse().unwrap();
    let ends = [
        Install::Preparation(manifest.clone()),
        Install::Assembly {
            app,
            debut: Debut::Live,
            manifest,
        },
    ];
    let steps: Vec<_> = sent.chain(ends).collect();
    steps.try_into().unwrap()
}

/// What a controller told a shard of a body of three parts, the first and
/// the last alike, whose members say they lack `says`, and which answered
/// `replies`.
fn sparing(says: &[Reply], replies: Vec<Reply>) -> (Result<(), Error>, Vec<Install>) {
    let shards = Scripted {
        lacking: Some((1..).map(NodeId::new).zip(says.iter().cloned()).collect()),
        readiness: Some(
            (1..=4)
                .map(|id| {
                    let ready = Reply::Readiness(Some(Readiness::Ready));
                    (NodeId::new(id), Mutex::new([ready].into()))
                })
                .collect(),
        ),
        ..committees(&[&[1], &[1]], replies)
    };
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: [ONE, TWO, ONE].concat(),
    };
    let (ended, told) = installing(&shards, &install);
    (ended, told.into_iter().map(|(_, step)| step).collect())
}

const ONE: &[u8] = &[1; Packed::PART];
const TWO: &[u8] = &[2; Packed::PART];

#[test]
fn a_shard_is_sent_only_the_parts_it_lacks() {
    let body = &[ONE, TWO, ONE];
    let lacks = |parts: &[&[u8]]| Reply::Parted(Parted::Lacking(whole(parts)));
    let told = |says: &[Reply]| {
        let (ended, told) = sparing(says, vec![applied(); 5]);
        assert_eq!(ended, Ok(()));
        told
    };
    assert_eq!(told(&[lacks(&[TWO])]), steps_of::<3>(body, &[TWO]));
    assert_eq!(told(&[lacks(&[])]), steps_of::<2>(body, &[]), "none");
    let every = steps_of::<4>(body, &[ONE, TWO]);
    assert_eq!(told(&[lacks(body)]), every, "each once");
    assert_eq!(told(&[]), every, "when none answers");
    assert_eq!(
        told(&[Reply::NoReplica, lacks(&[TWO])]),
        steps_of::<3>(body, &[TWO]),
        "as the next member says"
    );
}

#[test]
fn a_shard_that_lacks_more_than_a_member_says_is_sent_the_rest() {
    let body = &[ONE, TWO, ONE];
    let refused = || Reply::Failed("no part is held".to_owned());
    let says = |parts: &[&[u8]]| [Reply::Parted(Parted::Lacking(whole(parts)))];
    let [two, ready, assembly] = steps_of(body, &[TWO]);
    let [one, _, _] = steps_of(body, &[ONE]);
    let again = [two, ready.clone(), one, ready, assembly];
    let taken = vec![applied(), refused(), applied(), applied(), applied()];
    assert_eq!(sparing(&says(&[TWO]), taken), (Ok(()), again.to_vec()));
    // How many steps go before it gives up.
    let given_up = |lacked: &[&[u8]], replies: Vec<Reply>| {
        let (ended, told) = sparing(&says(lacked), replies);
        assert!(matches!(ended, Err(Error::Failed(_))), "{ended:?}");
        told.len()
    };
    let twice = vec![applied(), refused(), applied(), refused()];
    assert_eq!(given_up(&[TWO], twice), 4, "sent the rest once only");
    let refusing = vec![applied(), applied(), refused()];
    assert_eq!(given_up(body, refusing), 3, "nothing more to send");
}

#[test]
fn a_part_goes_over_the_one_it_replaces_if_a_member_gives_it() {
    // It packs badly, so that one over it is worth it.
    let mut state = 1_u32;
    let before: Vec<u8> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    })
    .take(1_000)
    .collect();
    let body = [&before[1..], b"next"].concat();
    let [part, base] = [&body, &before].map(|part| Digest::component(part));
    let sent = |parts: &[(Digest, Packed)], replies: Vec<Reply>| {
        let member = NodeId::new(1);
        let ready = Reply::Readiness(Some(Readiness::Ready));
        let lacked = Reply::Parted(Parted::Lacking(vec![Lacked::new(part, Some(base))]));
        let shards = Scripted {
            lacking: Some([(member, lacked)].into()),
            parts: parts.iter().cloned().collect(),
            readiness: Some([(member, Mutex::new([ready].into()))].into()),
            ..committees(&[&[1], &[1]], replies)
        };
        let install = Install::App {
            app: "shop".parse().unwrap(),
            body: body.clone(),
        };
        let (ended, told) = installing(&shards, &install);
        assert_eq!(ended, Ok(()));
        let mut bases = Vec::new();
        for (_, step) in told {
            if let Install::Part(packed) = step {
                bases.push(packed.base());
            }
        }
        bases
    };
    let held = [(base, Packed::new(&before))];
    assert_eq!(sent(&held, vec![applied(); 3]), [Some(base)]);
    assert_eq!(sent(&[], vec![applied(); 3]), [None], "none gives it");
    // The shard may have dropped it since: then the part goes whole.
    let refused = Reply::Failed("what a part is packed over is not held".to_owned());
    let replies = vec![refused, applied(), applied(), applied()];
    assert_eq!(sent(&held, replies), [Some(base), None]);
}

/// A member's answer to how ready it is.
const fn says(readiness: Readiness) -> Reply {
    Reply::Readiness(Some(readiness))
}

/// What installing an app's body came to on one shard whose members say
/// each look what `members` has them say: whether the shard switched, and
/// how many times the controller waited.
fn switching(members: &[&[Reply]]) -> (Result<(), Error>, bool, usize) {
    let readiness = members.iter().zip(1..).map(|(says, id)| {
        let says = Mutex::new(says.iter().cloned().collect());
        (NodeId::new(id), says)
    });
    let shards = Scripted {
        readiness: Some(readiness.collect()),
        ..committees(&[&[1], &[1]], vec![applied(); 3])
    };
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: b"body".to_vec(),
    };
    let ended = Controller::new(&shards)
        .install(SpaceId::DEFAULT, &install)
        .now_or_never()
        .expect("ends");
    let calls = shards.calls.lock();
    let asked = Call::Readiness(Digest::component(b"body"));
    let asks = calls
        .iter()
        .filter(|call| matches!(call, Call::Readiness(_)));
    assert!(asks.clone().count() > 0 && asks.clone().all(|call| *call == asked));
    let switched = matches!(
        calls.last(),
        Some(Call::Propose(Command::Install(Install::Assembly { .. })))
    );
    drop(calls);
    let waited = shards.pauses.lock().len();
    (ended, switched, waited)
}

#[test]
fn a_shard_switches_once_its_members_are_ready() {
    let (ready, slow) = (says(Readiness::Ready), says(Readiness::Preparing));
    let behind = Reply::Readiness(None);
    let coming = [behind, slow.clone(), ready.clone()];
    let ready = [ready];
    assert_eq!(
        switching(&[&ready, &ready, &ready, &ready]),
        (Ok(()), true, 0),
        "at once"
    );
    assert_eq!(
        switching(&[&ready, &coming, &coming, &ready]),
        (Ok(()), true, 2),
        "once a quorum is"
    );
    assert_eq!(
        switching(&[&ready, &ready, &ready, &coming]),
        (Ok(()), true, 2),
        "and the last"
    );
    assert_eq!(
        switching(&[&ready, &ready, &ready, &[Reply::NoReplica]]),
        (Ok(()), true, 0),
        "one that is down is not waited for"
    );
    assert_eq!(
        switching(&[&ready, &ready, &ready, &[slow]]),
        (Ok(()), true, 60),
        "nor one that never is, for long"
    );
}

#[test]
fn a_shard_whose_members_are_not_ready_does_not_switch() {
    let (ready, slow) = ([says(Readiness::Ready)], [says(Readiness::Preparing)]);
    let unfit = [says(Readiness::Unfit)];
    let failed = |members: &[&[Reply]], word: &str| {
        let (ended, switched, waited) = switching(members);
        let Err(Error::Failed(why)) = ended else {
            panic!("{ended:?}");
        };
        assert!(why.contains(word) && !switched, "{why}");
        waited
    };
    assert_eq!(failed(&[&ready, &ready, &slow, &slow], "in time"), 600);
    assert_eq!(failed(&[&unfit, &unfit, &ready, &ready], "cannot run"), 0);
    assert_eq!(
        switching(&[&unfit, &ready, &ready, &ready]),
        (Ok(()), true, 60),
        "one alone may lie"
    );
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
fn a_space_that_used_its_share_waits_for_the_next() {
    let install = Install::Writers(Writers::Apps);
    let spent = Reply::Applied(Outcome::Aborted(Barred::Spent.into()));
    let shards = committees(&[&[1]], vec![spent.clone(), spent.clone(), applied()]);
    let (ended, told) = installing(&shards, &install);
    assert_eq!(ended, Ok(()));
    assert_eq!(
        told,
        vec![(ShardId::new(1), install.clone()); 3],
        "until it has some"
    );

    let never = committees(&[&[1]], vec![spent; SHARES + 2]);
    let (given_up, asked) = installing(&never, &install);
    assert_eq!(
        given_up,
        Err(Error::Refused(Barred::Spent.into())),
        "in the end"
    );
    assert_eq!(asked.len(), SHARES + 1, "not for ever");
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
fn a_space_that_is_not_bft_or_has_no_shards_is_told_nothing() {
    let fuel = Install::Fuel(Fuel::new(5));
    let whole = SpaceId::DEFAULT;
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

/// What the shards keep of the shop as they answer `replies` in turn, by a
/// look each time that finds two, and how often the controller waited.
fn keeping(replies: Vec<Reply>) -> (Result<Vec<Left>, Error>, usize) {
    let shards = Scripted {
        data: Some(Data {
            kept: Mutex::new(replies.into()),
            ..Data::default()
        }),
        ..committees(&[[1, 2].as_slice(); TRIES], Vec::new())
    };
    let kept = Controller::new(&shards)
        .kept(SpaceId::DEFAULT, &crate::fixture::shop())
        .now_or_never()
        .expect("ready");
    let left = kept.map(|kept| kept.into_iter().map(|(_, _, left)| left).collect());
    (left, shards.pauses.into_inner().len())
}

#[test]
fn a_controller_asks_every_shard_again_when_one_gave_the_space_away() {
    let editions = Editions::new(Digest::component(b"shop 1"));
    let told = || Reply::Editions(Box::new(editions.clone()), Left::Some);
    assert_eq!(
        keeping(vec![told(), misrouted(), told()]),
        (Ok(vec![Left::Some; 2]), 1)
    );
    assert_eq!(
        keeping(vec![misrouted()]),
        (Err(Error::of(misrouted())), TRIES - 1),
        "gives up"
    );
    assert_eq!(
        keeping(vec![Reply::NoReplica]),
        (Err(Error::of(Reply::NoReplica)), 0),
        "no other shard would say more"
    );
}

#[test]
fn a_controller_learns_which_versions_of_an_app_are_kept() {
    let app = crate::fixture::shop();
    // The space moved to another shard since.
    let kept = |reply: Reply| {
        let shards = Scripted::new([misrouted(), reply]);
        let kept = Controller::new(&shards)
            .versions(SpaceId::DEFAULT, &app)
            .now_or_never()
            .expect("ready");
        assert_eq!(*shards.calls.lock(), vec![Call::Editions(app.clone()); 2]);
        kept
    };
    let editions = Editions::new(Digest::component(b"shop 1"));
    assert_eq!(
        kept(Reply::Editions(Box::new(editions.clone()), Left::Nothing)),
        Ok(editions)
    );
    assert_eq!(
        kept(Reply::Refused(Abort::Uninstalled)),
        Err(Error::Refused(Abort::Uninstalled))
    );
}

/// What `shards` were told and asked of an app's data, a letter for each, `k`
/// for what is kept and `f` for a change of format, with the shard's number.
fn of_data(shards: &Scripted, with: Digest) -> Vec<String> {
    let calls = std::mem::take(&mut *shards.data.as_ref().unwrap().calls.lock());
    let app = crate::fixture::shop();
    let of = calls.into_iter().map(|(shard, call)| {
        let what = if call == Call::Editions(app.clone()) {
            "k"
        } else {
            let app = app.clone();
            let format = Command::Install(Install::Format { app, with });
            assert_eq!(call, Call::Propose(format));
            "f"
        };
        format!("{what}{}", shard.get())
    });
    of.collect()
}

/// Shards 1 and 2, which answer `replies`, and in turn have `left` of the data
/// that the shop keeps.
fn having(left: &[Left], replies: Vec<Reply>) -> Scripted {
    let editions = Editions::new(Digest::component(b"shop 1"));
    let kept = left
        .iter()
        .map(|left| Reply::Editions(Box::new(editions.clone()), left.clone()));
    Scripted {
        data: Some(Data {
            kept: Mutex::new(kept.collect()),
            ..Data::default()
        }),
        ..committees(&[&[1, 2]], replies)
    }
}

/// Two shards of a space, which answer a question each with `told`.
fn noting(told: [Noted; 2]) -> Scripted {
    let replies = told.into_iter().map(Reply::Noted);
    committees(&[[1, 2].as_slice(); 3], replies.collect())
}

/// Shards of four members each, who say one after the other that the live
/// version changed as often as `says` has it.
fn counting(looks: &[&[u64]], says: &[Option<u64>]) -> Scripted {
    let turn = |turn: &Option<u64>| Reply::Noted(turn.map_or(Noted::Taken, Noted::Turn));
    let members = (1..=4).map(|id| (NodeId::new(id), Mutex::default()));
    Scripted {
        readiness: Some(members.collect()),
        ..committees(looks, says.iter().map(turn).collect())
    }
}

/// How often the live version changed, as those `shards` say.
fn turn(shards: &Scripted) -> Result<u64, Error> {
    let app = crate::fixture::shop();
    let controller = Controller::new(shards);
    let turn = controller.turn(SpaceId::DEFAULT, &app).now_or_never();
    turn.unwrap_or(Err(Error::Uncertain))
}

#[test]
fn no_member_alone_says_how_often_the_live_version_changed() {
    let one = [[1].as_slice(); 2];
    for (says, known) in [
        ([Some(u64::MAX), Some(5), Some(5), Some(4)], Ok(5)),
        ([Some(4), Some(5), Some(3), Some(3)], Ok(4)),
        ([None, Some(5), None, Some(4)], Ok(4)),
        ([None, None, Some(5), None], Err(Error::Uncertain)),
    ] {
        assert_eq!(turn(&counting(&one, &says)), known, "{says:?}");
    }
}

#[test]
fn a_version_goes_on_to_its_format_once_every_shard_runs_it() {
    let (app, body) = (crate::fixture::shop(), b"body".to_vec());
    let digest = Digest::component(&body);
    let version = (app, body);
    let coming = |by, left: &[Left], replies: Vec<Reply>| {
        let install = Install::of(version.clone(), by);
        let shards = having(left, replies);
        let (ended, told) = installing(&shards, &install);
        let debuts = told.into_iter().filter_map(|(shard, step)| match step {
            Install::Assembly { debut, .. } => Some((shard.get(), debut)),
            Install::Removal(_) | _ => None,
        });
        (ended, debuts.collect::<Vec<_>>(), of_data(&shards, digest))
    };
    let debuts = |left: &[Left], replies| coming(Debut::Live, left, replies);
    let on = |debut| [(1, debut), (2, debut)];
    let goes_on = ["k1", "k2", "f1", "f2"].map(str::to_owned).to_vec();
    let told = vec![applied(); 12];
    assert_eq!(
        debuts(&[], told.clone()),
        (Ok(()), on(Debut::Live).to_vec(), goes_on.clone()),
        "the first"
    );
    assert_eq!(
        debuts(&[Left::Nothing], told.clone()),
        (Ok(()), on(Debut::Live).to_vec(), goes_on.clone()),
        "the next"
    );
    let leaving = Debut::Leaving(Format::FIRST);
    assert_eq!(
        coming(leaving, &[Left::Nothing], told.clone()),
        (Ok(()), on(leaving).to_vec(), goes_on.clone()),
        "with no way back"
    );
    // One shard alone may have some left that the version does not read.
    let tried = [on(Debut::Trial), on(Debut::Live)].concat();
    assert_eq!(
        debuts(&[Left::Nothing, Left::Some], told),
        (Ok(()), tried, goes_on),
        "tried on each first"
    );
    let outdated = Abort::Outdated(Format::FIRST);
    let mut replies = vec![applied(); 12];
    replies[5] = Reply::Applied(Outcome::Aborted(outdated.clone()));
    let (ended, debuts, asked) = debuts(&[Left::Some], replies);
    assert_eq!(ended, Err(Error::Refused(outdated)));
    assert_eq!(debuts, on(Debut::Trial), "no shard runs it");
    assert_eq!(asked, ["k1", "k2"], "nor goes on");
}

#[test]
fn a_switch_waits_for_the_data_to_be_as_the_version_reads_it() {
    let (app, digest) = (crate::fixture::shop(), Digest::component(b"shop 1"));
    let switch = Install::Switch { app, digest };
    let aborted = |abort| Reply::Applied(Outcome::Aborted(abort));
    let outdated = || aborted(Abort::Outdated(Format::new(2)));
    let switched = |left: &[Left], replies: Vec<Reply>| {
        let shards = having(left, replies);
        let (ended, told) = installing(&shards, &switch);
        assert!(told.iter().all(|(_, step)| *step == switch), "{told:?}");
        let on = told
            .iter()
            .map(|(shard, _)| shard.get())
            .collect::<Vec<_>>();
        let waited = shards.pauses.lock().len();
        (ended, on, of_data(&shards, digest).concat(), waited)
    };
    assert_eq!(
        switched(&[], vec![applied(); 2]),
        (Ok(()), vec![1, 2], "f1f2".to_owned(), 0),
        "it reads all"
    );
    let replies = vec![outdated(), applied(), applied()];
    let left = [Left::Nothing, Left::Some, Left::Nothing];
    assert_eq!(
        switched(&left, replies.clone()),
        (Ok(()), vec![1, 1, 2], "f1f2k1k2k1k2f1f2".to_owned(), 1),
        "once each has no other"
    );
    let stopping = [Left::Some, Left::Stopped("no tea".to_owned())];
    let (ended, on, asked, _) = switched(&stopping, replies);
    let Err(Error::Failed(why)) = ended else {
        panic!("{ended:?}");
    };
    assert_eq!(why, "s2 cannot rewrite shop: no tea");
    assert_eq!((on, asked), (vec![1], "f1f2k1k2".to_owned()));
    let refused = switched(&[], vec![aborted(Abort::Uninstalled)]);
    let uninstalled = Err(Error::Refused(Abort::Uninstalled));
    assert_eq!(
        refused,
        (uninstalled, vec![1], String::new(), 0),
        "another reason"
    );
}

mod steering;

#[test]
fn a_client_gives_up_on_a_space_that_does_not_arrive() {
    let shards = Scripted::new(std::iter::repeat_n(misrouted(), TRIES + 1));
    let versions = Controller::new(&shards)
        .versions(SpaceId::DEFAULT, &crate::fixture::shop())
        .now_or_never();
    assert_eq!(versions, Some(Err(Error::of(misrouted()))));
    assert_eq!(shards.calls.lock().len(), TRIES);
    assert_eq!(shards.pauses.lock().len(), TRIES - 1);
}

#[test]
fn the_live_version_changed_as_often_as_the_shard_that_knows_of_most_says() {
    let both = [[1, 2].as_slice(); 3];
    for (first, second) in [(3, 5), (5, 3)] {
        let says = [[Some(first); 4], [Some(second); 4]].concat();
        let shards = counting(&both, &says);
        assert_eq!(turn(&shards), Ok(5), "{first} and {second}");
        let question = Call::Publish(Publishing::Turn(crate::fixture::shop()));
        assert_eq!(*shards.calls.lock(), vec![question; 8]);
        let asked = [[ShardId::new(1); 4], [ShardId::new(2); 4]].concat();
        assert_eq!(*shards.asked.lock(), asked);
    }
    let none = turn(&counting(&[&[]], &[]));
    assert_eq!(none, Err(Error::Unmapped(SpaceId::DEFAULT)));
}

#[test]
fn an_approval_names_the_turn_that_every_shard_goes_on_from() {
    let (app, digest) = (crate::fixture::shop(), Digest::component(b"shop 2"));
    let says = [[Some(3); 4], [Some(5); 4]].concat();
    let shards = counting(&[[1, 2].as_slice(); 6], &says);
    shards.replies.lock().extend([applied(), applied()]);
    let approved = Controller::new(&shards)
        .approve(SpaceId::DEFAULT, app.clone(), digest)
        .now_or_never();
    assert_eq!(approved, Some(Ok(())));
    let calls = std::mem::take(&mut *shards.calls.lock());
    let turn = 5;
    let approval = Install::Approval { app, digest, turn };
    let signed = Call::Propose(Command::Install(approval));
    assert_eq!(calls.get(8..), Some([signed.clone(), signed].as_slice()));
    assert_eq!(of_data(&shards, digest), ["f1", "f2"], "it goes on");
}

#[test]
fn an_approved_version_waits_for_the_data_to_be_as_it_reads_it() {
    let (app, digest) = (crate::fixture::shop(), Digest::component(b"shop 2"));
    let shards = counting(&[[1, 2].as_slice(); 14], &[Some(3); 8]);
    let outdated = Abort::Outdated(Format::new(2));
    {
        let mut replies = shards.replies.lock();
        replies.push_back(Reply::Applied(Outcome::Aborted(outdated)));
        // The live version changes while the data is written back.
        replies.extend(std::iter::repeat_n(Reply::Noted(Noted::Turn(4)), 8));
        replies.extend([applied(), applied()]);
    }
    let approved = Controller::new(&shards)
        .approve(SpaceId::DEFAULT, app, digest)
        .now_or_never();
    assert_eq!(approved, Some(Ok(())));
    let calls = std::mem::take(&mut *shards.calls.lock());
    let turns = calls.into_iter().filter_map(|call| match call {
        Call::Propose(Command::Install(Install::Approval { turn, .. })) => Some(turn),
        Call::Begin | _ => None,
    });
    assert_eq!(turns.collect::<Vec<_>>(), [3, 4, 4]);
    let told = of_data(&shards, digest).concat();
    assert_eq!(told, "f1f2k1k2f1f2", "written back, then on");
}

#[test]
fn a_publisher_stands_as_the_shard_that_knows_of_most_changes_says() {
    let standing = |right: &str, turn| {
        let line = format!(
            "shop github https://token.actions.githubusercontent.com 1 2 deploy.yml {right} \
             branch:main"
        );
        Standing::new(line.parse().unwrap(), turn)
    };
    let (first, second) = (PublisherId::new([1; 16]), PublisherId::new([2; 16]));
    let publishers = |told: [Vec<(PublisherId, Standing)>; 2], which| {
        let shards = noting(told.map(Noted::Publishers));
        let controller = Controller::new(&shards);
        let listed = controller.publishers(SpaceId::DEFAULT, which);
        let listed = listed.now_or_never().expect("ready");
        let asked = Call::Publish(Publishing::Publishers(which));
        assert_eq!(*shards.calls.lock(), [asked.clone(), asked]);
        listed.map(|listed| listed.into_iter().collect::<Vec<_>>())
    };
    let (early, late) = (standing("candidate", 3), standing("live", 5));
    for told in [[&early, &late], [&late, &early]] {
        let told = told.map(|stands| vec![(first, stands.clone())]);
        let listed = publishers(told, Some(first));
        assert_eq!(listed, Ok(vec![(first, late.clone())]));
    }
    let apart = [vec![(second, early.clone())], vec![(first, late.clone())]];
    let all = Ok(vec![(first, late), (second, early)]);
    assert_eq!(publishers(apart, None), all, "of either shard");
    let shards = noting([Noted::Taken, Noted::Taken]);
    let controller = Controller::new(&shards);
    let other = controller.publishers(SpaceId::DEFAULT, None).now_or_never();
    assert!(matches!(other, Some(Err(_))), "{other:?}");
}

#[test]
fn the_history_is_what_the_shard_tells_that_knows_of_the_most_changes() {
    let entries = |count: u64| -> History {
        let lines = (0..count).map(|at| format!("{at} live 000000000000 operator\n"));
        lines.collect::<String>().parse().unwrap()
    };
    let history = |told: [Noted; 2]| {
        let shards = noting(told);
        let controller = Controller::new(&shards);
        let app = crate::fixture::shop();
        let read = controller.history(SpaceId::DEFAULT, &app).now_or_never();
        let asked = Call::Publish(Publishing::History(app));
        assert_eq!(shards.calls.lock().first(), Some(&asked));
        read.expect("ready")
    };
    for (first, second) in [(1, 3), (3, 1), (3, 3)] {
        let told = [first, second].map(|count| Noted::History(entries(count)));
        assert_eq!(history(told), Ok(entries(3)), "{first} and {second}");
    }
    let odd = history([Noted::Taken, Noted::Taken]);
    assert!(odd.is_err(), "{odd:?}");
}
