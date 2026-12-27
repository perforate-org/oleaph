use std::collections::BTreeMap;

use oleaph_storage::{
    Allowance, AppName, Bodies, Debut, Destinations, Digest, Editions, Fuel, Heap, Install,
    ReadFuel, Searchable, Writers,
};

use super::{Shape, changes};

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
fn a_missing_or_older_app_is_installed_and_an_unrecorded_one_removed() {
    let recorded = with(&[("shop", b"shop 2"), ("cart", b"cart")]);
    let installed = with(&[("shop", b"shop 1"), ("old", b"old")]);
    assert_eq!(
        changes(recorded, &installed, ready),
        [
            Install::Versions {
                app: app("cart"),
                editions: Editions::new(Digest::component(b"cart")),
            },
            Install::Versions {
                app: app("shop"),
                editions: Editions::new(Digest::component(b"shop 2")),
            },
            Install::Removal(app("old")),
        ]
    );
}

#[test]
fn a_version_that_is_not_ready_waits() {
    let made = changes(with(&[("shop", b"lost")]), &with(&[]), ready);
    assert_eq!(made, []);
}

#[test]
fn other_writers_fuel_destinations_and_search_follow_the_apps() {
    let destinations: Destinations = "api.example.com:443".parse().unwrap();
    let recorded = Shape {
        writers: Writers::Apps,
        allowance: Allowance::new(Fuel::new(7), ReadFuel::MOST, Heap::MOST, Bodies::MOST),
        destinations: destinations.clone(),
        searchable: Searchable::Text,
        ..with(&[("shop", b"shop 1")])
    };
    assert_eq!(
        changes(recorded, &with(&[]), ready),
        [
            Install::Versions {
                app: app("shop"),
                editions: Editions::new(Digest::component(b"shop 1")),
            },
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
    let mut recorded = with(&[("shop", b"shop 1")]);
    let installed = recorded.clone();
    let shop = recorded.apps.get_mut(&app("shop")).unwrap();
    shop.take(Digest::component(b"lost"), Debut::Trial);
    let asked = std::cell::RefCell::new(Vec::new());
    let made = changes(recorded.clone(), &installed, |digest| {
        asked.borrow_mut().push(digest);
        ready(digest)
    });
    assert_eq!(
        made,
        [Install::Versions {
            app: app("shop"),
            editions: recorded.apps[&app("shop")].clone(),
        }]
    );
    assert!(
        asked.borrow().contains(&Digest::component(b"lost")),
        "though it begins to be made ready"
    );
}
