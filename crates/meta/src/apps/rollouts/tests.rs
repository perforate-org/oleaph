use futures_util::FutureExt as _;
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{KeyPurpose, NodeSecret};
use oleaph_storage::{Cohort, Debut, Failing, Install, Sure as _, Told, WriteBatch};
use proptest::prelude::*;

use super::*;
use crate::Reported;
use crate::alone::Alone;
use crate::apps::bodies::tests::of_app;
use crate::apps::controllers::Installer;
use crate::apps::data::starting::tests::set_up;
use crate::apps::data::tests::misfits;
use crate::apps::history::Entry;
use crate::registry::space_key;
use crate::remote::client::{
    deliver, history, install, sight as sighted, steer as steered, widen as widened,
};
use crate::{Answer, Assurance, Call, answer_client, control};

/// When the tests begin, in seconds since 1970.
const NOW: u64 = 1_800_000_000;
const PLAN: &str = "5% 1m, 50% 2m";
const SHADOWED: &str = "shadow 5m, 0.5% 3d";

fn plans() -> impl Strategy<Value = Plan> {
    prop_oneof![Just(PLAN), Just(SHADOWED)].prop_map(|plan| plan.parse().unwrap())
}

fn versions() -> impl Strategy<Value = Edition> {
    any::<[u8; 4]>().prop_map(|seed| version(&seed))
}

pub(crate) fn steerings() -> impl Strategy<Value = Steering> {
    prop_oneof![
        Just(Steering::Tell),
        (versions(), plans()).prop_map(|(version, plan)| Steering::Begin(version, plan)),
        any::<(u64, u8)>().prop_map(|(turn, nth)| Steering::Next(turn, nth)),
        any::<u64>().prop_map(|turn| Steering::Pace(turn, Pace::Held)),
        any::<u64>().prop_map(|turn| Steering::Pace(turn, Pace::Going)),
        any::<u64>().prop_map(Steering::Stop),
    ]
}

pub(crate) fn rollings(
    spaces: impl Strategy<Value = Space>,
    names: impl Strategy<Value = SpaceName>,
) -> impl Strategy<Value = Rolling> {
    let rollouts = (0..1_000_u64, versions(), versions(), plans(), any::<u64>());
    let rollouts = rollouts.prop_map(|(turn, version, live, plan, at)| Rollout {
        turn,
        version,
        live,
        underway: Underway::new(plan, Deadline::from_nanos(at)).unwrap(),
        tally: format!("{turn}/7").parse().unwrap(),
        others: Others::Worse,
    });
    let which = (0..8_u8, misfits());
    (spaces, names, rollouts, which).prop_map(|(space, name, rollout, which)| match which.0 {
        0 => Rolling::Settled(space, rollout.live),
        1 => Rolling::Underway(space, rollout),
        2 => Rolling::Overtaken(space),
        3 => Rolling::Unkept(space),
        4 => Rolling::Uncontrolled(space),
        5 => Rolling::Unrecorded(space),
        6 => Rolling::Misfit(space, which.1),
        _ => Rolling::Unknown(name),
    })
}

proptest! {
    #[test]
    fn what_is_to_become_of_one_reads_as_it_is_written(steering in steerings()) {
        prop_assert_eq!(steering.to_string().parse(), Ok(steering));
    }
}

#[test]
fn what_is_to_become_of_one_is_said_in_words() {
    let version = version(b"two");
    for text in [
        "tell",
        &format!("begin {version} {PLAN}"),
        "next 3 1",
        "hold 3",
        "resume 3",
        "stop 3",
    ] {
        let steering: Steering = text.parse().unwrap();
        assert_eq!(steering.to_string(), text);
    }
    for bad in [
        "",
        "stop",
        "tell 1",
        "next 3",
        "begin 1 5% 1m",
        "hold x",
        "drop 3",
    ] {
        assert_eq!(bad.parse::<Steering>(), Err(BadSteering), "{bad}");
    }
}

fn version(body: &[u8]) -> Edition {
    Edition::of(Digest::component(body))
}

fn space() -> SpaceName {
    SpaceName::default_name()
}

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn puts(meta: &Alone, body: &[u8], debut: Debut) {
    let sent = of_app("shop", body, debut, &[body]);
    let done = deliver(meta, &space(), &sent, (Installer::Operator, NOW)).now_or_never();
    let installed = crate::Installing::Installed(Space::founding());
    assert_eq!(done.unwrap().unwrap(), installed);
}

