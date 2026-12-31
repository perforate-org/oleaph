use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_meta::{Came, Leaving, Started};
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Abort, Allowance, AppName, Bodies, Candidate, Cohort, Config, Debut, Destinations, Digest,
    Editions, Fuel, Heap, Install, Lineup, Listed, Outcome, ReadFuel, Revision, Searchable, Start,
    Version, Writers,
};

use super::{
    Deadline, ERASING, Mark, Pausing, Shape, Step, Steps, asserted, changes, failure, paused,
    recounted,
};

fn app(name: &str) -> AppName {
    name.parse().unwrap()
}

fn these(apps: &[(&str, &[u8])]) -> BTreeMap<AppName, Editions> {
    apps.iter()
        .map(|&(name, body)| (app(name), Editions::new(Digest::component(body))))
        .collect()
}

/// A shard with `apps` that anyone writes, with the default fuel, whose
/// apps call nowhere.
fn with(apps: &[(&str, &[u8])]) -> Shape {
    Shape {
        apps: these(apps),
        ..Shape::default()
    }
}

/// `shape` as it was after `changes` changes of its apps.
fn at(changes: u64, shape: Shape) -> Shape {
    Shape {
        revision: Revision::new(changes),
        ..shape
    }
}

/// The lineup after `changes` changes: the apps that run the version of a
/// body, and those left alone.
fn lineup(changes: u64, apps: &[(&str, Option<&[u8]>)]) -> Install {
    let listed = |body: Option<&[u8]>| {
        body.map_or(Listed::Awaited, |body| {
            Listed::Recorded(Editions::new(Digest::component(body)))
        })
    };
    let apps = apps.iter().map(|&(name, body)| (app(name), listed(body)));
    Install::Versions(Lineup::new(Revision::new(changes), apps.collect()))
}

/// Whether `digest` is of a version these tests record, but not `lost`.
fn ready(digest: Digest) -> bool {
    [b"shop 1".as_slice(), b"shop 2", b"cart"]
        .into_iter()
        .any(|body| Digest::component(body) == digest)
}

#[test]
fn a_shard_that_has_what_the_records_say_changes_nothing() {
    let shape = Shape {
        writers: Writers::Apps,
        ..with(&[("shop", b"shop 1"), ("cart", b"cart")])
    };
    assert_eq!(changes(shape.clone(), &shape, ready), []);
}

#[test]
fn a_stand_in_that_is_no_more_goes_with_what_it_kept() {
    let recorded = Shape {
        leaving: BTreeMap::from([
            (app("shop-pr-1"), Leaving::Erased),
            (app("shop-pr-2"), Leaving::Erased),
            (app("shop-pr-3"), Leaving::Removed),
        ]),
        ..at(4, with(&[("shop", b"shop 1")]))
    };
    let installed = |changes, others: &[(&str, &[u8])]| at(changes, with(others));
    let there: [(&str, &[u8]); 4] = [
        ("old", b"old"),
        ("shop", b"shop 1"),
        ("shop-pr-1", b"shop 2"),
        ("shop-pr-3", b"shop 2"),
    ];
    let gone = || {
        [
            Install::Erasure(app("shop-pr-1")),
            Install::Removal(app("shop-pr-3")),
        ]
    };
    // The others go at once, and it stays until all it kept is erased.
    let left_alone = [
        ("shop", Some(b"shop 1".as_slice())),
        ("shop-pr-1", None),
        ("shop-pr-3", None),
    ];
    assert_eq!(
        changes(recorded.clone(), &installed(3, &there), ready),
        [&[lineup(4, &left_alone)][..], &gone()].concat()
    );
    // One may have lasted long enough with no change of the records.
    assert_eq!(
        changes(recorded.clone(), &installed(4, &there[1..]), ready),
        gone()
    );
    assert_eq!(
        changes(recorded, &installed(3, &there[1..2]), ready),
        [lineup(4, &left_alone[..1])]
    );
}

#[test]
fn an_app_that_went_from_a_shard_alone_comes_back() {
    let recorded = at(4, with(&[("shop", b"shop 1"), ("cart", b"cart")]));
    let whole = [
        ("cart", Some(b"cart".as_slice())),
        ("shop", Some(b"shop 1".as_slice())),
    ];
    assert_eq!(
        changes(recorded, &at(4, with(&[("shop", b"shop 1")])), ready),
        [lineup(4, &whole)]
    );
}

