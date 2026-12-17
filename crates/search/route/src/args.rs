//! The arguments a question gives a procedure, by the parameters of its
//! card.

use glev_general_router::{SlotExtraction, SlotLiteral};
use oleaph_client::{Procedure, Routed};
use oleaph_storage::{Kind, Parameter};

mod guess;

use guess::Guesses;

/// The call of `procedure` with what `extraction` took from `question` by the
/// parameters' names, or else what its form gives ([`guess`]):
/// its arguments are those found in order, up to the first that was not.
/// When a required one is missing or unclear, the asker has to give it.
pub(crate) fn fill(procedure: &Procedure, extraction: &SlotExtraction, question: &str) -> Routed {
    let parameters = procedure.card().parameters();
    let unclear = |name: &str| extraction.ambiguous.iter().any(|unclear| unclear == name);
    let named: Vec<Option<Vec<u8>>> = parameters
        .iter()
        .map(|parameter| {
            extraction
                .values
                .get(parameter.name())
                .and_then(|slot| bytes(parameter.kind(), &slot.value))
        })
        .collect();
    let wanting: Vec<&Parameter> = parameters
        .iter()
        .zip(&named)
        .filter(|(parameter, found)| found.is_none() && !unclear(parameter.name()))
        .map(|(parameter, _)| parameter)
        .collect();
    let mut guessed = Guesses::of(question).assign(&wanting);
    let mut named = named.into_iter();
    procedure.given(|parameter| {
        let by_name = named.next().flatten();
        if unclear(parameter.name()) {
            None
        } else {
            by_name.or_else(|| guessed.remove(parameter.name()))
        }
    })
}

/// The bytes of `value` as an argument of `kind`, if it can be one.
fn bytes(kind: Kind, value: &SlotLiteral) -> Option<Vec<u8>> {
    match (kind, value) {
        (Kind::Integer | Kind::Text | Kind::Bytes, SlotLiteral::Int(number)) => {
            Some(number.to_string().into_bytes())
        }
        (_, SlotLiteral::Text(text)) => kind.argument(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
