//! The commands a block names and does not carry.
//!
//! A load longer than a batch, a bulk load or the pages of a shard that
//! moves, travels apart from its block, which is no longer for it: the
//! header names it by its hash ([`Payload::External`]). A member takes
//! the block in once it holds the bytes, so that what commits can be
//! run by those that voted for it.
//!
//! To the consensus a parcel is bytes: what they mean is the ledger's.

use oleaph_crypto::merkle::Digest;

use super::batch::Batch;
use super::payload::{Carried, Payload};

/// Derives the hash of a parcel from its bytes.
const PARCEL_CONTEXT: &str = "oleaph 2026-12 bft dag parcel";

/// Bytes that are no parcel: few enough to travel with a block, or more
/// than a parcel holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} bytes are no parcel")]
pub struct NoParcel(usize);

/// Commands that travel apart from the block that names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parcel {
    bytes: Vec<u8>,
    named: Carried,
}

impl Parcel {
    /// How many bytes a parcel is at most: 1 MiB.
    pub const LIMIT: usize = 1024 * 1024;

    /// The parcel of `bytes`.
    ///
    /// # Errors
    ///
    /// When the bytes are no more than [`Batch::LIMIT`], which travel
    /// with a block, or more than [`Parcel::LIMIT`].
    pub fn new(bytes: Vec<u8>) -> Result<Self, NoParcel> {
        let len = u32::try_from(bytes.len())
            .ok()
            .filter(|len| Self::fits(*len))
            .ok_or(NoParcel(bytes.len()))?;
        let digest = Digest::new(blake3::derive_key(PARCEL_CONTEXT, &bytes));
        Ok(Self {
            bytes,
            named: Carried::new(len, digest),
        })
    }

    /// Whether `len` bytes are a parcel: more than a batch, and
    /// [`Parcel::LIMIT`] at most.
    pub(super) fn fits(len: u32) -> bool {
        usize::try_from(len)
            .is_ok_and(|len| (Batch::LIMIT.saturating_add(1)..=Self::LIMIT).contains(&len))
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// How a header names it: its length and its hash.
    #[must_use]
    pub const fn named(&self) -> Carried {
        self.named
    }

    /// What the header of a block that names it says.
    #[must_use]
    pub const fn payload(&self) -> Payload {
        Payload::External(self.named)
    }
}

#[cfg(test)]
mod tests {
    use super::{NoParcel, Parcel};
    use crate::dag::{Batch, Payload};

    #[test]
    fn a_parcel_is_longer_than_a_batch_and_a_mebibyte_at_most() {
        assert_eq!(Parcel::LIMIT, 1_048_576, "1 MiB");
        let short = vec![7; Batch::LIMIT];
        assert_eq!(Parcel::new(short), Err(NoParcel(Batch::LIMIT)));
        let least = Parcel::new(vec![7; Batch::LIMIT + 1]).unwrap();
        assert_eq!(least.as_bytes().len(), Batch::LIMIT + 1);
        let most = Parcel::new(vec![7; Parcel::LIMIT]).unwrap();
        assert_eq!(most.named().size(), 1_048_576);
        let long = vec![7; Parcel::LIMIT + 1];
        assert_eq!(Parcel::new(long), Err(NoParcel(Parcel::LIMIT + 1)));
    }

    #[test]
    fn a_header_tells_parcels_apart() {
        let one = Parcel::new(vec![1; Batch::LIMIT + 1]).unwrap();
        let other = Parcel::new(vec![2; Batch::LIMIT + 1]).unwrap();
        let longer = Parcel::new(vec![1; Batch::LIMIT + 2]).unwrap();
        assert_eq!(one.payload(), Payload::External(one.named()));
        assert_ne!(one.named().digest(), other.named().digest());
        assert_ne!(one.named().digest(), longer.named().digest());
        assert_eq!(one.named().size() + 1, longer.named().size());
        let again = Parcel::new(vec![1; Batch::LIMIT + 1]).unwrap();
        assert_eq!(one.named(), again.named());
    }
}