#[tokio::test]
async fn nothing_is_erased_that_the_leader_does_not_say_is_gone() {
    let removes = || Install::Removal(app("old"));
    let erases = || Install::Erasure(app("shop-pr-1"));
    let both = || vec![removes(), erases()];
    let says = |latest: Option<Vec<Install>>| async { latest };
    assert_eq!(asserted(both(), says(Some(both()))).await, both());
    assert_eq!(asserted(both(), says(Some(vec![]))).await, []);
    assert_eq!(asserted(both(), says(None)).await, [removes()]);
    // It is not asked where nothing is to be erased.
    let never = std::future::pending();
    let done = asserted(vec![removes()], never).now_or_never();
    assert_eq!(done, Some(vec![removes()]));
}

#[test]
fn an_app_is_erased_once_it_is_no_longer_installed() {
    let (gone, shop) = (app("shop-pr-1"), app("shop"));
    let erases = Install::Erasure(gone.clone());
    let came = |done: Result<Outcome, ()>, change: &Install, there: &[AppName]| {
        Step::of(&done, change, there.iter())
    };
    let done = || Ok(Outcome::Committed(Version::ZERO));
    let both = [gone.clone(), shop.clone()];
    assert_eq!(came(done(), &erases, &both), Step::Partial);
    assert_eq!(came(done(), &erases, &[shop]), Step::Whole);
    assert_eq!(came(done(), &Install::Removal(gone), &both), Step::Whole);
    assert_eq!(came(Err(()), &erases, &both), Step::Refused);
}

#[test]
fn a_change_is_proposed_until_it_is_whole() {
    for (steps, applied) in [
        (vec![Step::Whole], 1),
        (vec![Step::Partial, Step::Partial, Step::Whole], 3),
        (vec![Step::Partial, Step::Refused], 1),
        (vec![Step::Refused], 0),
        (vec![Step::Partial; ERASING], ERASING),
    ] {
        let mut counted = Steps::default();
        let mut left = steps.iter();
        let ended = left.find(|step| counted.after(**step).is_break());
        assert!(ended.is_some(), "{steps:?}");
        assert_eq!((counted.0, left.len()), (applied, 0), "{steps:?}");
    }
}

#[test]
fn the_apps_recorded_replace_those_installed_together() {
    let recorded = at(4, with(&[("shop", b"shop 2"), ("cart", b"cart")]));
    let installed = at(2, with(&[("shop", b"shop 1"), ("old", b"old")]));
    assert_eq!(
        changes(recorded, &installed, ready),
        [lineup(
            4,
            &[("cart", Some(b"cart")), ("shop", Some(b"shop 2"))]
        )]
    );
}

#[test]
fn records_behind_what_a_shard_took_change_no_app() {
    let recorded = at(2, with(&[("shop", b"shop 1")]));
    let installed = at(3, with(&[("shop", b"shop 2")]));
    assert_eq!(changes(recorded, &installed, ready), []);
}

#[test]
fn a_shard_whose_apps_are_those_recorded_is_told_the_revision_once() {
    let apps = with(&[("shop", b"shop 1")]);
    assert_eq!(
        changes(at(3, apps.clone()), &at(1, apps), ready),
        [lineup(3, &[("shop", Some(b"shop 1"))])]
    );
}

#[test]
fn a_version_that_is_not_ready_waits_and_holds_no_other_app_up() {
    let old = [("cart", b"cart".as_slice()), ("shop", b"shop 1")];
    let lost = at(2, with(&[("cart", b"cart"), ("shop", b"lost")]));
    assert_eq!(changes(lost.clone(), &at(1, with(&old)), ready), []);
    let removed = at(1, with(&[old[0], old[1], ("old", b"old")]));
    let without = lineup(2, &[("cart", Some(b"cart")), ("shop", None)]);
    assert_eq!(changes(lost.clone(), &removed, ready), [without]);
    let other = at(1, with(&[("shop", b"shop 1")]));
    let beside = lineup(2, &[("cart", Some(b"cart")), ("shop", None)]);
    assert_eq!(changes(lost, &other, ready), [beside]);
}

#[test]
fn other_writers_fuel_destinations_and_search_follow_the_apps() {
    let destinations: Destinations = "api.example.com:443".parse().unwrap();
    let recorded = Shape {
        writers: Writers::Apps,
        allowance: Allowance::new(Fuel::new(7), ReadFuel::MOST, Heap::MOST, Bodies::MOST),
        destinations: destinations.clone(),
        searchable: Searchable::Text,
        ..at(1, with(&[("shop", b"shop 1")]))
    };
    assert_eq!(
        changes(recorded, &with(&[]), ready),
        [
            lineup(1, &[("shop", Some(b"shop 1"))]),
            Install::Writers(Writers::Apps),
            Install::Fuel(Fuel::new(7)),
            Install::ReadFuel(ReadFuel::MOST),
            Install::Heap(Heap::MOST),
            Install::Bodies(Bodies::MOST),
            Install::Destinations(destinations),
            Install::Searchable(Searchable::Text),
        ]
    );
}

