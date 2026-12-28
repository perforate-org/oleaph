use oleaph_data::{Formats, Map};

use super::{Migrations, Visited, is_of, named};
use crate::call::{Call, Update};
use crate::card::Card;
use crate::error::Failed;

fn waits() -> Map<String, u64> {
    let first = Map::<String, u32>::named("waits");
    first.change_for_good(2, u64::from)
}

fn orders() -> Map<u64, String> {
    Map::named("orders").revisit(3)
}

fn fails(_update: &mut Update<'_>, order: &Visited<u64, String>) -> Result<(), Failed> {
    let plot = order.plot::<String>()?;
    Err(Failed::with(format!(
        "{} {} {plot:?}",
        order.key, order.value
    )))
}

fn said(migrations: Migrations) -> Vec<(String, String)> {
    let cards = migrations.__cards(vec![Card::query("stock", "Says the stock.")]);
    let cards = cards.into_iter().map(Card::__into_inner);
    cards.map(|card| (card.name, card.description)).collect()
}

fn called(migrations: Migrations, name: &str, args: &[&[u8]]) -> Result<Vec<u8>, String> {
    let args = args.iter().map(|arg| arg.to_vec()).collect();
    let call = Call::__new(name.to_owned(), Vec::new(), args);
    let ended = migrations.__call(call, |other| Ok(other.name().as_bytes().to_vec()));
    ended.map_err(|failed| String::from_utf8(failed.into_bytes()).unwrap())
}

#[test]
fn an_app_says_its_formats_beside_its_cards() {
    assert_eq!(said(Migrations::new()).len(), 1, "it has but one");
    let changes = Migrations::new()
        .of(&waits())
        .of(&waits().in_plot(&7_u32))
        .of(&Map::<u32, String>::named("words"))
        .each(3, &orders(), fails)
        .once(4, |_update| Ok(()))
        .settled(1);
    assert_eq!(changes.maps.len(), 2, "each map once");
    let cards = said(changes);
    let formats = Formats::default().of(&waits()).of(&orders()).once(4);
    let card = ("oleaph:migrations".to_owned(), formats.to_string());
    assert_eq!(cards.get(1), Some(&card));
}

#[test]
fn a_map_that_is_not_revisited_makes_no_formats() {
    let of_two = said(Migrations::new().each(2, &orders(), fails));
    let (_, wrong) = of_two.last().unwrap();
    assert!(wrong.contains("the change 2"), "{wrong}");
    assert!(wrong.parse::<Formats>().is_err());
}

#[test]
fn the_database_runs_what_runs_once_and_nothing_else_does() {
    let changes = || Migrations::new().once(3, |_update| Err(Failed::with("three")));
    let failed = |why: &str| Err(why.to_owned());
    assert_eq!(called(changes(), "oleaph:once", &[b"3"]), failed("three"));
    assert_eq!(
        called(changes(), "oleaph:once", &[b"2"]),
        failed("no change 2")
    );
    assert_eq!(called(changes(), "buy", &[]), Ok(b"buy".to_vec()));
    let ends = Migrations::new().once(3, |_update| Ok(()));
    assert_eq!(called(ends, "oleaph:once", &[b"3"]), Ok(Vec::new()));
}

#[test]
fn a_visit_is_told_the_key_the_value_and_the_plot() {
    let changes = Migrations::new().each(3, &orders(), fails);
    let mut call = Call::__new(String::new(), Vec::new(), Vec::new());
    let (_, _, visit) = changes.each.first().unwrap();
    let mut told = |key: &[u8]| {
        let failed = visit(&mut call.update(), key, b"tea").unwrap_err();
        String::from_utf8(failed.into_bytes()).unwrap()
    };
    assert_eq!(told(&orders().key(&7)), "7 tea None");
    let plotted = orders().in_plot(&"ann".to_owned()).key(&7);
    assert_eq!(told(&plotted), "7 tea Some(\"ann\")");
    assert!(told(&waits().key(&"ann".to_owned())).starts_with("malformed"));
}

#[test]
fn a_key_is_of_a_map_in_any_plot() {
    let plotted = orders().in_plot(&7_u32);
    assert_eq!(named(&plotted), named(&orders()));
    assert!(is_of(&named(&orders()), &plotted.key(&1)));
    assert!(is_of(&named(&orders()), &orders().key(&1)));
    assert!(!is_of(&named(&waits()), &plotted.key(&1)));
}
