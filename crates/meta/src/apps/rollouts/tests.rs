use futures_util::FutureExt as _;
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{KeyPurpose, NodeSecret};
use oleaph_storage::{Debut, Install};
use proptest::prelude::*;

use super::*;
use crate::alone::Alone;
use crate::apps::bodies::tests::of_app;
use crate::apps::controllers::Installer;
use crate::apps::history::Entry;
use crate::client::{deliver, history, install, steer as steered};
use crate::{Answer, Call, answer_client, control};

/// When the tests begin, in seconds since 1970.
const NOW: u64 = 1_800_000_000;
const PLAN: &str = "5% 1m, 50% 2m";

fn plans() -> impl Strategy<Value = Plan> {
    prop_oneof![Just(PLAN), Just("0.5% 3d")].prop_map(|plan| plan.parse().unwrap())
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
    let rollouts = (any::<u64>(), versions(), versions(), plans(), any::<u64>());
    let rollouts = rollouts.prop_map(|(turn, version, live, plan, at)| Rollout {
        turn,
        version,
        live,
        underway: Underway::new(plan, Deadline::from_nanos(at)).unwrap(),
    });
    (spaces, names, rollouts, 0..7_u8).prop_map(|(space, name, rollout, which)| match which {
        0 => Rolling::Settled(space, rollout.live),
        1 => Rolling::Underway(space, rollout),
        2 => Rolling::Overtaken(space),
        3 => Rolling::Unkept(space),
        4 => Rolling::Uncontrolled(space),
        5 => Rolling::Unrecorded(space),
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
    puts(&meta, b"two", Debut::Trial);
    meta
}

/// What the operator is told who does what `text` says to the shop, `after`
/// so many seconds.
fn does(meta: &Alone, text: &str, after: u64) -> Rolling {
    let by = (Installer::Operator, NOW.checked_add(after).unwrap());
    let steering = text.parse().unwrap();
    let done = steered(meta, (&space(), &shop()), &steering, by).now_or_never();
    done.unwrap().unwrap()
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
    let left = rollout
        .underway()
        .left(moment(&Act::new(crate::Author::Operator, NOW + 20)));
    assert_eq!(left, Some(std::time::Duration::from_secs(40)));
    let second = Digest::component(b"two");
    let candidate = Candidate::new(second, 2, "5%".parse().unwrap());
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
    assert_eq!(kept(&meta).candidate().unwrap().share().to_string(), "50%");
    assert_eq!(does(&meta, "next 2 1", 10), settled(b"two"));
    assert_eq!(kept(&meta).live(), second);
    assert_eq!(kept(&meta).previous(), Some(Digest::component(b"one")));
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
    assert_eq!(changes(&meta).len(), 3, "no version changed");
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
