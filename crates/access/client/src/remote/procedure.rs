//! The procedures of a space's apps that only read, as their cards
//! say them: what a client may call by name with arguments it names,
//! as an AI does once a question left an argument out.
//!
//! ```text
//! procedures = count u32 procedure*
//! procedure  = bytes(app) bytes(name) bytes(description)
//!              count u32 bytes(prefix)* count u32 parameter* count u32 bytes(result)*
//! parameter  = bytes(name) bytes(description) u8(kind) u8(need)
//! ```

pub(crate) mod parting;
mod route;

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{Access, AppName, Card, Kind, Need, Parameter};

pub use self::route::{Asking, Chosen, Routed};
use self::route::{put_all, put_named, read_all, read_named, text};
pub(super) use self::route::{read_route, spelled, utf8};
use super::{PROCEDURES, put_count};

/// The most procedures a [`Reply::Procedures`](super::Reply::Procedures)
/// names.
pub const MOST_PROCEDURES: u32 = 1024;

/// A procedure of an app, as its card says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Procedure {
    app: AppName,
    card: Card,
}

impl Procedure {
    /// The procedure `card` says, of `app`.
    #[must_use]
    pub const fn new(app: AppName, card: Card) -> Self {
        Self { app, card }
    }

    /// Its app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// Its card.
    #[must_use]
    pub const fn card(&self) -> &Card {
        &self.card
    }

    /// Its call with the arguments `found` gives each parameter in turn,
    /// up to the first it gives none: a parameter may be left out only
    /// with every one after it. When a required one is not given, the
    /// asker has to give it.
    pub fn given(&self, mut found: impl FnMut(&Parameter) -> Option<Vec<u8>>) -> Routed {
        let mut args = Vec::new();
        let mut missing = Vec::new();
        let mut in_turn = InTurn::Yes;
        for (place, parameter) in self.card.parameters().iter().enumerate() {
            match (found(parameter), in_turn) {
                (Some(arg), InTurn::Yes) => args.push(arg),
                (Some(_), InTurn::No) => {}
                (None, _) => in_turn = InTurn::No,
            }
            if parameter.need() == Need::Required && args.len() <= place {
                missing.push(parameter.name().to_owned());
            }
        }
        let (app, procedure) = (self.app.clone(), self.card.name().to_owned());
        if missing.is_empty() {
            Routed::Call(Chosen::new(
                app,
                procedure,
                self.card.prefixes().to_vec(),
                args,
            ))
        } else {
            Routed::NeedsInput(Asking::new(app, procedure, missing))
        }
    }
}

/// Whether the arguments so far were each given in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InTurn {
    Yes,
    No,
}

/// Writes [`Reply::Procedures`](super::Reply::Procedures): its tag, then
/// `procedures`.
pub(super) fn put_procedures(out: &mut Vec<u8>, procedures: &[Procedure]) -> io::Result<()> {
    out.push(PROCEDURES);
    put_count(out, procedures.len())?;
    for Procedure { app, card } in procedures {
        put_named(out, app, card.name())?;
        put_bytes(out, card.description().as_bytes())?;
        put_all(out, card.prefixes())?;
        put_count(out, card.parameters().len())?;
        for parameter in card.parameters() {
            put_bytes(out, parameter.name().as_bytes())?;
            put_bytes(out, parameter.description().as_bytes())?;
            out.push(kind_tag(parameter.kind())?);
            out.push(match parameter.need() {
                Need::Required => 0,
                Need::Optional | _ => 1,
            });
        }
        put_all(out, card.results())?;
    }
    Ok(())
}

/// Reads what [`put_procedures`] wrote after its tag.
pub(super) fn read_procedures(reader: &mut Reader<'_>) -> Result<Vec<Procedure>, DecodeError> {
    let count = reader.read::<u32>()?;
    if count > MOST_PROCEDURES {
        return Err(DecodeError::Invalid);
    }
    (0..count)
        .map(|_| {
            let (app, name) = read_named(reader)?;
            let description = utf8(reader)?;
            let prefixes = read_all(reader, |bytes| Ok(bytes.to_vec()))?;
            let parameters = read_parameters(reader)?;
            let results = read_all(reader, text)?;
            let card = Card::new(name, description, Access::Read, prefixes)
                .taking(parameters)
                .answering(results);
            Ok(Procedure::new(app, card))
        })
        .collect()
}

fn read_parameters(reader: &mut Reader<'_>) -> Result<Vec<Parameter>, DecodeError> {
    let count = reader.read::<u32>()?;
    if count > MOST_PROCEDURES {
        return Err(DecodeError::Invalid);
    }
    (0..count)
        .map(|_| {
            let name = utf8(reader)?;
            let description = utf8(reader)?;
            let kind = match reader.read::<u8>()? {
                0 => Kind::Text,
                1 => Kind::Integer,
                2 => Kind::Boolean,
                3 => Kind::Bytes,
                _ => return Err(DecodeError::Invalid),
            };
            let need = match reader.read::<u8>()? {
                0 => Need::Required,
                1 => Need::Optional,
                _ => return Err(DecodeError::Invalid),
            };
            Ok(Parameter::new(name, description, kind, need))
        })
        .collect()
}

/// The tag of `kind` on the wire.
fn kind_tag(kind: Kind) -> io::Result<u8> {
    match kind {
        Kind::Text => Ok(0),
        Kind::Integer => Ok(1),
        Kind::Boolean => Ok(2),
        Kind::Bytes => Ok(3),
        _ => Err(io::Error::other(
            "a kind of argument the wire has no tag for",
        )),
    }
}

#[cfg(test)]
mod tests;