#[test]
fn grants_follow_their_records_and_none_recorded_takes_them_away() {
    let grants = |text: &str| text.parse::<oleaph_storage::Grants>().unwrap();
    let granted = |pairs: &[(&str, &str)]| Shape {
        grants: pairs
            .iter()
            .map(|&(name, text)| (app(name), grants(text)))
            .collect(),
        ..with(&[])
    };
    let recorded = granted(&[("cart", "read:users/"), ("shop", "write:orders/")]);
    let installed = granted(&[("cart", "read:users/"), ("old", "read:a")]);
    assert_eq!(
        changes(recorded.clone(), &installed, ready),
        [
            Install::Grants {
                app: app("old"),
                grants: oleaph_storage::Grants::NONE,
            },
            Install::Grants {
                app: app("shop"),
                grants: grants("write:orders/"),
            },
        ]
    );
    assert_eq!(
        changes(recorded.clone(), &recorded, ready),
        [],
        "as recorded"
    );
}

#[test]
fn curbs_follow_the_meta_shards_judgement_and_none_frees() {
    use oleaph_storage::Curb;
    let curbs = |curbed: &[(&str, Curb)]| {
        curbed
            .iter()
            .map(|&(name, curb)| (app(name), curb))
            .collect::<BTreeMap<_, _>>()
    };
    let recorded = Shape {
        curbs: curbs(&[("cart", Curb::Exhausted), ("shop", Curb::Full)]),
        ..with(&[])
    };
    let installed = Shape {
        curbs: curbs(&[("old", Curb::Full), ("shop", Curb::Full)]),
        ..with(&[])
    };
    assert_eq!(
        changes(recorded, &installed, ready),
        [
            Install::Curb {
                app: app("cart"),
                curb: Curb::Exhausted,
            },
            Install::Curb {
                app: app("old"),
                curb: Curb::Free,
            },
        ]
    );
}

#[test]
fn pauses_go_first_and_as_a_whole() {
    let pauses = |paused: &[(&str, &str)]| {
        let each = paused.iter();
        each.map(|&(name, pauses)| (app(name), pauses.parse().unwrap()))
            .collect::<BTreeMap<_, oleaph_storage::Pauses>>()
    };
    let recorded = Shape {
        pauses: pauses(&[("cart", "/a@7"), ("shop", "/b@8,/c@9")]),
        writers: Writers::Apps,
        ..with(&[])
    };
    let installed = Shape {
        pauses: pauses(&[("cart", "/a@7"), ("old", "/*@7"), ("shop", "/b@8")]),
        ..with(&[])
    };
    let only = |name: &str, all: &str| Install::Pause {
        app: app(name),
        pausing: Pausing::Only(all.parse().unwrap()),
    };
    assert_eq!(
        changes(recorded, &installed, ready),
        [
            only("old", "none"),
            only("shop", "/b@8,/c@9"),
            Install::Writers(Writers::Apps),
        ]
    );
}

#[test]
fn pauses_are_told_with_when_they_end() {
    let at = Deadline::from_millis;
    let shop = app("shop");
    let pauses = "POST+/buy@1800000000500,/*@1800000060000".parse().unwrap();
    assert_eq!(
        paused(&shop, &pauses, at(0)),
        "/* until 2027-01-15T08:01:00Z\nPOST /buy until 2027-01-15T08:00:00Z"
    );
    assert_eq!(
        paused(&shop, &pauses, at(1_800_000_000_500)),
        "/* until 2027-01-15T08:01:00Z"
    );
    let none = paused(&shop, &pauses, at(1_800_000_060_000));
    assert_eq!(none, "ok: shop is not paused");
    let history = "1800000000 paused:POST+/buy@1800000060000 000000000000 operator\n\
                   1800000000 unpaused:/buy 000000000000 operator\n\
                   1800000000 pauses:none 000000000000 operator";
    let told = recounted(&shop, &history.parse().unwrap());
    let whats: Vec<_> = told
        .lines()
        .map(|line| line.strip_prefix("2027-01-15T08:00:00Z ").unwrap())
        .collect();
    let expected = [
        "paused POST /buy until 2027-01-15T08:01:00Z 000000000000 operator",
        "unpaused /buy 000000000000 operator",
        "unpaused 000000000000 operator",
    ];
    assert_eq!(whats, expected);
}

