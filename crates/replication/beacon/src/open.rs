//! What `f + 1` shares of a secret make.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Tolerance;
use oleaph_crypto::Derived;

use crate::field::weight;
use crate::hand::{Place, SECRET, SHARE, Seat, Share, mixed, over, tops};
use crate::tree::Root;

/// What a dealer's secret at a place counts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Opened {
    /// The secret.
    Secret([u8; SECRET]),
    /// Nothing: its shares do not fit one secret, so the dealer lied.
    Nothing,
}

/// The secret at `place` of the deal that has `root`, for a committee of
/// `tolerance`, from `shares` of it: `None` while `f + 1` members did not show
/// theirs. Forged ones count for nothing.
///
/// Whoever's shares they are, it comes to the same: all the others follow from
/// them, and the root is over those as well.
#[must_use]
pub fn open(
    root: Root,
    (place, tolerance): (Place, Tolerance),
    shares: &[Share],
) -> Option<Opened> {
    let dealt = shares
        .iter()
        .filter(|share| share.is_dealt(root, (place, tolerance)));
    let by_seat: BTreeMap<Seat, &Share> = dealt.map(|share| (share.seat(), share)).collect();
    let enough = tolerance.faults().saturating_add(1);
    let some: Vec<&Share> = by_seat.into_values().take(enough).collect();
    let first = some.first().filter(|_| some.len() == enough)?;
    let points: Vec<u8> = some.iter().map(|share| share.seat().point()).collect();
    let at = |point: u8| {
        mixed(some.iter().copied(), |share| {
            weight(&points, share.seat().point(), point)
        })
    };
    let seats = Seat::all(tolerance)?;
    let all: Vec<[u8; SHARE]> = seats.into_iter().map(|seat| at(seat.point())).collect();
    if tops(over(&all).top(), place, first.above()) != Some(root) {
        return Some(Opened::Nothing);
    }
    at(0).first_chunk().copied().map(Opened::Secret)
}

/// The derivation context of a value. Fixed forever.
static VALUE: LazyLock<Derived> =
    LazyLock::new(|| Derived::from_context("oleaph 2026-12 beacon value"));

/// What the secrets of several dealers at a place make together: unknown to
/// whoever lacks one of them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Value([u8; 32]);

/// It says nothing of the value, which is to stay unknown until it is used.
impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Value").finish_non_exhaustive()
    }
}

impl Value {
    /// That of the secrets at `place`, each with the root of the deal it is of,
    /// in an order that all go by.
    #[must_use]
    pub fn of(place: Place, parts: &[(Root, Opened)]) -> Self {
        let mut bytes = place.get().to_le_bytes().to_vec();
        for (root, opened) in parts {
            bytes.extend_from_slice(root.as_bytes());
            match opened {
                Opened::Nothing => bytes.push(0),
                Opened::Secret(secret) => {
                    bytes.push(1);
                    bytes.extend_from_slice(secret);
                }
            }
        }
        Self(VALUE.hash([&bytes]))
    }

    /// Reads the bytes of one that whoever wrote them vouches for.
    ///
    /// # Errors
    ///
    /// When they end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[cfg(test)]
mod tests;
