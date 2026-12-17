//! The arguments a question gives a procedure, by the parameters of its
//! card.

use glev_general_router::{SlotExtraction, SlotLiteral};
use oleaph_client::{Asking, Chosen, Routed};
use oleaph_storage::{Kind, Need};

use crate::Offer;

/// The call of `offer` with what `extraction` took from the question: its
/// arguments are those it found in order, up to the first it did not.
/// When a required one is missing or unclear, the asker has to give it.
pub(crate) fn fill(offer: &Offer, extraction: &SlotExtraction) -> Routed {
    let mut args = Vec::new();
    let mut missing = Vec::new();
    let mut given = Given::InTurn;
    for (place, parameter) in offer.card.parameters().iter().enumerate() {
        let found = extraction
            .values
            .get(parameter.name())
            .filter(|_| {
                !extraction
                    .ambiguous
                    .iter()
                    .any(|name| name == parameter.name())
            })
            .and_then(|slot| bytes(parameter.kind(), &slot.value));
        match (found, given) {
            (Some(arg), Given::InTurn) => args.push(arg),
            (Some(_), Given::Stopped) => {}
            (None, _) => given = Given::Stopped,
        }
        if parameter.need() == Need::Required && args.len() <= place {
            missing.push(parameter.name().to_owned());
        }
    }
    let app = offer.app.clone();
    let procedure = offer.card.name().to_owned();
    if missing.is_empty() {
        Routed::Call(Chosen::new(
            app,
            procedure,
            offer.card.prefixes().to_vec(),
            args,
        ))
    } else {
        Routed::NeedsInput(Asking::new(app, procedure, missing))
    }
}

/// Whether the arguments so far were each found in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Given {
    InTurn,
    Stopped,
}

/// The bytes of `value` as an argument of `kind`, if it can be one.
fn bytes(kind: Kind, value: &SlotLiteral) -> Option<Vec<u8>> {
    match (kind, value) {
        (Kind::Integer | Kind::Text | Kind::Bytes, SlotLiteral::Int(number)) => {
            Some(number.to_string().into_bytes())
        }
        (Kind::Text | Kind::Bytes, SlotLiteral::Text(text)) => Some(text.clone().into_bytes()),
        (Kind::Integer, SlotLiteral::Text(text)) => text
            .trim()
            .parse::<i64>()
            .ok()
            .map(|number| number.to_string().into_bytes()),
        (Kind::Boolean, SlotLiteral::Text(text)) => match text.to_lowercase().as_str() {
            "true" | "yes" => Some(b"true".to_vec()),
            "false" | "no" => Some(b"false".to_vec()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests;
