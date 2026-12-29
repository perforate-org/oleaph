use futures_util::FutureExt as _;
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Transaction as _;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Config, Install, KvState, Manifest, Start, Sure as _};
use proptest::prelude::*;

use super::{Came, MOST_TOLD, Progress, Started, progress, settle};
use crate::alone::Alone;
use crate::apps::bodies::disuse::is_any_left;
use crate::apps::history::{Act, Author};
use crate::apps::tests::{Applying, recording, shop};
use crate::apps::{Apps, record_version};
use crate::nodes::placement::Reported;
use crate::registry::{Registry, space_key};
use crate::space::{Assurance, Space, SpaceName};
use crate::started;

/// Has `meta` hear that the shop of `space`, which was installed once, is set
/// up.
pub(crate) fn set_up(meta: &Alone, space: SpaceId) {
    let up = Started::new((space, shop()), 1, Came::Up);
    let reported = started(meta, &up).now_or_never();
    assert!(matches!(reported, Some(Ok(Reported::Recorded))));
}

const GAMES: SpaceId = SpaceId::new(2);

fn version(body: &[u8]) -> Install {
    Install::App {
        app: shop(),
        body: body.to_vec(),
    }
}

fn read(state: &KvState) -> Apps {
    Apps::read(state, Ok).unwrap()
}

/// How far the shop came, if it is installed.
fn start(state: &KvState) -> Option<Start> {
    let apps = read(state);
    let mut of = apps.of(GAMES).map(|(_, editions)| editions.start());
    of.next()
}

/// Has `state` hear that `came` of the shop's install `number`: whether that
/// is news.
fn hears(state: &mut KvState, number: u64, came: Came) -> bool {
    let said = Started::new((GAMES, shop()), number, came);
    settle(&mut Applying::new(state), &said).unwrap()
}

#[test]
fn an_app_runs_once_its_shard_says_that_it_is_set_up() {
    let mut kv = KvState::default();
    recording(&mut kv, GAMES, &version(b"one"));
    assert_eq!(start(&kv), Some(Start::Starting(1)));
    assert!(!hears(&mut kv, 2, Came::Up), "no such install");
    assert!(hears(&mut kv, 1, Came::Up));
    assert_eq!(start(&kv), Some(Start::Running));
    assert!(!hears(&mut kv, 1, Came::Up), "it runs already");
    assert!(!hears(&mut kv, 1, Came::Failed("late".into())));
    recording(&mut kv, GAMES, &version(b"two"));
    assert_eq!(start(&kv), Some(Start::Running), "the next needs none");
}

#[test]
fn what_came_of_an_install_is_a_change_of_the_versions() {
    let mut kv = KvState::default();
    let changes = |state: &KvState| read(state).revision(GAMES).get();
    recording(&mut kv, GAMES, &version(b"one"));
    assert_eq!(changes(&kv), 1);
    assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
    assert_eq!(changes(&kv), 2, "the app is gone");
    assert!(is_any_left(&kv).sure(), "and its body is to go");
    recording(&mut kv, GAMES, &version(b"one"));
    assert!(!is_any_left(&kv).sure(), "it is needed again");
    assert!(hears(&mut kv, 2, Came::Up));
    assert_eq!(changes(&kv), 4, "it takes calls");
    assert!(!is_any_left(&kv).sure());
    assert!(!hears(&mut kv, 2, Came::Up));
    assert_eq!(changes(&kv), 4, "no news");
}

#[test]
fn a_first_install_tells_how_far_it_is() {
    let mut kv = KvState::default();
    let far = |state: &mut KvState| progress(&mut Applying::new(state), (GAMES, &shop())).unwrap();
    assert_eq!(far(&mut kv), Progress::Absent);
    recording(&mut kv, GAMES, &version(b"one"));
    assert_eq!(far(&mut kv), Progress::Starting);
    assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
    assert_eq!(far(&mut kv), Progress::Failed("no currency".into()));
    recording(&mut kv, GAMES, &version(b"one"));
    assert!(hears(&mut kv, 2, Came::Up));
    assert_eq!(far(&mut kv), Progress::Running);
}

#[test]
fn what_is_said_of_an_install_replaced_changes_nothing() {
    let mut kv = KvState::default();
    recording(&mut kv, GAMES, &version(b"one"));
    recording(&mut kv, GAMES, &version(b"two"));
    assert_eq!(start(&kv), Some(Start::Starting(2)));
    let apps = read(&kv);
    let (_, editions) = apps.of(GAMES).next().unwrap();
    assert!(editions.before().is_empty(), "the first never ran");
    assert!(!hears(&mut kv, 1, Came::Up));
    assert!(!hears(&mut kv, 1, Came::Failed("old".into())));
    assert_eq!(start(&kv), Some(Start::Starting(2)));
    // Nor when the app was removed between.
    recording(&mut kv, GAMES, &Install::Removal(shop()));
    assert!(!hears(&mut kv, 2, Came::Up), "it is gone");
    recording(&mut kv, GAMES, &version(b"two"));
    assert_eq!(start(&kv), Some(Start::Starting(3)));
}

