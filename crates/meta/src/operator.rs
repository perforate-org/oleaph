//! The operator of a region: the one principal that runs its replicas,
//! and whose signature alone moves its keys, as its meta shard records
//! it under `operator`.
//!
//! The first operator claims the region with its own signature; each one
//! after is handed the region by the one before it, with a greater
//! serial, so that an old handover is not played again.

use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{Principal, Signature, SigningKey, VerifyingKey};

/// The key of the region's operator: the handover that named it.
pub(crate) const OPERATOR: &[u8] = b"operator";

/// What a signature on a handover is over, before the operator.
const HANDOVER: &[u8] = b"oleaph-region operator";

/// A region's operator, by the key it signs with, as the `serial`th
/// handover names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Operator {
    key: VerifyingKey,
    serial: u64,
}

impl Operator {
    /// The operator that signs with `key`, as the `serial`th handover
    /// names it.
    pub(crate) const fn new(key: VerifyingKey, serial: u64) -> Self {
        Self { key, serial }
    }

    /// What a handover to it is a signature over.
    fn statement(&self) -> Vec<u8> {
        let mut bytes = HANDOVER.to_vec();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the key, then the serial, `u64`.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.key.encode(out)?;
        out.write_all(&self.serial.to_le_bytes())
    }

    /// Reads what [`Operator::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let key = VerifyingKey::decode(reader)?;
        Ok(Self::new(key, reader.read()?))
    }
}

/// A region handed to an operator, signed by the operator before it, or
/// by the new one itself when there was none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handover {
    operator: Operator,
    signature: Signature,
}

/// Why the meta shard did not take a [`Handover`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unhanded {
    /// The signature is not the operator's the meta shard records, nor,
    /// while it records none, the new one's.
    Forged,
    /// The meta shard records a handover of this serial, no smaller.
    Stale(u64),
}

impl Handover {
    /// The region handed to `operator`, signed with `by`.
    pub(crate) fn sign(operator: Operator, by: &SigningKey) -> Self {
        let signature = by.sign(&operator.statement());
        Self {
            operator,
            signature,
        }
    }

    /// The handover that follows `recorded`, signed with `by`: to `to`,
    /// or to `by`'s own key. `None` when no serial follows the recorded
    /// one.
    pub(crate) fn after(
        recorded: Option<&Self>,
        to: Option<VerifyingKey>,
        by: &SigningKey,
    ) -> Option<Self> {
        let serial = match recorded {
            Some(recorded) => recorded.operator.serial.checked_add(1)?,
            None => 0,
        };
        let key = to.unwrap_or_else(|| by.verifying_key());
        Some(Self::sign(Operator::new(key, serial), by))
    }

    /// Whether it may follow `recorded`, the handover the meta shard
    /// records, if any: signed by the operator `recorded` names, with a
    /// greater serial; or with none recorded, by the operator it names.
    pub(crate) fn follows(&self, recorded: Option<&Self>) -> Result<(), Unhanded> {
        let signer = recorded.map_or(&self.operator, |recorded| &recorded.operator);
        if !signer
            .key
            .verify(&self.operator.statement(), &self.signature)
        {
            return Err(Unhanded::Forged);
        }
        match recorded {
            Some(recorded) if recorded.operator.serial >= self.operator.serial => {
                Err(Unhanded::Stale(recorded.operator.serial))
            }
            Some(_) | None => Ok(()),
        }
    }

    /// The operator it names, if it signed `message` with `signature`.
    pub(crate) fn signed(&self, message: &[u8], signature: &Signature) -> Option<Principal> {
        self.operator
            .key
            .verify(message, signature)
            .then(|| Principal::of(&self.operator.key))
    }

    /// Writes the operator, then the signature.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.operator.encode(out)?;
        self.signature.encode(out)
    }

    /// Reads what [`Handover::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are not a handover.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let operator = Operator::decode(reader)?;
        let signature = Signature::decode(reader)?;
        Ok(Self {
            operator,
            signature,
        })
    }

    /// Its record under [`OPERATOR`].
    pub(crate) fn record(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Decodes a whole record.
    pub(crate) fn from_record(record: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(record);
        let handover = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(handover)
    }
}

impl fmt::Display for Handover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let principal = Principal::of(&self.operator.key);
        write!(f, "operator {principal}, handover {}", self.operator.serial)
    }
}

/// What [`operate`](crate::operate) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Operating {
    /// The handover names the region's operator from now on.
    Handed,
    /// The meta shard did not take it, and why. Nothing changed.
    Unhanded(Unhanded),
}

