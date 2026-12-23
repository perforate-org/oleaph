//! Making the keys of a state another's, of which only what differs is at
//! hand.

use std::collections::BTreeSet;
use std::ops::Bound;

use oleaph_field::FieldError;

use super::label::key_of;
use super::{Fielded, StateLeaves};
use crate::state::medium::paged::decode;
use crate::state::medium::{Keys as _, PagedError};
use crate::state::{Version, Versions};

/// What the keys of a state are to become, a part at a time in the order of
/// their keys: a key in none of the parts goes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mend {
    /// The keys whose [labels](Fielded::label) are from the first to the
    /// last stay as they are.
    Stay(Vec<u8>, Vec<u8>),
    /// These take the place of any there.
    Are(StateLeaves),
}

/// A key with what it is to hold: nothing if it goes.
type Change = (Vec<u8>, Option<Versions>);

/// The keys that change when those of `held` are mended by `parts`, each
/// with what it is to hold, if it is to stay.
///
/// # Errors
///
/// When a key cannot be read, or a content does not decode.
pub(super) fn changes(
    held: &Fielded,
    parts: &[Mend],
    newest: Version,
) -> Result<Vec<Change>, PagedError> {
    let mut changes = Vec::new();
    let mut stay = Vec::new();
    for part in parts {
        match part {
            Mend::Stay(first, last) => stay.push((key(first)?, key(last)?)),
            Mend::Are(leaves) => {
                for (label, content) in leaves {
                    changes.push((key(label)?.to_vec(), Some(decode(content, newest)?)));
                }
            }
        }
    }
    let set: BTreeSet<&[u8]> = changes.iter().map(|(key, _)| key.as_slice()).collect();
    // Between those that stay, every key goes that is not set.
    let starts = stay.iter().map(|(_, last)| Bound::Excluded(*last));
    let ends = stay.iter().map(|(first, _)| Bound::Excluded(*first));
    let gaps = std::iter::once(Bound::Unbounded)
        .chain(starts)
        .zip(ends.chain(std::iter::once(Bound::Unbounded)));
    let mut gone = Vec::new();
    for (start, end) in gaps {
        if is_empty(start, end) {
            continue;
        }
        for record in held.range(start, end, newest) {
            let (key, _) = record?;
            if !set.contains(key.as_ref()) {
                gone.push((key.into_owned(), None));
            }
        }
    }
    changes.extend(gone);
    Ok(changes)
}

/// Whether no key can be from `start` to `end`, of which one or both are
/// left out.
fn is_empty(start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
    matches!((start, end), (Bound::Excluded(start), Bound::Excluded(end)) if start >= end)
}

/// The key whose label is `label`.
fn key(label: &[u8]) -> Result<&[u8], PagedError> {
    Ok(key_of(label).ok_or(FieldError::Order)?)
}