/// One whose shop runs version `one` and keeps `two` to try.
fn meta() -> Alone {
    let meta = Alone::empty();
    puts(&meta, b"one", Debut::Live);
    set_up(&meta, Space::founding().id());
    puts(&meta, b"two", Debut::Trial);
    meta
}

/// What the operator is told who does what `text` says to the shop, `after`
/// so many seconds.
fn does(meta: &Alone, text: &str, after: u64) -> Rolling {
    let by = (Installer::Operator, NOW.checked_add(after).unwrap());
    let steering = text.parse().unwrap();
    let done = steered(meta, (&space(), &shop()), &steering, by).now_or_never();
    let rolling = done.unwrap().unwrap();
    // The shard's replicas read the same of their own.
    if let Rolling::Underway(_, rollout) = &rolling {
        assert_eq!(read(meta).as_slice(), std::slice::from_ref(rollout));
    } else if matches!(rolling, Rolling::Settled(..)) {
        assert_eq!(read(meta), []);
    }
    rolling
}

/// The version of the shop on its way that a replica of the meta shard reads
/// of, if one is.
fn read(meta: &Alone) -> Vec<Rollout> {
    let (id, kept) = (Space::founding().id(), kept(meta));
    let read = meta.read(|state| Rollout::read(state.kv(), (id, &shop()), &kept).unwrap());
    read.now_or_never().unwrap().unwrap().into_iter().collect()
}

/// How it says that something is on its way: its turn, and the step it is at.
fn on_its_way(rolling: &Rolling) -> (u64, u8, String) {
    let Rolling::Underway(at, rollout) = rolling else {
        panic!("{rolling:?}");
    };
    assert_eq!(*at, Space::founding());
    let underway = rollout.underway();
    let step = underway.step().to_string();
    (rollout.turn(), underway.nth(), step)
}

fn settled(body: &[u8]) -> Rolling {
    Rolling::Settled(Space::founding(), version(body))
}

const OVERTOOK: Rolling = Rolling::Overtaken(Space::founding());

/// The versions the shop keeps.
fn kept(meta: &Alone) -> Editions {
    let read = meta.read(|state| crate::apps::Apps::read(state.kv(), Ok).unwrap());
    let apps = read.now_or_never().unwrap().unwrap();
    let (_, editions) = apps.of(Space::founding().id()).next().unwrap();
    editions.clone()
}

/// How often the shop's live version changed.
fn turns(meta: &Alone) -> u64 {
    let of = (Space::founding().id(), &shop());
    let mut txn = meta.begin().now_or_never().unwrap().unwrap();
    let next = publications::next(&mut txn, of).unwrap();
    next.checked_sub(1).unwrap()
}

/// Whether the records say how far a version of the shop is.
fn is_recorded(meta: &Alone) -> bool {
    let of = (Space::founding().id(), &shop());
    let mut txn = meta.begin().now_or_never().unwrap().unwrap();
    underway(&mut txn, of).unwrap().is_some()
}

fn changes(meta: &Alone) -> Vec<String> {
    let read = history(meta, (&space(), &shop()), Installer::Operator).now_or_never();
    let told = read.unwrap().unwrap().unwrap();
    let change = |entry: &Entry| format!("{} {}", entry.change(), entry.version());
    let mut changes: Vec<_> = told.iter().map(change).collect();
    changes.reverse();
    changes
}

fn begins(body: &[u8]) -> String {
    format!("begin {} {PLAN}", version(body))
}