/// The tag of [`Operating::Handed`].
const HANDED: u8 = 1;
/// The tag of [`Unhanded::Forged`].
const FORGED: u8 = 2;
/// The tag of [`Unhanded::Stale`].
const STALE: u8 = 3;

impl Operating {
    /// Writes `1` handed, `2` forged, or `3 serial u64` stale.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Handed => out.push(HANDED),
            Self::Unhanded(Unhanded::Forged) => out.push(FORGED),
            Self::Unhanded(Unhanded::Stale(serial)) => {
                out.push(STALE);
                out.extend_from_slice(&serial.to_le_bytes());
            }
        }
    }

    /// Reads what [`Operating::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            HANDED => Ok(Self::Handed),
            FORGED => Ok(Self::Unhanded(Unhanded::Forged)),
            STALE => Ok(Self::Unhanded(Unhanded::Stale(reader.read()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_crypto::{Algorithm, SigningKey};
    use proptest::prelude::*;

    use super::{Handover, Operator, Unhanded};

    /// The key seeded with `seed`.
    pub(crate) fn signer(seed: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::Ed25519, [seed; 32])
    }

    /// The operator that signs with the key seeded with `seed`, as the
    /// `serial`th handover names it.
    pub(crate) fn operator(seed: u8, serial: u64) -> Operator {
        Operator::new(signer(seed).verifying_key(), serial)
    }

    #[test]
    fn the_first_operator_claims_the_region_itself() {
        let claim = Handover::sign(operator(1, 0), &signer(1));
        assert_eq!(claim.follows(None), Ok(()), "its own signature");
        let usurped = Handover::sign(operator(1, 0), &signer(2));
        assert_eq!(usurped.follows(None), Err(Unhanded::Forged), "another's");
        assert_eq!(
            Handover::after(None, None, &signer(1)),
            Some(claim),
            "the first claim"
        );
    }

    #[test]
    fn each_operator_after_is_handed_the_region_by_the_one_before() {
        let first = Handover::sign(operator(1, 0), &signer(1));
        let second = Handover::sign(operator(2, 1), &signer(1));
        assert_eq!(second.follows(Some(&first)), Ok(()), "handed over");
        assert_eq!(
            Handover::after(Some(&first), Some(signer(2).verifying_key()), &signer(1)),
            Some(second.clone()),
            "the next serial"
        );
        let taken = Handover::sign(operator(2, 1), &signer(2));
        assert_eq!(
            taken.follows(Some(&first)),
            Err(Unhanded::Forged),
            "not taken"
        );
        let replayed = Handover::sign(operator(1, 1), &signer(1));
        assert_eq!(
            replayed.follows(Some(&second)),
            Err(Unhanded::Forged),
            "the old operator has no say"
        );
        let again = Handover::sign(operator(3, 1), &signer(1));
        assert_eq!(
            again.follows(Some(&Handover::sign(operator(1, 1), &signer(1)))),
            Err(Unhanded::Stale(1)),
            "a serial not past the recorded one"
        );
        let swapped = Handover {
            operator: operator(3, 1),
            signature: second.signature.clone(),
        };
        assert_eq!(
            swapped.follows(Some(&first)),
            Err(Unhanded::Forged),
            "the signature covers the operator"
        );
        let renumbered = Handover {
            operator: operator(2, 2),
            signature: second.signature.clone(),
        };
        assert_eq!(
            renumbered.follows(Some(&first)),
            Err(Unhanded::Forged),
            "and its serial"
        );
        let last = Handover::sign(operator(1, u64::MAX), &signer(1));
        assert_eq!(
            Handover::after(Some(&last), None, &signer(1)),
            None,
            "no serial after the last"
        );
    }

    #[test]
    fn the_operator_is_known_by_what_it_signs() {
        let claim = Handover::sign(operator(1, 0), &signer(1));
        let signature = signer(1).sign(b"word");
        assert_eq!(
            claim.signed(b"word", &signature),
            Some(oleaph_crypto::Principal::of(&signer(1).verifying_key())),
            "its signature"
        );
        assert_eq!(claim.signed(b"other", &signature), None, "on that");
        assert_eq!(
            claim.signed(b"word", &signer(2).sign(b"word")),
            None,
            "not another's"
        );
        assert!(claim.to_string().ends_with(", handover 0"), "{claim}");
    }

    proptest! {
        #[test]
        fn handovers_roundtrip(seed in any::<u8>(), by in any::<u8>(), serial in any::<u64>()) {
            let handover = Handover::sign(operator(seed, serial), &signer(by));
            prop_assert_eq!(Handover::from_record(&handover.record()).unwrap(), handover);
        }

        #[test]
        fn arbitrary_records_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..160)) {
            drop(Handover::from_record(&bytes));
        }
    }
}
