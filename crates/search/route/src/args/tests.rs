use std::collections::BTreeMap;

use glev_general_router::{SlotExtraction, SlotLiteral, SlotValue};
use oleaph_client::{Asking, Chosen, Routed};
use oleaph_storage::{Access, Card, Kind, Need, Parameter};

use super::fill;
use crate::Offer;

/// The `find` procedure of the notes app, which takes `parameters`.
fn offer(parameters: &[(&str, Kind, Need)]) -> Offer {
    let card = Card::new(
        "find".to_owned(),
        "Find notes".to_owned(),
        Access::Read,
        vec![b"note/".to_vec()],
    )
    .taking(
        parameters
            .iter()
            .map(|&(name, kind, need)| Parameter::new(name.to_owned(), String::new(), kind, need))
            .collect(),
    );
    Offer::new("notes".parse().unwrap(), card)
}

/// What the router took from a question: `values`, of which `ambiguous`
/// were unclear.
fn took(values: &[(&str, SlotLiteral)], ambiguous: &[&str]) -> SlotExtraction {
    SlotExtraction {
        operation: "notes/find".to_owned(),
        values: values
            .iter()
            .map(|(name, value)| {
                let slot = SlotValue {
                    name: (*name).to_owned(),
                    value: value.clone(),
                    surface: String::new(),
                    start: 0,
                    end: 0,
                    rule: String::new(),
                };
                ((*name).to_owned(), slot)
            })
            .collect::<BTreeMap<_, _>>(),
        missing: Vec::new(),
        ambiguous: ambiguous.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn text(value: &str) -> SlotLiteral {
    SlotLiteral::Text(value.to_owned())
}

fn called(args: &[&[u8]]) -> Routed {
    Routed::Call(Chosen::new(
        "notes".parse().unwrap(),
        "find".to_owned(),
        vec![b"note/".to_vec()],
        args.iter().map(|arg| arg.to_vec()).collect(),
    ))
}

fn asking(missing: &[&str]) -> Routed {
    Routed::NeedsInput(Asking::new(
        "notes".parse().unwrap(),
        "find".to_owned(),
        missing.iter().map(|name| (*name).to_owned()).collect(),
    ))
}

#[test]
fn each_kind_takes_the_values_it_can_hold() {
    let cases: [(Kind, SlotLiteral, Option<&[u8]>); 10] = [
        (Kind::Text, text("tea"), Some(b"tea")),
        (Kind::Bytes, text("tea"), Some(b"tea")),
        (Kind::Text, SlotLiteral::Int(3), Some(b"3")),
        (Kind::Integer, SlotLiteral::Int(-3), Some(b"-3")),
        (Kind::Integer, text(" 12 "), Some(b"12")),
        (Kind::Integer, text("twelve"), None),
        (Kind::Boolean, text("Yes"), Some(b"true")),
        (Kind::Boolean, text("false"), Some(b"false")),
        (Kind::Boolean, text("maybe"), None),
        (Kind::Boolean, SlotLiteral::Int(1), None),
    ];
    for (kind, value, arg) in cases {
        let route = fill(
            &offer(&[("a", kind, Need::Required)]),
            &took(&[("a", value.clone())], &[]),
        );
        let expected = arg.map_or_else(|| asking(&["a"]), |arg| called(&[arg]));
        assert_eq!(route, expected, "{kind:?} {value:?}");
    }
    let yes = fill(
        &offer(&[("a", Kind::Boolean, Need::Required)]),
        &took(&[("a", text("no"))], &[]),
    );
    assert_eq!(yes, called(&[b"false"]));
    let true_ = fill(
        &offer(&[("a", Kind::Boolean, Need::Required)]),
        &took(&[("a", text("TRUE"))], &[]),
    );
    assert_eq!(true_, called(&[b"true"]));
}

#[test]
fn an_unclear_value_is_asked_for() {
    let route = fill(
        &offer(&[("topic", Kind::Text, Need::Required)]),
        &took(&[("topic", text("tea"))], &["topic"]),
    );
    assert_eq!(route, asking(&["topic"]));
}

#[test]
fn arguments_stop_at_the_first_not_found() {
    let parameters = [
        ("a", Kind::Text, Need::Optional),
        ("b", Kind::Text, Need::Optional),
        ("c", Kind::Text, Need::Optional),
    ];
    // `a` and `c`, but not `b`: `c` cannot be given without `b` before it.
    let route = fill(
        &offer(&parameters),
        &took(&[("a", text("x")), ("c", text("z"))], &[]),
    );
    assert_eq!(route, called(&[b"x"]));
    let none = fill(&offer(&parameters), &took(&[], &[]));
    assert_eq!(none, called(&[]), "optional ones may all be left out");
}

#[test]
fn a_required_argument_after_a_gap_is_asked_for() {
    let parameters = [
        ("a", Kind::Text, Need::Optional),
        ("b", Kind::Text, Need::Required),
    ];
    let route = fill(&offer(&parameters), &took(&[("b", text("y"))], &[]));
    assert_eq!(route, asking(&["b"]));
    let both = fill(
        &offer(&parameters),
        &took(&[("a", text("x")), ("b", text("y"))], &[]),
    );
    assert_eq!(both, called(&[b"x", b"y"]));
}