#[test]
fn a_version_goes_to_more_and_more_and_then_to_everybody() {
    let meta = meta();
    assert_eq!(does(&meta, "tell", 0), settled(b"one"));
    let begun = does(&meta, &begins(b"two"), 0);
    assert_eq!(on_its_way(&begun), (2, 0, "5% 1m".into()));
    let Rolling::Underway(_, rollout) = &begun else {
        panic!("{begun:?}");
    };
    assert_eq!(rollout.version(), version(b"two"));
    assert_eq!(rollout.live(), version(b"one"));
    let later = moment(&Act::new(Author::Operator, NOW + 20));
    let told = rollout.underway().told(later);
    assert_eq!(told, format!("the next step in 40s, by {PLAN}"));
    let second = Digest::component(b"two");
    let candidate = Candidate::new(second, Cohort::new(2, "5%".parse().unwrap()));
    assert_eq!(kept(&meta).candidate(), Some(candidate));
    assert_eq!(turns(&meta), 2, "that is news to a job that knew the first");
    assert_eq!(does(&meta, "tell", 9), begun);
    assert_eq!(does(&meta, &begins(b"two"), 9), begun, "once more");
    assert_eq!(turns(&meta), 2);

    assert_eq!(does(&meta, "next 2 1", 9), OVERTOOK, "it is not there yet");
    assert_eq!(does(&meta, "next 1 0", 9), OVERTOOK, "another");
    let half = does(&meta, "next 2 0", 9);
    assert_eq!(on_its_way(&half), (2, 1, "50% 2m".into()));
    assert_eq!(does(&meta, "next 2 0", 9), OVERTOOK, "told twice");
    assert_eq!(
        kept(&meta)
            .candidate()
            .unwrap()
            .cohort()
            .share()
            .to_string(),
        "50%"
    );
    assert_eq!(does(&meta, "next 2 1", 10), settled(b"two"));
    assert_eq!(kept(&meta).live(), second);
    assert_eq!(kept(&meta).before(), [Digest::component(b"one")]);
    assert_eq!(turns(&meta), 2, "a job was told of it");
    assert!(!is_recorded(&meta));
    let (one, two) = (version(b"one"), version(b"two"));
    assert_eq!(
        changes(&meta),
        [
            format!("live {one}"),
            format!("tried {two}"),
            format!("5% {two}"),
            format!("50% {two}"),
            format!("100% {two}"),
        ]
    );
    assert_eq!(does(&meta, "stop 2", 11), OVERTOOK, "too late");
}

#[test]
fn each_step_is_a_change_of_the_versions_and_none_leaves_a_body() {
    let meta = meta();
    let id = Space::founding().id();
    let read = || {
        let read = meta.read(|state| {
            let apps = crate::apps::Apps::read(state.kv(), Ok).unwrap();
            (
                apps.revision(id).get(),
                crate::is_any_left(state.kv()).sure(),
            )
        });
        read.now_or_never().unwrap().unwrap()
    };
    assert_eq!(read(), (3, false), "put, set up, and one to try");
    for (text, changes) in [
        (begins(b"two").as_str(), 4),
        ("next 2 0", 5),
        ("hold 2", 5),
        ("next 2 1", 6),
    ] {
        let _done = does(&meta, text, 0);
        assert_eq!(read(), (changes, false), "{text}");
    }
}

#[test]
fn one_that_is_held_waits_for_a_word() {
    let meta = meta();
    assert_eq!(does(&meta, "hold 1", 0), OVERTOOK, "none is on its way");
    let begun = does(&meta, &begins(b"two"), 0);
    let paces = |told: &Rolling| {
        let Rolling::Underway(_, rollout) = told else {
            panic!("{told:?}");
        };
        rollout.underway().pace()
    };
    assert_eq!(does(&meta, "hold 1", 5), OVERTOOK);
    assert_eq!(paces(&does(&meta, "hold 2", 5)), Pace::Held);
    assert_eq!(paces(&does(&meta, "tell", 6)), Pace::Held);
    assert_eq!(does(&meta, "resume 2", 7), begun);
    assert_eq!(turns(&meta), 2);
    assert_eq!(turns(&meta), 2);
    let _again = does(&meta, "resume 2", 8);
    let told = changes(&meta);
    let last: Vec<_> = told.iter().skip(3).collect();
    let version = version(b"two");
    assert_eq!(
        last,
        [&format!("held {version}"), &format!("resumed {version}")]
    );
}

#[test]
fn one_that_is_stopped_goes_to_nobody_and_never_on() {
    let meta = meta();
    let _begun = does(&meta, &begins(b"two"), 0);
    assert_eq!(does(&meta, "stop 1", 1), OVERTOOK);
    assert_eq!(does(&meta, "stop 2", 1), settled(b"one"));
    assert_eq!(turns(&meta), 3, "which a job is to know of");
    assert!(!is_recorded(&meta));
    assert_eq!(kept(&meta).candidate(), None);
    assert_eq!(kept(&meta).tried(), [Digest::component(b"two")]);
    let stopped = format!("stopped {}", version(b"two"));
    assert_eq!(changes(&meta).last(), Some(&stopped));

    let again = does(&meta, &begins(b"two"), 2);
    assert_eq!(on_its_way(&again).0, 4, "another rollout of it");
    for late in ["next 2 0", "hold 2", "stop 2"] {
        assert_eq!(does(&meta, late, 3), OVERTOOK, "{late}");
    }
    assert_eq!(does(&meta, "tell", 3), again);
}

