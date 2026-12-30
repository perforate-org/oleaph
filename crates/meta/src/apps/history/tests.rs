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

/// A history of a few entries.
pub(crate) fn histories() -> impl Strategy<Value = History> {
    let bodies = any::<[u8; 4]>().prop_map(|seed| Edition::of(Digest::component(&seed)));
    let entries = (any::<u64>(), bodies)
        .prop_map(|(at, version)| Entry::new(at, (Change::Tried, version), Author::Operator));
    proptest::collection::vec(entries, 0..4).prop_map(History::new)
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
        let local = meta.read(|state| super::history(state.kv(), id, &app));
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
    assert!(
        matches!(asks(&controller), Some(Answer::History(Some(told))) if told.iter().len() == 3)
    );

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

#[test]
fn what_nobody_may_ask_an_app_is_recorded_with_who_said_so() {
    let meta = Alone::empty();
    let shop: AppName = "shop".parse().unwrap();
    let id = Space::founding().id();
    let key = NodeSecret::from_seed([1; 32]).public_key(KeyPurpose::Transport);
    drop(control(&meta, &space(), &key.to_string().parse().unwrap()).now_or_never());
    let client = Installer::Client(&key);
    let pause = |change: &str, by| {
        let install = Install::Pause {
            app: shop.clone(),
            pausing: change.parse().unwrap(),
        };
        let done = install_as(&meta, &space(), &install, by).now_or_never();
        assert!(matches!(done, Some(Ok(Installing::Installed(_)))));
    };
    let registry = || {
        let read = meta.read(|state| crate::Registry::read(state.kv()));
        read.now_or_never().unwrap().unwrap().unwrap()
    };
    let pauses = || {
        let registry = registry();
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let read = crate::Registry::decode(&mut Reader::new(&out));
        assert_eq!(read, Ok(registry.clone()));
        let pauses = registry.pauses(id);
        let each = pauses.map(|(app, pauses)| format!("{app} {pauses}"));
        each.collect::<Vec<_>>()
    };
    let told = || {
        let told = told(&meta, "shop", Installer::Operator).unwrap();
        let each = told.iter().map(|entry| entry.split_once(' ').unwrap().1);
        each.map(ToOwned::to_owned).collect::<Vec<_>>()
    };
    pause("paused:/early@5", Installer::Operator);
    assert_eq!(pauses(), ["shop /early@5"]);
    assert!(told().is_empty(), "it is not installed");

    puts(
        &meta,
        "shop",
        (b"one", Debut::Live),
        (Installer::Operator, NOW),
    );
    set_up(&meta, id);
    pause("paused:POST+/buy@9", client);
    pause("paused:POST+/buy@9", client);
    pause("unpaused:/early", Installer::Operator);
    pause("unpaused:/other", Installer::Operator);
    assert_eq!(pauses(), ["shop POST+/buy@9"]);
    let (one, principal) = (version(b"one"), Principal::of(&key));
    let expected = [
        format!("unpaused:/early {one} operator"),
        format!("paused:POST+/buy@9 {one} controller {principal}"),
        format!("live {one} operator"),
    ];
    assert_eq!(told(), expected);
    pause("pauses:none", client);
    assert!(pauses().is_empty());

    pause("paused:/*@9", client);
    let removal = Install::Removal(shop.clone());
    drop(install_as(&meta, &space(), &removal, client).now_or_never());
    assert!(pauses().is_empty(), "gone with the app");
}
