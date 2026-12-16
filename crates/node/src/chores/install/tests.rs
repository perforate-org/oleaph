use std::collections::BTreeMap;

use oleaph_storage::{AppName, Digest, Fuel, Install, Writers};

use super::changes;

fn app(name: &str) -> AppName {
    name.parse().unwrap()
}

fn these(apps: &[(&str, &[u8])]) -> BTreeMap<AppName, Digest> {
    apps.iter()
        .map(|&(name, body)| (app(name), Digest::of(body)))
        .collect()
}

/// The bodies of the versions these tests record, but not `lost`.
fn found(digest: Digest) -> Option<Vec<u8>> {
    [b"shop 1".as_slice(), b"shop 2", b"cart"]
        .into_iter()
        .find(|body| Digest::of(body) == digest)
        .map(<[u8]>::to_vec)
}

#[test]
fn a_shard_that_has_what_the_records_say_changes_nothing() {
    let apps = these(&[("shop", b"shop 1"), ("cart", b"cart")]);
    let made = changes(
        (&apps, Writers::Apps, Fuel::DEFAULT),
        (&apps, Writers::Apps, Fuel::DEFAULT),
        found,
    );
    assert_eq!(made, []);
}

#[test]
fn a_missing_or_older_app_is_installed_and_an_unrecorded_one_removed() {
    let recorded = these(&[("shop", b"shop 2"), ("cart", b"cart")]);
    let installed = these(&[("shop", b"shop 1"), ("old", b"old")]);
    let made = changes(
        (&recorded, Writers::Anyone, Fuel::DEFAULT),
        (&installed, Writers::Anyone, Fuel::DEFAULT),
        found,
    );
    assert_eq!(
        made,
        [
            Install::App {
                app: app("cart"),
                body: b"cart".to_vec(),
            },
            Install::App {
                app: app("shop"),
                body: b"shop 2".to_vec(),
            },
            Install::Removal(app("old")),
        ]
    );
}

#[test]
fn a_version_whose_body_is_not_found_waits() {
    let recorded = these(&[("shop", b"lost")]);
    let made = changes(
        (&recorded, Writers::Anyone, Fuel::DEFAULT),
        (&BTreeMap::new(), Writers::Anyone, Fuel::DEFAULT),
        found,
    );
    assert_eq!(made, []);
}

#[test]
fn other_writers_are_switched_after_the_apps() {
    let recorded = these(&[("shop", b"shop 1")]);
    let made = changes(
        (&recorded, Writers::Apps, Fuel::DEFAULT),
        (&BTreeMap::new(), Writers::Anyone, Fuel::DEFAULT),
        found,
    );
    assert_eq!(
        made,
        [
            Install::App {
                app: app("shop"),
                body: b"shop 1".to_vec(),
            },
            Install::Writers(Writers::Apps),
        ]
    );
    let back = changes(
        (&recorded, Writers::Anyone, Fuel::DEFAULT),
        (&recorded, Writers::Apps, Fuel::DEFAULT),
        found,
    );
    assert_eq!(back, [Install::Writers(Writers::Anyone)]);
}

#[test]
fn other_fuel_is_given_last() {
    let made = changes(
        (&BTreeMap::new(), Writers::Apps, Fuel::new(7)),
        (&BTreeMap::new(), Writers::Anyone, Fuel::DEFAULT),
        found,
    );
    assert_eq!(
        made,
        [Install::Writers(Writers::Apps), Install::Fuel(Fuel::new(7))]
    );
}