#[test]
fn another_version_ends_the_one_on_its_way() {
    let meta = meta();
    let _begun = does(&meta, &begins(b"two"), 0);
    puts(&meta, b"three", Debut::Trial);
    assert_eq!(on_its_way(&does(&meta, "tell", 0)).0, 2, "one beside");
    let third = does(&meta, &begins(b"three"), 1);
    assert_eq!(on_its_way(&third).0, 3, "it goes instead");
    assert_eq!(kept(&meta).live(), Digest::component(b"one"));
    let sooner = does(&meta, &format!("begin {} 1% 1h", version(b"three")), 1);
    assert_eq!(on_its_way(&sooner), (4, 0, "1% 1h".into()), "another plan");

    puts(&meta, b"four", Debut::Live);
    assert_eq!(does(&meta, "tell", 2), settled(b"four"));
    assert!(!is_recorded(&meta));
    assert_eq!(turns(&meta), 5);

    let _fifth = does(&meta, &begins(b"three"), 3);
    puts(&meta, b"three", Debut::Live);
    assert_eq!(does(&meta, "tell", 4), settled(b"three"), "all at once");
    assert!(!is_recorded(&meta));
    assert_eq!(turns(&meta), 6, "where it was going");
}

#[test]
fn one_sets_out_only_from_the_versions_kept() {
    let meta = meta();
    let lost = Rolling::Unkept(Space::founding());
    assert_eq!(does(&meta, &begins(b"lost"), 0), lost);
    assert_eq!(does(&meta, &begins(b"one"), 0), settled(b"one"), "it runs");
    assert_eq!((turns(&meta), changes(&meta).len()), (1, 2));

    let _begun = does(&meta, &begins(b"two"), 0);
    let gone = install(&meta, &space(), &Install::Removal(shop())).now_or_never();
    assert!(gone.unwrap().is_ok());
    assert!(!is_recorded(&meta), "an app that is gone takes it along");
    assert_eq!(does(&meta, "tell", 0), lost);
}

#[test]
fn those_who_control_a_space_steer_its_apps() {
    let meta = meta();
    let drawn = |seed| NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Transport);
    let (controller, stranger) = (drawn(1), drawn(2));
    let them = controller.to_string().parse().unwrap();
    drop(control(&meta, &space(), &them).now_or_never());
    let asks = |name: SpaceName, text: &str, by| {
        let call = Call::Steer(name, shop(), text.parse().unwrap());
        match answer_client(&meta, &call, by).now_or_never() {
            Some(Some(Answer::Rolling(rolling))) => rolling,
            other => panic!("{other:?}"),
        }
    };
    let never = Rolling::Uncontrolled(Space::founding());
    assert_eq!(asks(space(), &begins(b"two"), &stranger), never);
    assert_eq!(asks(space(), "tell", &stranger), never);
    assert_eq!(does(&meta, "tell", 0), settled(b"one"));
    let begun = asks(space(), &begins(b"two"), &controller);
    assert_eq!(on_its_way(&begun).0, 2);
    let nowhere: SpaceName = "nowhere".parse().unwrap();
    let unknown = Rolling::Unknown(nowhere.clone());
    assert_eq!(asks(nowhere, "tell", &controller), unknown);
}

#[test]
fn a_space_that_a_committee_keeps_has_nothing_on_its_way_here() {
    let ledger: SpaceName = "ledger".parse().unwrap();
    let space = Space::new(SpaceId::new(7), Assurance::Bft);
    let mut record = Vec::new();
    space.encode(&mut record).unwrap();
    let meta = Alone::holding(WriteBatch::new().put(space_key(&ledger), record));
    for text in ["tell", &begins(b"two")] {
        let steering = text.parse().unwrap();
        let by = (Installer::Operator, 0);
        let rolling = steered(&meta, (&ledger, &shop()), &steering, by).now_or_never();
        assert_eq!(rolling.unwrap().unwrap(), Rolling::Unrecorded(space));
    }
}