#[test]
fn a_setup_that_failed_leaves_its_reason_until_the_next() {
    let mut kv = KvState::default();
    let config = Config::new(*b"{}").unwrap();
    let telling = |told: &Config| Install::Config {
        app: shop(),
        config: told.clone(),
    };
    recording(&mut kv, GAMES, &telling(&config));
    recording(&mut kv, GAMES, &version(b"one"));
    assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
    assert_eq!(start(&kv), None);
    let apps = read(&kv);
    assert_eq!(
        apps.failed(GAMES).collect::<Vec<_>>(),
        [(&shop(), "no currency")]
    );
    assert_eq!(
        apps.configs(GAMES).collect::<Vec<_>>(),
        [(&shop(), &config)],
        "the next may be told the same"
    );
    let mut encoded = Vec::new();
    apps.encode(&mut encoded).unwrap();
    assert_eq!(Apps::decode(&mut Reader::new(&encoded), Ok), Ok(apps));

    recording(&mut kv, GAMES, &version(b"two"));
    assert_eq!(read(&kv).failed(GAMES).count(), 0, "it is tried anew");
    recording(&mut kv, GAMES, &telling(&Config::default()));
    assert_eq!(read(&kv).configs(GAMES).count(), 0);
    recording(&mut kv, GAMES, &telling(&config));
    assert!(hears(&mut kv, 2, Came::Failed("still none".into())));
    recording(&mut kv, GAMES, &Install::Removal(shop()));
    assert_eq!(read(&kv).failed(GAMES).count(), 0, "forgotten");
    assert_eq!(read(&kv).configs(GAMES).count(), 0);
}

#[test]
fn a_registry_tells_why_an_app_is_not_there() {
    let mut kv = KvState::default();
    let name: SpaceName = "games".parse().unwrap();
    let mut space = Vec::new();
    Space::new(GAMES, Assurance::Cft)
        .encode(&mut space)
        .unwrap();
    Applying::new(&mut kv).put(space_key(&name), space);
    recording(&mut kv, GAMES, &version(b"one"));
    assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
    let registry = Registry::read(&kv).unwrap();
    let failed: Vec<_> = registry.failed(GAMES).collect();
    assert_eq!(failed, [(&shop(), "no currency")]);
    assert_eq!(registry.failed(SpaceId::DEFAULT).count(), 0);
}

#[test]
fn installs_are_numbered_over_all_apps_of_a_space() {
    let mut kv = KvState::default();
    let mut begin = |space: u32, app: &str| {
        let app: AppName = app.parse().unwrap();
        let space = SpaceId::new(space);
        let (manifest, _) = Manifest::of(b"one");
        let mut txn = Applying::new(&mut kv);
        let live = oleaph_storage::Debut::Live;
        let act = Act::new(Author::Operator, 0);
        assert!(record_version(&mut txn, (space, &app), (&manifest, live), &act).unwrap());
        let apps = read(&kv);
        let mut of = apps.of(space).filter(|(name, _)| **name == app);
        of.next().unwrap().1.start()
    };
    assert_eq!(begin(2, "shop"), Start::Starting(1));
    assert_eq!(begin(2, "cart"), Start::Starting(2));
    assert_eq!(begin(3, "shop"), Start::Starting(1));
}

#[test]
fn a_long_reason_is_cut_between_characters() {
    let long = "é".repeat(MOST_TOLD);
    let said = Started::new((GAMES, shop()), 1, Came::Failed(format!("x{long}")));
    let Came::Failed(kept) = &said.came else {
        panic!("it failed");
    };
    assert_eq!(kept.len(), MOST_TOLD - 1);
}

#[test]
fn an_unknown_tag_is_no_report() {
    let mut encoded = Vec::new();
    let up = Started::new((GAMES, shop()), 1, Came::Up);
    up.encode(&mut encoded).unwrap();
    *encoded.last_mut().unwrap() = 2;
    let read = Started::decode(&mut Reader::new(&encoded));
    assert_eq!(read, Err(DecodeError::Tag(2)));
    let far = Progress::decode(&mut Reader::new(&[4]));
    assert_eq!(far, Err(DecodeError::Tag(4)));
}

proptest! {
    #[test]
    fn reading_a_report_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        drop(Started::decode(&mut Reader::new(&bytes)));
    }
}
