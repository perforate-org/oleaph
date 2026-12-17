use oleaph_storage::{Kind, Need, Parameter};

use super::{Guesses, names, numbers, quotes};

fn parameter(name: &str, kind: Kind) -> Parameter {
    Parameter::new(name.to_owned(), String::new(), kind, Need::Required)
}

fn assigned(question: &str, parameters: &[Parameter]) -> Vec<(String, String)> {
    let wanting: Vec<&Parameter> = parameters.iter().collect();
    Guesses::of(question)
        .assign(&wanting)
        .into_iter()
        .map(|(name, value)| (name.to_owned(), String::from_utf8(value).unwrap()))
        .collect()
}

fn pairs(given: &[(&str, &str)]) -> Vec<(String, String)> {
    given
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn quoted_text_is_taken_whole() {
    let (quoted, rest) = quotes("notes about \"tea ceremony\" and 「茶道」 or “ ” and 『雪』");
    assert_eq!(quoted, ["tea ceremony", "茶道", "雪"]);
    assert_eq!(rest, "notes about   and   or   and  ");
    assert_eq!(quotes("an \"open quote").0, ["open quote"]);
    assert_eq!(quotes("‘single’").0, ["single"]);
}

#[test]
fn numbers_are_whole_and_may_be_negative_or_full_width() {
    assert_eq!(
        numbers("round 3 of 12, -4 or x-5 and ２０２６年"),
        [3, 12, -4, 5, 2026]
    );
    assert_eq!(numbers("no numbers"), Vec::<i64>::new());
    assert_eq!(numbers("１：２"), [1, 2], "a full-width colon is no digit");
    assert_eq!(
        numbers("99999999999999999999"),
        Vec::<i64>::new(),
        "too large"
    );
}

#[test]
fn names_are_capitalized_words_and_honored_ones() {
    assert_eq!(
        names("how much stamina does Alice have left? Ask Alice's friend Bob, I said"),
        ["Alice", "Ask", "Bob"]
    );
    assert_eq!(
        names("What's left"),
        Vec::<String>::new(),
        "the first word is no name"
    );
    assert_eq!(names("the player's stamina"), Vec::<String>::new());
    assert_eq!(names("アリスさんと田中様のスタミナ"), ["アリス", "田中"]);
    assert_eq!(names("Bobさんの残り"), ["Bob"]);
    assert_eq!(
        names("田中様とアリスさん"),
        ["田中", "アリス"],
        "in the order asked"
    );
    assert_eq!(names("ボブ・アリスさん"), ["ボブ・アリス"], "a full name");
    assert_eq!(names("それはアリスさん"), ["アリス"], "after a particle");
    assert_eq!(
        names("のさん"),
        Vec::<String>::new(),
        "no name before the honorific"
    );
}

#[test]
fn values_go_to_parameters_only_when_as_many() {
    let player = parameter("player", Kind::Text);
    let round = parameter("round", Kind::Integer);
    let flag = parameter("flag", Kind::Boolean);
    assert_eq!(
        assigned("did Alice play round 3?", &[player.clone(), round.clone()]),
        pairs(&[("player", "Alice"), ("round", "3")])
    );
    assert_eq!(
        assigned("did Alice play round 3 or 4?", &[player.clone(), round]),
        pairs(&[("player", "Alice")]),
        "two numbers for one parameter"
    );
    assert_eq!(
        assigned(
            "notes about \"Tokyo trip\" by Alice",
            std::slice::from_ref(&player)
        ),
        pairs(&[("player", "Tokyo trip")]),
        "quoted text before names"
    );
    assert_eq!(
        assigned("is Alice on?", &[flag, parameter("data", Kind::Bytes)]),
        pairs(&[("data", "Alice")]),
        "nothing is guessed for a boolean"
    );
    assert_eq!(assigned("how is it going?", &[player]), pairs(&[]));
}