/// A shard that is not of the space, which gives the version to nobody.
const STILL: (u64, &str) = (9, "0%");

/// What a replica of the shard `at`, which goes by `share`, tells of the
/// version of `turn`: whom it failed since `50%` got it, and how the others
/// fare.
fn sighting(turn: u64, people: &[u8], others: Others, (at, share): (u64, &str)) -> Sighting {
    let mut out = Space::founding().id().get().to_le_bytes().to_vec();
    put_bytes(&mut out, shop().as_str().as_bytes()).unwrap();
    out.extend_from_slice(&failed(turn, people));
    others.encode(&mut out);
    out.extend_from_slice(&at.to_le_bytes());
    share.parse::<Share>().unwrap().encode(&mut out);
    Sighting::decode(&mut Reader::new(&out)).unwrap()
}

/// `people`, whom a version failed since half of all got that of `turn`, as
/// [`Failing::encode`] writes them.
fn failed(turn: u64, people: &[u8]) -> Vec<u8> {
    let mut out = turn.to_le_bytes().to_vec();
    out.extend_from_slice(&u32::try_from(people.len()).unwrap().to_le_bytes());
    for person in people {
        out.extend_from_slice(&[*person; 16]);
        "50%".parse::<Share>().unwrap().encode(&mut out);
    }
    out.extend_from_slice(&0_u32.to_le_bytes());
    out
}

/// What a replica tells of the version of `turn`, which failed `people` in
/// the shadow.
fn shadowed(turn: u64, people: &[u8]) -> Sighting {
    let mut out = Space::founding().id().get().to_le_bytes().to_vec();
    put_bytes(&mut out, shop().as_str().as_bytes()).unwrap();
    out.extend_from_slice(&turn.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(people.len()).unwrap().to_le_bytes());
    for person in people {
        out.extend_from_slice(&[*person; 16]);
    }
    Others::AsBefore.encode(&mut out);
    out.extend_from_slice(&STILL.0.to_le_bytes());
    Share::NOBODY.encode(&mut out);
    Sighting::decode(&mut Reader::new(&out)).unwrap()
}

/// Whether the person `named` gets the version of `turn` once half of all do.
fn gets(turn: u64, named: u8) -> bool {
    let failing = Failing::decode(&mut Reader::new(&failed(turn, &[named]))).unwrap();
    Tally::of(&failing).to_string() == "1/0"
}

pub(crate) fn sightings() -> impl Strategy<Value = Sighting> {
    let others = prop_oneof![Just(Others::AsBefore), Just(Others::Worse)];
    let shards = (any::<u64>(), Just("5%"));
    (any::<u64>(), 0..5_u8, others, shards).prop_map(|(turn, count, others, shard)| {
        let people: Vec<u8> = (0..count).collect();
        sighting(turn, &people, others, shard)
    })
}

fn sights(meta: &Alone, sighting: &Sighting, after: u64) -> Reported {
    let now = NOW.checked_add(after).unwrap();
    let done = sighted(meta, sighting, now).now_or_never();
    done.unwrap().unwrap()
}

/// Whether the version of the shop on its way takes its next step `after` so
/// many seconds, in a space of `shards`.
fn goes_on(meta: &Alone, shards: &[u64], after: u64) -> bool {
    let of = (Space::founding().id(), &shop());
    let shards = shards.iter().map(|id| ShardId::new(*id)).collect();
    let now = NOW.checked_add(after).unwrap();
    let done = widened(meta, of, &shards, now).now_or_never();
    done.unwrap().unwrap() == Reported::Recorded
}

/// By whom the last change was made.
fn last_author(meta: &Alone) -> String {
    let read = history(meta, (&space(), &shop()), Installer::Operator).now_or_never();
    let told = read.unwrap().unwrap().unwrap();
    told.iter().next().unwrap().by().to_string()
}

#[test]
fn a_replica_tells_what_its_shard_goes_by() {
    let cohort = Cohort::new(2, "5%".parse().unwrap());
    let candidate = Candidate::new(Digest::component(b"two"), cohort);
    let of = (Space::founding().id(), shop());
    let told = Sighting::new(ShardId::new(7), of, &candidate, &Told::default());
    assert_eq!(told, sighting(2, &[], Others::AsBefore, (7, "5%")));
}