#[test]
fn a_version_tried_goes_with_the_one_that_runs_and_holds_it_up_for_nothing() {
    let installed = at(1, with(&[("shop", b"shop 1")]));
    let mut recorded = at(2, installed.clone());
    let shop = recorded.apps.get_mut(&app("shop")).unwrap();
    shop.take(Digest::component(b"lost"), Debut::Trial);
    let asked = std::cell::RefCell::new(Vec::new());
    let made = changes(recorded.clone(), &installed, |digest| {
        asked.borrow_mut().push(digest);
        ready(digest)
    });
    assert_eq!(
        made,
        [Install::Versions(Lineup::new(
            Revision::new(2),
            BTreeMap::from([(
                app("shop"),
                Listed::Recorded(recorded.apps[&app("shop")].clone()),
            )]),
        ))]
    );
    assert!(
        asked.borrow().contains(&Digest::component(b"lost")),
        "though it begins to be made ready"
    );
}

/// `apps`, each of which the install `number` has start.
fn starting(apps: &[(&str, &[u8])], number: u64) -> Shape {
    let mut shape = with(apps);
    for editions in shape.apps.values_mut() {
        *editions = editions.clone().at(Start::Starting(number));
    }
    shape
}

/// The setup of `name` as `recorded` says.
fn setup(recorded: &Shape, name: &str) -> Install {
    Install::Setup {
        revision: recorded.revision,
        app: app(name),
        editions: recorded.apps[&app(name)].clone(),
    }
}

/// `installed`, on the shard that holds the first key of the shop.
fn marked(installed: Shape, mark: Mark) -> Shape {
    Shape {
        marks: BTreeMap::from([(app("shop"), mark)]),
        ..installed
    }
}

#[test]
fn a_setup_runs_with_its_config_and_grants() {
    let config = Config::new(*b"{}").unwrap();
    let grants: oleaph_storage::Grants = "read:users/".parse().unwrap();
    let recorded = Shape {
        configs: BTreeMap::from([(app("shop"), config.clone())]),
        grants: BTreeMap::from([(app("shop"), grants.clone())]),
        ..at(1, starting(&[("shop", b"shop 1")], 1))
    };
    let setup = setup(&recorded, "shop");
    assert_eq!(
        changes(recorded, &marked(with(&[]), Mark::Unset), ready),
        [
            Install::Config {
                app: app("shop"),
                config,
            },
            Install::Grants {
                app: app("shop"),
                grants,
            },
            setup,
        ]
    );
}

#[test]
fn an_app_starts_once_on_the_shard_of_its_first_key() {
    let shop = [("shop", b"shop 1".as_slice())];
    let recorded = at(2, starting(&shop, 1));
    let start = [setup(&recorded, "shop")];
    let made = |installed: Shape, mark| {
        let installed = marked(at(1, installed), mark);
        changes(recorded.clone(), &installed, ready)
    };

    assert_eq!(made(with(&[]), Mark::Unset), start, "to set up");
    let up = marked(at(1, with(&shop)), Mark::Set);
    assert!(up.runs(&app("shop"), &recorded.apps[&app("shop")]));
    // It has what the records say from then on, and all the more once the meta
    // shard heard.
    let running = [lineup(2, &[("shop", Some(b"shop 1"))])];
    assert_eq!(changes(recorded.clone(), &up, ready), running);
    assert_eq!(changes(recorded.clone(), &at(2, up), ready), []);
    // Whichever shard set up the app, one that has the mark from it runs it
    // at once.
    assert_eq!(made(recorded.clone(), Mark::Set), start);
    assert_eq!(made(with(&shop), Mark::Unset), start);
}

#[test]
fn a_setup_waits_for_its_version_and_not_for_the_other_apps() {
    let apps = [("cart", b"cart".as_slice()), ("shop", b"shop 1")];
    let recorded = at(2, starting(&apps, 1));
    let holder = marked(at(1, with(&[])), Mark::Unset);
    let mut others = starting(&apps[..1], 1).apps;
    let cart = Listed::Recorded(others.remove(&app("cart")).unwrap());
    let beside = BTreeMap::from([(app("cart"), cart), (app("shop"), Listed::Awaited)]);
    let beside = Install::Versions(Lineup::new(Revision::new(2), beside));
    assert_eq!(
        changes(recorded.clone(), &holder, ready),
        [beside, setup(&recorded, "shop")]
    );
    let lost = at(2, starting(&[("shop", b"lost")], 1));
    assert_eq!(changes(lost, &holder, ready), []);
}

