use oleaph_codec::{DecodeError, Reader};
use oleaph_data::Format;

use super::{FIRST, MOST, Rewriting, Rewritings, Snag, Stopped};
use crate::command::install::AppName;
use crate::span::{End, Span, Spans};

fn app(name: &str) -> AppName {
    name.parse().unwrap()
}

fn span(start: &str, end: &str) -> Span {
    Span::new(start, End::Before(end.into())).unwrap()
}

/// The keys of the shop that are left, as text.
fn left(all: &Rewritings) -> Vec<(String, String)> {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let kept = all.of(&app("shop")).map(Rewriting::left);
    let spans = kept.into_iter().flat_map(Spans::iter);
    spans
        .map(|span| {
            let End::Before(end) = span.end() else {
                panic!("an area ends")
            };
            (text(span.start()), text(end))
        })
        .collect()
}

fn pairs(spans: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(start, end): &(&str, &str)| ((*start).to_owned(), (*end).to_owned());
    spans.iter().map(owned).collect()
}

fn begun() -> Rewritings {
    let mut all = Rewritings::default();
    all.begin(&app("shop"));
    all
}

fn pace(all: &Rewritings) -> u32 {
    all.of(&app("shop")).unwrap().pace()
}

fn stopped(all: &Rewritings) -> Option<&Stopped> {
    all.of(&app("shop")).and_then(Rewriting::stopped)
}

#[test]
fn what_was_looked_at_is_not_left() {
    let mut all = begun();
    assert_eq!(left(&all), pairs(&[("app/shop/", "app/shop0")]));
    all.looked(&app("shop"), &span("app/shop/", "app/shop/c"), 0);
    all.looked(&app("shop"), &span("app/shop/m", "app/shop/n"), 0);
    let rest = [("app/shop/c", "app/shop/m"), ("app/shop/n", "app/shop0")];
    assert_eq!(left(&all), pairs(&rest));
    all.looked(&app("cart"), &span("app/shop/", "app/shop0"), 0);
    assert_eq!(left(&all), pairs(&rest), "another app's");
    all.looked(&app("shop"), &span("app/shop/", "app/shop0"), 0);
    assert_eq!(all, Rewritings::default(), "none is left");
}

#[test]
fn keys_that_go_are_forgotten_and_those_that_come_are_not_looked_at() {
    let mut all = begun();
    all.give(&span("app/shop/c", "app/shop/m"));
    let rest = [("app/shop/", "app/shop/c"), ("app/shop/m", "app/shop0")];
    assert_eq!(left(&all), pairs(&rest));
    all.add(&app("shop"), &(&span("app/a", "app/shop/d")).into());
    let more = [("app/shop/", "app/shop/d"), ("app/shop/m", "app/shop0")];
    assert_eq!(left(&all), pairs(&more), "of its own alone");
    all.give(&span("app/", "app0"));
    assert_eq!(all, Rewritings::default());
    all.add(&app("shop"), &(&span("app/a", "app/b")).into());
    assert_eq!(all, Rewritings::default(), "none of the app's");
}

#[test]
fn each_half_of_a_split_has_its_own() {
    let mut all = begun();
    let far = all.split_off(b"app/shop/m");
    assert_eq!(left(&all), pairs(&[("app/shop/", "app/shop/m")]));
    assert_eq!(left(&far), pairs(&[("app/shop/m", "app/shop0")]));
    let none = all.split_off(b"app/shop/m");
    assert_eq!(none, Rewritings::default());
    let whole = all.split_off(b"");
    assert_eq!(all, Rewritings::default());
    assert_eq!(left(&whole), pairs(&[("app/shop/", "app/shop/m")]));
}

#[test]
fn an_app_is_given_as_many_as_it_rewrites_in_a_few_milliseconds() {
    let mut all = begun();
    let mut looked = |burned| {
        all.looked(&app("shop"), &span("app/shop/", "app/shop/a"), burned);
        pace(&all)
    };
    assert_eq!(looked(0), FIRST, "it was given none");
    assert_eq!(looked(4_999_999), 2 * FIRST);
    assert_eq!(looked(5_000_000), 2 * FIRST);
    assert_eq!(looked(10_000_000), 2 * FIRST);
    assert_eq!(looked(10_000_001), FIRST);
    for _ in 0..10 {
        let _more = looked(1);
    }
    assert_eq!(looked(1), MOST);
    for _ in 0..10 {
        let _fewer = looked(u64::MAX);
    }
    assert_eq!(looked(u64::MAX), 1, "one at the least");
}

#[test]
fn one_that_fails_is_given_fewer_until_it_fails_with_one() {
    let mut all = begun();
    let why = |text: &str| Stopped::new(Snag::Value(b"k".to_vec()), text.into());
    all.faltered(&app("shop"), 7, why("many"));
    assert_eq!((pace(&all), stopped(&all)), (3, None));
    all.faltered(&app("shop"), 1, why("one"));
    assert_eq!(stopped(&all), Some(&why("one")));
    all.resume(&app("shop"));
    assert_eq!((pace(&all), stopped(&all)), (FIRST, None));
    all.faltered(&app("cart"), 1, why("none"));
    assert_eq!(all, begun());
}

#[test]
fn what_is_left_round_trips() {
    let read = |all: &Rewritings| {
        let mut encoded = Vec::new();
        all.encode(&mut encoded).unwrap();
        let mut reader = Reader::new(&encoded);
        let read = Rewritings::decode(&mut reader);
        reader.finish().and(read)
    };
    let mut all = begun();
    assert_eq!(read(&Rewritings::default()), Ok(Rewritings::default()));
    all.begin(&app("cart"));
    all.begin(&app("till"));
    all.faltered(
        &app("cart"),
        1,
        Stopped::new(Snag::Value(b"k".to_vec()), b"why".to_vec()),
    );
    let change = Snag::Change(Format::new(3));
    all.faltered(&app("till"), 1, Stopped::new(change, b"because".to_vec()));
    assert_eq!(read(&all), Ok(all.clone()));

    let paced = |pace| {
        let mut one = begun();
        one.0.values_mut().for_each(|kept| kept.pace = pace);
        read(&one).is_ok()
    };
    assert_eq!(
        [0, 1, MOST, MOST + 1].map(paced),
        [false, true, true, false]
    );
    let mut empty = begun();
    empty
        .0
        .values_mut()
        .for_each(|kept| kept.left = Spans::EMPTY);
    assert!(read(&empty).is_err(), "one with none left is not there");
}

#[test]
fn an_app_is_read_once_and_in_order() {
    let entry = |name: &str| {
        let mut all = Rewritings::default();
        all.begin(&app(name));
        let mut encoded = Vec::new();
        all.encode(&mut encoded).unwrap();
        encoded.split_off(size_of::<u32>())
    };
    let read = |names: [&str; 2]| {
        let entries = names.map(entry).concat();
        let encoded = [2_u32.to_le_bytes().as_slice(), &entries].concat();
        Rewritings::decode(&mut Reader::new(&encoded)).map(|all| all.iter().count())
    };
    assert_eq!(read(["cart", "shop"]), Ok(2));
    assert_eq!(read(["shop", "cart"]), Err(DecodeError::Invalid));
    assert_eq!(read(["shop", "shop"]), Err(DecodeError::Invalid));
}