#[test]
fn what_was_seen_is_kept_for_each_app_until_it_is_forgotten() {
    let meta = Alone::empty();
    let mut txn = meta.begin().now_or_never().unwrap().unwrap();
    let (space, mine, other) = (Space::founding().id(), shop(), "other".parse().unwrap());
    let nothing = seen::seen(&mut txn, (space, &mine), 2).unwrap();
    let mut some = nothing.clone();
    some.join(&sighting(2, &[1], Others::Worse, (7, "5%")));
    assert_ne!(some, nothing);
    seen::put(&mut txn, (space, &mine), &some);
    let mut read = |app| seen::seen(&mut txn, (space, app), 2).unwrap();
    assert_eq!((read(&mine), read(&other)), (some, nothing.clone()));
    seen::forget(&mut txn, space, &mine);
    assert_eq!(seen::seen(&mut txn, (space, &mine), 2).unwrap(), nothing);
}

//= docs/apps.md#when-it-stops-by-itself
//# The version waits for it.
#[test]
fn it_goes_on_by_itself_once_its_time_is_over_and_every_shard_has_the_step() {
    let meta = meta();
    let is_due = |after: u64| {
        let now = moment(&Act::new(Author::Operator, NOW + after));
        let read = meta.read(|state| due(state.kv(), now).unwrap());
        let found = read.now_or_never().unwrap().unwrap();
        assert!(
            found
                .iter()
                .all(|of| *of == (Space::founding().id(), shop()))
        );
        !found.is_empty()
    };
    let calm = Others::AsBefore;
    assert!(!is_due(600));
    let _begun = does(&meta, &begins(b"two"), 0);
    assert!(!is_due(59) && is_due(60));
    assert!(!goes_on(&meta, &[1, 2], 60), "no shard told yet");
    let first = sighting(2, &[], calm, (1, "5%"));
    assert_eq!(sights(&meta, &first, 1), Reported::Recorded);
    assert_eq!(sights(&meta, &first, 2), Reported::Stale, "told twice");
    assert!(!goes_on(&meta, &[1, 2], 60), "one is behind");
    assert!(!goes_on(&meta, &[], 60), "a space has shards");
    let _second = sights(&meta, &sighting(2, &[], calm, (2, "5%")), 3);
    assert!(!goes_on(&meta, &[1, 2], 59), "too early");
    assert!(!goes_on(&meta, &[1, 2, 3], 60), "a new one");
    assert!(goes_on(&meta, &[1, 2], 60));
    assert_eq!(on_its_way(&does(&meta, "tell", 60)).1, 1);
    assert_eq!(last_author(&meta), "rollout 0/0");
    assert!(!is_due(179) && is_due(180));
    assert!(!goes_on(&meta, &[1], 180), "it has the step before");
    let _half = sights(&meta, &sighting(2, &[], calm, (1, "50%")), 61);
    assert_eq!(sights(&meta, &first, 62), Reported::Stale, "told late");
    let _held = does(&meta, "hold 2", 70);
    assert!(!is_due(180) && !goes_on(&meta, &[1], 180), "it is held");
    let _going = does(&meta, "resume 2", 170);
    assert!(goes_on(&meta, &[1], 180));
    assert_eq!(does(&meta, "tell", 180), settled(b"two"));
    assert!(!goes_on(&meta, &[1], 999));
    let late = sighting(2, &[1], calm, (1, "50%"));
    assert_eq!(sights(&meta, &late, 181), Reported::Stale, "it is over");
}

