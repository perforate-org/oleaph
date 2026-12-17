//! The cards a component gives of its procedures, as the database keeps
//! them.

use oleaph_storage::{Access, Card, Kind, Need, Parameter};

use crate::host::oleaph::db::cards;

/// `said`, the card a component gave, as the database keeps it.
pub(crate) fn card(said: cards::Card) -> Card {
    let access = match said.access {
        cards::Access::Query => Access::Read,
        cards::Access::Update => Access::Write,
    };
    Card::new(said.name, said.description, access, said.prefixes)
        .taking(said.parameters.into_iter().map(parameter).collect())
        .answering(said.results)
}

fn parameter(said: cards::Parameter) -> Parameter {
    let kind = match said.kind {
        cards::Kind::Text => Kind::Text,
        cards::Kind::Integer => Kind::Integer,
        cards::Kind::Boolean => Kind::Boolean,
        cards::Kind::Bytes => Kind::Bytes,
    };
    let need = if said.required {
        Need::Required
    } else {
        Need::Optional
    };
    Parameter::new(said.name, said.description, kind, need)
}
