//! The bodies of scripts that a slot keeps: as many as fit [`MOST`], the
//! newest.
//!
//! Whoever may write may run as many scripts as they like, and some clients
//! write their arguments into the text of each. No one sees these bodies and no
//! command removes them, so a slot that got a new one lets go of its oldest
//! ones. A call of one of those is refused as unscripted, and its gateway
//! sends it again with the body, as for a script that the slot never had.

use std::collections::VecDeque;

use oleaph_codec::{DecodeError, Reader};

use crate::command::body::Digest;
use crate::command::call::Call;
use crate::command::script::Holding;
use crate::command::txn::WriteBatch;

/// How many bytes of bodies a slot keeps, each with [`EACH`] beside it. It
/// keeps the newest whatever its size.
const MOST: u64 = 1_048_576;

/// What a body counts for beside its bytes: it bounds how many there are, and
/// so how long their list is, which each new one writes again.
const EACH: u64 = 4_096;

/// The bodies that a slot keeps, from the oldest to the newest.
#[derive(Debug, Default, PartialEq, Eq)]
struct Listed(VecDeque<(Digest, u32)>);

impl Listed {
    /// Adds the body of `digest`, of `length` bytes: those to let go of for it.
    /// `None` when it is among them already.
    fn add(&mut self, digest: Digest, length: usize) -> Option<Vec<Digest>> {
        if self.0.iter().any(|(listed, _)| *listed == digest) {
            return None;
        }
        let length = u32::try_from(length).unwrap_or(u32::MAX);
        let counts = |bytes: u32| u64::from(bytes).saturating_add(EACH);
        let others: u64 = self.0.iter().map(|(_, other)| counts(*other)).sum();
        let mut past = others.saturating_add(counts(length)).saturating_sub(MOST);
        let mut gone = 0_usize;
        for (_, other) in &self.0 {
            if past == 0 {
                break;
            }
            past = past.saturating_sub(counts(*other));
            gone = gone.saturating_add(1);
        }
        let gone = self.0.drain(..gone).map(|(old, _)| old).collect();
        self.0.push_back((digest, length));
        Some(gone)
    }

    /// Each body's digest, then its length as a `u32`.
    fn encoded(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (digest, length) in &self.0 {
            digest.encode(&mut out);
            out.extend_from_slice(&length.to_le_bytes());
        }
        out
    }
}

impl TryFrom<&[u8]> for Listed {
    type Error = DecodeError;

    fn try_from(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let mut listed = VecDeque::new();
        while reader.remaining() > 0 {
            listed.push_back((Digest::decode(&mut reader)?, reader.read::<u32>()?));
        }
        Ok(Self(listed))
    }
}

/// `writes`, and those that keep `body`, which `call` carries, in its slot, as
/// `holding` holds it before the call.
///
/// # Errors
///
/// When `holding` fails.
pub(super) fn keep<H: Holding>(
    writes: WriteBatch,
    (call, digest, body): (&Call, Digest, &[u8]),
    holding: &mut H,
) -> Result<WriteBatch, H::Error> {
    let list = call.bodies_key();
    let held = holding.held(&list)?;
    // No list but what this wrote is ever there.
    let mut listed = held
        .and_then(|(bytes, _lasting)| Listed::try_from(bytes.as_slice()).ok())
        .unwrap_or_default();
    let writes = writes.put(call.body_key(), body.to_vec());
    let Some(gone) = listed.add(digest, body.len()) else {
        return Ok(writes);
    };
    let gone = gone.iter().map(|old| call.key_of_body(*old));
    Ok(gone.fold(writes.put(list, listed.encoded()), WriteBatch::delete))
}

#[cfg(test)]
mod tests {
    use super::{Digest, EACH, Listed, MOST};

    fn digest(of: u8) -> Digest {
        Digest::new([of; 20])
    }

    /// A body of this many bytes counts for a fourth of what a slot keeps.
    const FOURTH: usize = 258_048;

    #[test]
    fn a_slot_lets_go_of_its_oldest_bodies_for_a_new_one() {
        let counts = u64::try_from(FOURTH).unwrap() + EACH;
        assert_eq!(counts * 4, MOST);
        let mut listed = Listed::default();
        for of in 1..=4 {
            assert_eq!(listed.add(digest(of), FOURTH), Some(vec![]), "{of} fits");
        }
        assert_eq!(listed.add(digest(1), FOURTH), None, "it is there");
        assert_eq!(listed.add(digest(5), 0), Some(vec![digest(1)]));
        let second = listed.add(digest(6), FOURTH.saturating_mul(2));
        assert_eq!(second, Some(vec![digest(2)]), "no more than it takes");
        let others = listed.add(digest(7), usize::MAX);
        let all = vec![digest(3), digest(4), digest(5), digest(6)];
        assert_eq!(others, Some(all), "the newest stays, whatever its size");
        assert_eq!(listed.0, [(digest(7), u32::MAX)]);
    }

    #[test]
    fn what_a_slot_keeps_is_read_as_it_was_written() {
        let mut listed = Listed::default();
        assert_eq!(Listed::try_from([].as_slice()), Ok(Listed::default()));
        for (of, length) in [(1, 7), (2, 70_000)] {
            let _gone = listed.add(digest(of), length);
        }
        let bytes = listed.encoded();
        assert_eq!(Listed::try_from(bytes.as_slice()), Ok(listed));
        for end in [1, 20, 24, 26] {
            let cut = &bytes[..end];
            assert!(Listed::try_from(cut).is_err(), "cut at {end}");
        }
    }
}