#[test]
fn one_that_fails_more_people_than_the_one_before_is_stopped() {
    let meta = meta();
    let _begun = does(&meta, &format!("begin {} 50% 1h", version(b"two")), 0);
    let calm = Others::AsBefore;
    let (them, others): (Vec<u8>, Vec<u8>) = (0..60).partition(|named| gets(2, *named));
    let early = sighting(1, &them, calm, STILL);
    assert_eq!(sights(&meta, &early, 1), Reported::Stale, "of another");
    // Two replicas tell of some of the same, and one of who got the other.
    let _few = sights(&meta, &sighting(2, &them[..8], calm, STILL), 1);
    let _same = sights(&meta, &sighting(2, &them[2..11], calm, STILL), 2);
    let told = does(&meta, "tell", 3);
    let Rolling::Underway(_, rollout) = told else {
        panic!("{told:?}");
    };
    assert_eq!(rollout.tally().to_string(), "11/0");
    let tally = rollout.tally();
    assert_eq!((tally.new_version(), tally.old_version()), (11, 0));
    let last = sighting(2, &[them[11]], calm, STILL);
    assert_eq!(sights(&meta, &last, 4), Reported::Recorded);
    assert_eq!(does(&meta, "tell", 5), settled(b"one"));
    assert_eq!(turns(&meta), 3, "a job is to know");
    assert_eq!(last_author(&meta), "rollout 12/0");

    // The next one begins with nothing.
    let _again = does(&meta, &begins(b"two"), 6);
    let afresh = does(&meta, "tell", 7);
    let Rolling::Underway(_, next) = afresh else {
        panic!("{afresh:?}");
    };
    assert_eq!(next.tally(), Tally::default());
    assert!(others.len() > 12, "both kinds are there");
}

//= docs/apps.md#in-the-shadow
//# Once requests of 3 people do, the new version is taken back.
#[test]
fn one_that_fails_in_the_shadow_is_stopped_before_anybody_gets_it() {
    let meta = meta();
    let _begun = does(
        &meta,
        &format!("begin {} shadow 1m, 5% 1m", version(b"two")),
        0,
    );
    let _two = sights(&meta, &shadowed(2, &[1, 2]), 1);
    let told = does(&meta, "tell", 2);
    let Rolling::Underway(_, rollout) = told else {
        panic!("{told:?}");
    };
    assert_eq!(rollout.underway().step().share(), Share::NOBODY);
    assert_eq!(rollout.tally().to_string(), "0/0+2");
    assert_eq!(sights(&meta, &shadowed(2, &[2, 3]), 3), Reported::Recorded);
    assert_eq!(does(&meta, "tell", 4), settled(b"one"));
    assert_eq!(last_author(&meta), "rollout 0/0+3");
}

#[test]
fn one_that_did_well_in_the_shadow_goes_to_some() {
    let meta = meta();
    let _begun = does(
        &meta,
        &format!("begin {} shadow 1m, 5% 1m", version(b"two")),
        0,
    );
    let calm = Others::AsBefore;
    let _there = sights(&meta, &sighting(2, &[], calm, (1, "0%")), 1);
    assert!(!goes_on(&meta, &[1], 59), "too early");
    assert!(goes_on(&meta, &[1], 60));
    let told = does(&meta, "tell", 61);
    let Rolling::Underway(_, rollout) = told else {
        panic!("{told:?}");
    };
    assert_eq!(rollout.underway().step().share(), "5%".parse().unwrap());
}

//= docs/apps.md#when-it-stops-by-itself
//# The version is held where it is, for you to decide.
#[test]
fn one_is_held_once_when_the_version_before_fails_too() {
    let meta = meta();
    let _begun = does(&meta, &format!("begin {} 50% 1h", version(b"two")), 0);
    let (them, others): (Vec<u8>, Vec<u8>) = (0..60).partition(|named| gets(2, *named));
    let both = [&them[..10], &others[..10]].concat();
    let _calm = sights(&meta, &sighting(2, &both, Others::AsBefore, STILL), 1);
    let state = |after| {
        let told = does(&meta, "tell", after);
        let Rolling::Underway(_, rollout) = told else {
            panic!("{told:?}");
        };
        (rollout.underway().pace(), rollout.others())
    };
    assert_eq!(state(1), (Pace::Going, Others::AsBefore));
    let _worse = sights(&meta, &sighting(2, &both, Others::Worse, STILL), 2);
    assert_eq!(state(2), (Pace::Held, Others::Worse));
    assert_eq!(last_author(&meta), "rollout 10/10");
    let _on = does(&meta, "resume 2", 3);
    let calm = sighting(2, &both, Others::AsBefore, STILL);
    assert_eq!(sights(&meta, &calm, 4), Reported::Stale);
    let more = [&both, &others[10..11]].concat();
    let _more = sights(&meta, &sighting(2, &more, Others::Worse, STILL), 5);
    assert_eq!(state(6), (Pace::Going, Others::Worse), "someone decided");
}
