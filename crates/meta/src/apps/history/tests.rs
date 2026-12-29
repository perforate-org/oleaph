use futures_util::FutureExt as _;
use oleaph_codec::Reader;
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{KeyPurpose, NodeSecret};
use oleaph_storage::{Debut, Digest, Install};
use proptest::prelude::*;

use super::*;
use crate::alone::Alone;
use crate::apps::bodies::tests::of_app;
use crate::apps::data::starting::tests::set_up;
use crate::remote::client::{deliver, history, install_as};
use crate::{Answer, Call, Installing, Space, SpaceName, answer_client, control};

/// When the tests begin, in seconds since 1970.
const NOW: u64 = 1_800_000_000;

/// Where a version came from.
pub(crate) const ORIGIN: &str = "gitlab https://gitlab.com 20 acme/shop pr:7 72e129e4 4711 65";

fn authors() -> impl Strategy<Value = Author> {
    prop_oneof![
        Just(Author::Operator),
        any::<[u8; 29]>()
            .prop_map(|bytes| Author::Controller(Principal::from_bytes(&bytes).unwrap())),
        any::<[u8; 16]>()
            .prop_map(|id| Author::Publisher(PublisherId::new(id), ORIGIN.parse().unwrap())),
        any::<(u32, u32)>()
            .prop_map(|(new, old)| Author::Rollout(format!("{new}/{old}").parse().unwrap())),
    ]
}

fn entries() -> impl Strategy<Value = Entry> {
    let changes = prop_oneof![
        Just(Change::Live),
        Just(Change::Tried),
        Just(Change::Switched),
        Just(Change::Stopped),
        Just(Change::Held),
        Just(Change::Resumed),
        (1_u16..=10_000).prop_map(|share| {
            let share = Share::decode(&mut Reader::new(&share.to_le_bytes()));
            Change::Shared(share.unwrap())
        }),
    ];
    let versions = any::<[u8; 4]>().prop_map(|seed| Edition::of(Digest::component(&seed)));
    (any::<u64>(), changes, versions, authors()).prop_map(|(at, change, version, by)| Entry {
        at,
        change,
        version,
        by,
    })
}

pub(crate) fn histories() -> impl Strategy<Value = History> {
    proptest::collection::vec(entries(), 0..4).prop_map(History)
}

proptest! {
    #[test]
    fn a_history_reads_as_it_is_written(history in histories()) {
        prop_assert_eq!(history.to_string().parse(), Ok(history));
    }
}

#[test]
fn an_entry_is_a_line() {
    let version = Edition::of(Digest::component(b"one"));
    let publisher = format!("publisher {} {ORIGIN}", "01".repeat(16));
    for (change, by) in [
        ("live", "operator"),
        ("tried", "controller 2vxsx-fae"),
        ("switched", &publisher),
        ("2.5%", "operator"),
        ("100%", "operator"),
        ("stopped", "operator"),
    ] {
        let text = format!("12 {change} {version} {by}");
        let entry: Entry = text.parse().unwrap();
        assert_eq!((entry.at(), entry.version()), (12, version));
        assert_eq!(entry.change().to_string(), change);
        assert_eq!(entry.by().to_string(), by);
        assert_eq!(entry.to_string(), text);
    }
    for bad in [
        "",
        "12 live",
        "x live 000000000000 operator",
        "12 dead 000000000000 operator",
        "12 101% 000000000000 operator",
        "12 live 0 operator",
        "12 live 000000000000 nobody",
        "12 live 000000000000 operator 2vxsx-fae",
        "12 live 000000000000 controller 1",
        "12 live 000000000000 publisher 1",
    ] {
        assert_eq!(bad.parse::<Entry>(), Err(BadEntry), "{bad}");
    }
}

fn space() -> SpaceName {
    SpaceName::default_name()
}

/// What `installer` is told of the history of `app`.
fn told(meta: &Alone, app: &str, installer: Installer<'_>) -> Option<Vec<String>> {
    let app = app.parse().unwrap();
    let read = history(meta, (&space(), &app), installer).now_or_never();
    let Some(Ok(told)) = read else {
        panic!("not read");
    };
    if let Some(told) = &told {
        let id = Space::founding().id();
        let local = meta.read(|state| History::read(state.kv(), id, &app));
        let local = local.now_or_never()?.ok()?.ok();
        assert_eq!(
            local.as_ref(),
            Some(told),
            "a replica reads as the leader does"
        );
    }
    told.map(|told| told.iter().map(Entry::to_string).collect())
}