#[test]
fn records_behind_what_a_shard_took_set_no_app_up() {
    let recorded = at(2, starting(&[("shop", b"shop 1")], 1));
    let holder = |changes| marked(at(changes, with(&[])), Mark::Unset);
    let start = [setup(&recorded, "shop")];
    assert_eq!(changes(recorded.clone(), &holder(2), ready), start);
    assert_eq!(changes(recorded, &holder(3), ready), []);
}

#[test]
fn an_app_waits_on_the_other_shards_until_it_is_set_up() {
    let shop = [("shop", b"shop 1".as_slice())];
    let recorded = at(1, starting(&shop, 1));
    let start = |shape: &Shape| {
        let listed = Listed::Recorded(shape.apps[&app("shop")].clone());
        let apps = BTreeMap::from([(app("shop"), listed)]);
        [Install::Versions(Lineup::new(shape.revision, apps))]
    };
    let made = |says: &Shape, installed| changes(says.clone(), installed, ready);
    let without = with(&[]);
    assert_eq!(made(&recorded, &without), start(&recorded));
    assert_eq!(made(&recorded, &recorded), []);
    assert!(!recorded.runs(&app("shop"), &recorded.apps[&app("shop")]));
    let up = at(2, with(&shop));
    assert_eq!(made(&up, &recorded), start(&up), "it takes calls now");
}

#[test]
fn only_the_shard_that_set_an_app_up_tells_that() {
    let space = SpaceId::new(7);
    let shop = [("shop", b"shop 1".as_slice())];
    let recorded = starting(&shop, 3);
    let marked = |mark| marked(with(&shop), mark);
    let told = |shard: &Shape, meta: &Shape| shard.set_up(space, meta.apps.iter());
    let up = Started::new((space, app("shop")), 3, Came::Up);
    assert_eq!(told(&marked(Mark::Set), &recorded), [up]);
    assert_eq!(told(&marked(Mark::Unset), &recorded), []);
    assert_eq!(told(&recorded, &recorded), [], "it waits for another");
    assert_eq!(told(&marked(Mark::Set), &with(&shop)), [], "it was heard");
}

#[test]
fn only_a_setup_that_failed_is_told_as_one() {
    let space = SpaceId::new(7);
    let failed = Outcome::Aborted(Abort::Unstarted(b"no currency".to_vec()));
    let start = |start| Install::Setup {
        revision: Revision::new(1),
        app: app("shop"),
        editions: Editions::new(Digest::component(b"shop 1")).at(start),
    };
    assert_eq!(
        failure(space, &start(Start::Starting(3)), &failed),
        Some(Started::new(
            (space, app("shop")),
            3,
            Came::Failed("no currency".to_owned())
        ))
    );
    assert_eq!(failure(space, &start(Start::Running), &failed), None);
    let held = Outcome::Aborted(Abort::Crowded);
    assert_eq!(failure(space, &start(Start::Starting(3)), &held), None);
    let removal = Install::Removal(app("shop"));
    assert_eq!(failure(space, &removal, &failed), None);
}

#[test]
fn a_version_for_some_people_goes_once_it_is_ready_too() {
    let mut recorded = with(&[("shop", b"shop 1")]);
    let installed = recorded.clone();
    let shop = recorded.apps.get_mut(&app("shop")).unwrap();
    let lost = Digest::component(b"lost");
    assert!(shop.begin(Candidate::new(lost, Cohort::new(1, "5%".parse().unwrap()))));
    let asked = std::cell::RefCell::new(Vec::new());
    let made = changes(recorded.clone(), &installed, |digest| {
        asked.borrow_mut().push(digest);
        digest != Digest::component(b"shop 1")
    });
    assert_eq!(made, [], "one of the two is not");
    assert!(
        asked.borrow().contains(&lost),
        "though the other begins to be made ready"
    );
    assert_eq!(changes(recorded.clone(), &installed, ready), []);
    assert_eq!(
        changes(recorded.clone(), &installed, |_| true),
        [Install::Versions(Lineup::new(
            recorded.revision,
            recorded
                .apps
                .iter()
                .map(|(app, editions)| (app.clone(), Listed::Recorded(editions.clone())))
                .collect()
        ))]
    );
}

#[test]
fn a_history_is_told_in_lines_with_the_time_of_day() {
    let shop = "shop".parse().unwrap();
    let kept = "1798410840 live 3fa85f64a1b2 operator\n0 tried 0b9c2d7e44f1 operator\n";
    assert_eq!(
        recounted(&shop, &kept.parse().unwrap()),
        "2026-12-27T22:34:00Z live 3fa85f64a1b2 operator\n\
         1970-01-01T00:00:00Z tried 0b9c2d7e44f1 operator"
    );
    let none = recounted(&shop, &"".parse().unwrap());
    assert_eq!(none, "ok: shop has no history");
}
