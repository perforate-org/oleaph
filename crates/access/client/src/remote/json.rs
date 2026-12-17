//! Answers to questions as JSON: the one form every entry point that
//! speaks JSON gives them in.
//!
//! ```json
//! {"answer": "passages", "passages": [{"key": "..", "passage": 0, "text": "..", "score": 1}]}
//! {"answer": "called", "app": "..", "procedure": "..", "args": [".."], "ended": "replied", "reply": ".."}
//! {"answer": "needs_input", "app": "..", "procedure": "..", "missing": [".."]}
//! ```
//!
//! The procedures a client may call by name, likewise:
//!
//! ```json
//! [{"app": "..", "procedure": "..", "description": "..", "results": [".."],
//!   "parameters": [{"name": "..", "description": "..", "kind": "text", "required": true}]}]
//! ```
//!
//! Keys and arguments are read as UTF-8, any other bytes replaced. A
//! reply that is not UTF-8 is given in hexadecimal, as `reply_hex`.

use std::fmt::Write as _;

use oleaph_storage::{Interpreted, Kind, Need};
use serde_json::{Map, Value, json};

use crate::{Answered, Hit, Procedure};

/// `answered` as JSON: how the question was answered, and with what.
#[must_use]
pub fn answered(answered: &Answered) -> Value {
    match answered {
        Answered::Passages(found) => json!({ "answer": "passages", "passages": hits(found) }),
        Answered::Called(chosen, called) => {
            let args: Vec<_> = chosen.args().iter().map(|arg| lossy(arg)).collect();
            let ended = match called {
                Interpreted::Failed(_) => "failed",
                Interpreted::Replied(_) | _ => "replied",
            };
            let bytes = called.bytes();
            let (name, reply) = std::str::from_utf8(bytes).map_or_else(
                |_| ("reply_hex", hex(bytes)),
                |text| ("reply", text.to_owned()),
            );
            let mut answer = Map::new();
            answer.extend(
                [
                    ("answer", json!("called")),
                    ("app", json!(chosen.app().as_str())),
                    ("procedure", json!(chosen.procedure())),
                    ("args", json!(args)),
                    ("ended", json!(ended)),
                    (name, json!(reply)),
                ]
                .map(|(key, value)| (key.to_owned(), value)),
            );
            Value::Object(answer)
        }
        Answered::NeedsInput(asking) => json!({
            "answer": "needs_input",
            "app": asking.app().as_str(),
            "procedure": asking.procedure(),
            "missing": asking.missing(),
        }),
    }
}

/// The passages `found`, as JSON, in order.
#[must_use]
pub fn hits(found: &[Hit]) -> Vec<Value> {
    found
        .iter()
        .map(|hit| {
            json!({
                "key": lossy(hit.key()),
                "passage": hit.passage(),
                "text": hit.text(),
                "score": hit.score(),
            })
        })
        .collect()
}

/// `procedures` as JSON, in order: what each does and takes.
#[must_use]
pub fn procedures(procedures: &[Procedure]) -> Vec<Value> {
    procedures
        .iter()
        .map(|procedure| {
            let card = procedure.card();
            let parameters: Vec<Value> = card
                .parameters()
                .iter()
                .map(|parameter| {
                    json!({
                        "name": parameter.name(),
                        "description": parameter.description(),
                        "kind": kind(parameter.kind()),
                        "required": parameter.need() == Need::Required,
                    })
                })
                .collect();
            json!({
                "app": procedure.app().as_str(),
                "procedure": card.name(),
                "description": card.description(),
                "parameters": parameters,
                "results": card.results(),
            })
        })
        .collect()
}

/// The name of `kind` in JSON.
const fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer => "integer",
        Kind::Boolean => "boolean",
        Kind::Bytes => "bytes",
        Kind::Text | _ => "text",
    }
}

/// `bytes` as UTF-8, any other bytes replaced.
fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `bytes` in lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _written = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Access, Card, Interpreted, Kind, Need, Parameter};
    use serde_json::json;

    use super::{answered, procedures};
    use crate::{Answered, Asking, Chosen, Hit, Procedure};

    fn chosen() -> Chosen {
        Chosen::new(
            "notes".parse().unwrap(),
            "about".to_owned(),
            vec![b"note/".to_vec()],
            vec![b"tea".to_vec()],
        )
    }

    #[test]
    fn passages_say_where_each_came_from() {
        let found = Answered::Passages(vec![Hit::new(b"note/1".to_vec(), 2, "tea".to_owned(), 7)]);
        assert_eq!(
            answered(&found),
            json!({ "answer": "passages", "passages": [
                { "key": "note/1", "passage": 2, "text": "tea", "score": 7 }
            ]})
        );
    }

    #[test]
    fn a_call_says_what_it_called_and_how_it_ended() {
        assert_eq!(
            answered(&Answered::Called(
                chosen(),
                Interpreted::Replied(b"green".to_vec())
            )),
            json!({ "answer": "called", "app": "notes", "procedure": "about",
                    "args": ["tea"], "ended": "replied", "reply": "green" })
        );
        assert_eq!(
            answered(&Answered::Called(
                chosen(),
                Interpreted::Failed(vec![0xff, 0x01])
            )),
            json!({ "answer": "called", "app": "notes", "procedure": "about",
                    "args": ["tea"], "ended": "failed", "reply_hex": "ff01" })
        );
    }

    #[test]
    fn a_question_that_needs_more_names_what() {
        let asking = Asking::new(
            "notes".parse().unwrap(),
            "about".to_owned(),
            vec!["topic".to_owned()],
        );
        assert_eq!(
            answered(&Answered::NeedsInput(asking)),
            json!({ "answer": "needs_input", "app": "notes", "procedure": "about",
                    "missing": ["topic"] })
        );
    }

    #[test]
    fn procedures_say_what_they_do_and_take() {
        let parameter = |name: &str, kind, need| {
            Parameter::new(name.to_owned(), format!("the {name}"), kind, need)
        };
        let card = Card::new(
            "left".to_owned(),
            "Stamina left".to_owned(),
            Access::Read,
            vec![b"s/".to_vec()],
        )
        .taking(vec![
            parameter("player", Kind::Text, Need::Required),
            parameter("round", Kind::Integer, Need::Optional),
            parameter("live", Kind::Boolean, Need::Optional),
            parameter("raw", Kind::Bytes, Need::Optional),
        ])
        .answering(vec!["stamina".to_owned()]);
        let said = procedures(&[Procedure::new("game".parse().unwrap(), card)]);
        let parameters = [
            ("player", "text", true),
            ("round", "integer", false),
            ("live", "boolean", false),
            ("raw", "bytes", false),
        ]
        .map(|(name, kind, required)| {
            json!({ "name": name, "description": format!("the {name}"), "kind": kind, "required": required })
        });
        assert_eq!(
            said,
            [
                json!({ "app": "game", "procedure": "left", "description": "Stamina left",
                     "parameters": parameters, "results": ["stamina"] })
            ]
        );
    }
}