/// Has `installer` put `body` as a version of `app` at `now`.
fn puts(meta: &Alone, app: &str, (body, debut): (&[u8], Debut), by: (Installer<'_>, u64)) {
    let sent = of_app(app, body, debut, &[body]);
    let done = deliver(meta, &space(), &sent, by).now_or_never();
    let installed = Installing::Installed(Space::founding());
    assert_eq!(done.unwrap().unwrap(), installed);
}

fn version(body: &[u8]) -> Edition {
    Edition::of(Digest::component(body))
}

#[test]
fn an_app_s_history_tells_each_change_and_who_made_it() {
    let meta = Alone::empty();
    let drawn = |seed| NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Transport);
    let (controller, stranger) = (drawn(1), drawn(2));
    let them = controller.to_string().parse().unwrap();
    drop(control(&meta, &space(), &them).now_or_never());
    let operator = Installer::Operator;
    let client = Installer::Client(&controller);

    puts(&meta, "shop", (b"one", Debut::Live), (operator, NOW));
    set_up(&meta, Space::founding().id());
    puts(&meta, "shop", (b"one", Debut::Live), (client, NOW + 1));
    puts(&meta, "shop", (b"two", Debut::Trial), (client, NOW + 2));
    puts(&meta, "shop", (b"two", Debut::Trial), (operator, NOW + 3));
    puts(&meta, "sho", (b"three", Debut::Live), (operator, NOW + 4));
    let principal = Principal::of(&controller);
    let (one, two, three) = (version(b"one"), version(b"two"), version(b"three"));
    let first = [
        format!("{} tried {two} controller {principal}", NOW + 2),
        format!("{NOW} live {one} operator"),
    ];
    assert_eq!(told(&meta, "shop", client).unwrap(), first);
    let other = [format!("{} live {three} operator", NOW + 4)];
    assert_eq!(told(&meta, "sho", operator).unwrap(), other);
    assert_eq!(told(&meta, "blog", operator), Some(vec![]));

    let switch = Install::Switch {
        app: "shop".parse().unwrap(),
        digest: Digest::component(b"two"),
    };
    for _twice in 0..2 {
        let done = install_as(&meta, &space(), &switch, client).now_or_never();
        assert!(matches!(done, Some(Ok(Installing::Installed(_)))));
    }
    let after = told(&meta, "shop", operator).unwrap();
    assert_eq!(after.len(), 3, "the second time changed nothing");
    let (at, what) = after[0].split_once(' ').unwrap();
    assert_eq!(what, format!("switched {two} controller {principal}"));
    assert!(at.parse::<u64>().unwrap() > 1_700_000_000, "by the clock");

    assert_eq!(told(&meta, "shop", Installer::Client(&stranger)), None);
    let call = Call::History(space(), "shop".parse().unwrap());
    let asks = |by| answer_client(&meta, &call, by).now_or_never().unwrap();
    assert_eq!(asks(&stranger), Some(Answer::History(None)));
    assert!(matches!(asks(&controller), Some(Answer::History(Some(told))) if told.0.len() == 3));

    let removal = Install::Removal("shop".parse().unwrap());
    drop(install_as(&meta, &space(), &removal, client).now_or_never());
    assert_eq!(told(&meta, "shop", operator), Some(vec![]));
    assert_eq!(
        told(&meta, "sho", operator).unwrap(),
        other,
        "another app's stays"
    );
}

//= docs/apps.md#see-who-published-what
//# The last 100 are kept, until the app is uninstalled.
#[test]
fn the_newest_changes_of_an_app_stay() {
    let meta = Alone::empty();
    let app: AppName = "shop".parse().unwrap();
    let of = (Space::founding().id(), &app);
    let counted = || told(&meta, "shop", Installer::Operator).unwrap();
    let many = 102;
    for at in 0..many {
        let mut txn = meta.begin().now_or_never().unwrap().unwrap();
        let act = Act::new(Author::Operator, at);
        note(&mut txn, of, (Change::Live, version(b"one")), &act).unwrap();
        let _version = txn.commit().now_or_never().unwrap().unwrap();
        let there = usize::try_from(at).unwrap() + 1;
        assert_eq!(counted().len(), there.min(100));
    }
    let told = counted();
    let at = |entry: &String| entry.split_once(' ').unwrap().0.parse::<u64>().unwrap();
    let whens: Vec<u64> = told.iter().map(at).collect();
    let newest: Vec<u64> = (2..many).rev().collect();
    assert_eq!(whens, newest);
}
