use std::collections::BTreeMap;

use glev_general_router::{SlotExtraction, SlotLiteral, SlotValue};
use oleaph_client::{Asking, Chosen, Routed};
use oleaph_storage::{Access, Card, Kind, Need, Parameter};

use crate::Procedure;

/// The call of `offer` with what `extraction` took from a question that
/// gives nothing by form.
fn fill(offer: &Procedure, extraction: &SlotExtraction) -> Routed {
    super::fill(offer, extraction, "")
}

/// The `find` procedure of the notes app, which takes `parameters`.
fn offer(parameters: &[(&str, Kind, Need)]) -> Procedure {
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
    Procedure::new("notes".parse().unwrap(), card)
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

#[test]
fn parameters_no_rule_names_take_what_the_question_gives_by_form() {
    let parameters = [
        ("player", Kind::Text, Need::Required),
        ("round", Kind::Integer, Need::Optional),
    ];
    let route = super::fill(
        &offer(&parameters),
        &took(&[], &[]),
        "how much stamina did Alice have left in round 3?",
    );
    assert_eq!(route, called(&[b"Alice", b"3"]));
    let by_name = super::fill(
        &offer(&parameters),
        &took(&[("player", text("bob"))], &[]),
        "how much stamina did Alice have left in round 3?",
    );
    assert_eq!(
        by_name,
        called(&[b"bob", b"3"]),
        "a rule by name comes first"
    );
    let topic_and_player = offer(&[
        ("topic", Kind::Text, Need::Required),
        ("player", Kind::Text, Need::Required),
    ]);
    let besides = super::fill(
        &topic_and_player,
        &took(&[("topic", text("tea"))], &[]),
        "notes about tea by Alice",
    );
    assert_eq!(
        besides,
        called(&[b"tea", b"Alice"]),
        "what a rule took by name wants no guess"
    );
    let unclear = super::fill(
        &offer(&parameters),
        &took(&[], &["player"]),
        "how much stamina did Alice have left?",
    );
    assert_eq!(
        unclear,
        asking(&["player"]),
        "nor is an unclear one guessed"
    );
    let two = super::fill(
        &offer(&parameters),
        &took(&[], &[]),
        "did Alice or Bob have more stamina?",
    );
    assert_eq!(two, asking(&["player"]), "two names for one parameter");
}
