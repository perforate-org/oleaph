use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_meta::Leaving;
use oleaph_storage::{
    Allowance, AppName, Bodies, Debut, Destinations, Digest, Edition, Editions, Fuel, Heap,
    Install, Lineup, Listed, Outcome, ReadFuel, Revision, Searchable, Version, Writers,
};

use super::{ERASING, Shape, Step, Steps, asserted, changes, listed, naming, recounted};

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

#[test]
fn whoever_installs_a_version_is_told_which() {
    let digest = Digest::component(b"a");
    let switch = Install::Switch {
        app: app("shop"),
        digest,
    };
    let version = Edition::of(digest);
    assert_eq!(
        naming(&switch, "ok"),
        format!("ok: version {version} of shop")
    );
    let removal = Install::Removal(app("shop"));
    assert_eq!(naming(&removal, "ok"), "ok");
}

#[test]
fn the_versions_kept_are_listed() {
    let [a, b, c] = [b"a", b"b", b"c"].map(|body| Digest::component(body));
    let mut kept = Editions::new(a);
    kept.take(b, Debut::Live);
    kept.take(c, Debut::Trial);
    let [a, b, c] = [a, b, c].map(Edition::of);
    assert_eq!(listed(&kept), format!("live {b}\nbefore {a}\ntried {c}"));
}
