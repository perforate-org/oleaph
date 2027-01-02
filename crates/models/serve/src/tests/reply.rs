use std::sync::Arc;

use super::made_up::{talk, tokens};
use crate::reply::{Calls, Heard, Piece, Reply};

/// What a client is told of an answer `says` to `prompt`, with what belongs
/// together in one, and how it ended.
fn heard(prompt: &str, says: &str, stops: &[&str]) -> (Vec<Piece>, Heard) {
    let talk = Arc::new(talk());
    let stops = stops.iter().map(|&stop| stop.to_owned()).collect();
    let mut reply = Reply::new(talk, &tokens(prompt), Calls::May, stops);
    let mut pieces = Vec::new();
    let mut heard = Heard::More;
    for token in tokens(says) {
        heard = reply.take(token, &mut pieces).unwrap();
        if heard == Heard::Stop {
            break;
        }
    }
    if heard == Heard::More {
        heard = reply.finish(&mut pieces).unwrap();
    }
    (pieces.into_iter().fold(Vec::new(), joined), heard)
}

fn joined(mut pieces: Vec<Piece>, piece: Piece) -> Vec<Piece> {
    match (pieces.last_mut(), piece) {
        (Some(Piece::Said(said)), Piece::Said(more))
        | (Some(Piece::Thought(said)), Piece::Thought(more)) => said.push_str(&more),
        (_, piece) => pieces.push(piece),
    }
    pieces
}

fn said(text: &str) -> Piece {
    Piece::Said(text.to_owned())
}

fn thought(text: &str) -> Piece {
    Piece::Thought(text.to_owned())
}

#[test]
fn thoughts_are_told_apart_from_what_is_said() {
    let says = "<think>\nhm\n\nso\n</think>\n\nyes\n\n日本\n";
    let pieces = vec![thought("hm\n\nso"), said("yes\n\n日本\n")];
    assert_eq!(heard("", says, &[]), (pieces.clone(), Heard::More));
    // The prompt may begin them, or have some that are over.
    let after = says.strip_prefix("<think>").unwrap();
    assert_eq!(heard("<think>\n", after, &[]).0, pieces);
    assert_eq!(heard("<think></think>", "yes", &[]).0, [said("yes")]);
    // Cut off, or not at the beginning.
    assert_eq!(heard("", "<think>hm\n", &[]).0, [thought("hm")]);
    assert_eq!(heard("", "a<think>b", &[]).0, [said("a<think>b")]);
}

#[test]
fn calls_are_told_apart_from_what_is_said() {
    let call = |name: &str, arguments: &str| Piece::Call {
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    };
    let says = "ok\n<tool_call>\n{\"name\": \"f\", \"arguments\": {\"b\": 1, \"a\": [2]}}\n</tool_call>\n\
                <tool_call>{\"name\":\"g\"}</tool_call>";
    let pieces = [
        said("ok"),
        call("f", "{\"b\": 1, \"a\": [2]}"),
        call("g", "{}"),
    ];
    assert_eq!(heard("", says, &[]).0, pieces);
    // What is no call is shown as it came, and so is half a one.
    assert_eq!(
        heard("", "<tool_call>f(1)</tool_call>", &[]).0,
        [said("f(1)")]
    );
    assert_eq!(
        heard("", "<tool_call>{\"name\"", &[]).0,
        [said("{\"name\"")]
    );
    // No stop is looked for in one.
    assert_eq!(heard("", says, &["name"]).0, pieces);
}

#[test]
fn without_functions_nothing_is_a_call() {
    let mut reply = Reply::new(Arc::new(talk()), &[], Calls::Never, Vec::new());
    let mut pieces = Vec::new();
    for token in tokens("<tool_call>{}") {
        let _more = reply.take(token, &mut pieces).unwrap();
    }
    assert_eq!(
        pieces.into_iter().fold(Vec::new(), joined),
        [said("<tool_call>{}")]
    );
}

#[test]
fn an_answer_stops_before_the_first_of_the_texts_it_is_to_stop_at() {
    let stopped = |text: &str| (vec![said(text)], Heard::Stop);
    assert_eq!(
        heard("", "one, two, three", &["three", "two"]),
        stopped("one, ")
    );
    assert_eq!(heard("", "aaab", &["aab"]), stopped("a"));
    assert_eq!(heard("", "日本", &["本"]), stopped("日"));
    assert_eq!(heard("", "x\n\ny", &["\n\n"]), stopped("x"));
    assert_eq!(heard("", "stop", &["stop"]), (Vec::new(), Heard::Stop));
    // Almost is not.
    assert_eq!(
        heard("", "a st", &["stop"]),
        (vec![said("a st")], Heard::More)
    );
    // What is thought is not said.
    let (pieces, _) = heard("", "<think>stop</think>no stop", &["stop"]);
    assert_eq!(pieces, [thought("stop"), said("no ")]);
}

#[test]
fn what_may_be_the_beginning_of_a_stop_waits() {
    let mut reply = Reply::new(Arc::new(talk()), &[], Calls::Never, vec!["abc".to_owned()]);
    let mut told = |text: &str| {
        let mut pieces = Vec::new();
        for token in tokens(text) {
            let _more = reply.take(token, &mut pieces).unwrap();
        }
        pieces
    };
    assert_eq!(told("x"), [said("x")]);
    assert_eq!(told("ab"), []);
    assert_eq!(told("d"), [said("abd")]);
}
