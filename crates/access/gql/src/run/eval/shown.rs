//! Where a text has the words of a query, for whoever shows what was found.
//!
//! What a word is, is as in an index of texts. None is asked: a query says by
//! itself what its words are, and a text has them where it has them. So that is
//! told of any text, and alike by every member of a committee.

use leaph_gql::Value;
use leaph_gql::dialect::TextShown;
use oleaph_terms::{Marked, Words};

use crate::run::fault::Fault;

/// How many characters a piece of a text has at most, where nothing is said.
const LENGTH: u32 = 160;

/// How many it may be asked to have.
const LONGEST: u32 = 1000;

/// What `what` tells of `arguments`: the text, the query, and how long a piece
/// may be. `NULL` if one of them is.
pub(super) fn shown(what: TextShown, arguments: &[Value]) -> Result<Value, Fault> {
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let [Value::Text(text), Value::Text(query), length @ ..] = arguments else {
        return Err(Fault::Unshown);
    };
    let words = Words::of(query);
    match (what, length) {
        (TextShown::Highlights, []) => Ok(places(&words.mark(text))),
        (TextShown::Snippet, []) => Ok(piece(&words.excerpt(text, LENGTH))),
        (TextShown::Snippet, [length]) => {
            let length = length.as_i128().and_then(|length| length.try_into().ok());
            let length = length.filter(|length| (1..=LONGEST).contains(length));
            Ok(piece(
                &words.excerpt(text, length.ok_or(Fault::Overlong(LONGEST))?),
            ))
        }
        (TextShown::Highlights | TextShown::Snippet, _) => Err(Fault::Unshown),
    }
}

/// `marked`, and where it has the words.
fn piece(marked: &Marked) -> Value {
    Value::Record(vec![
        ("text".to_owned(), Value::Text(marked.text().to_owned())),
        ("highlights".to_owned(), places(marked)),
    ])
}

/// Where `marked` has the words: from which character, and before which.
fn places(marked: &Marked) -> Value {
    let places = marked.matches().iter().map(|place| {
        let ends = [place.start, place.end].map(|end| Value::Int64(end.into()));
        Value::List(ends.into())
    });
    Value::List(places.collect())
}
