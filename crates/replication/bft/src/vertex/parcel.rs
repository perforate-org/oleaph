//! The commands a block names and does not carry.
//!
//! A load longer than a batch, a bulk load or the pages of a shard that
//! moves, travels apart from its block, which is no longer for it: the
//! header names it by its hash ([`Payload::External`]). A member takes
//! the block in once it holds the bytes, so that what commits can be
//! run by those that voted for it.
//!
//! To the consensus a parcel is bytes: what they mean is the ledger's.

use oleaph_codec::DecodeError;
use oleaph_crypto::merkle::Digest;
use oleaph_packed::{pack, unpack};

use super::batch::Command;
use crate::order::Docket;

use super::payload::{Carried, Payload};

/// Derives the hash of a parcel from its bytes.
const PARCEL_CONTEXT: &str = "oleaph 2026-12 bft dag parcel";

/// Bytes that are no parcel: few enough to travel with a block, or more
/// than a parcel holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} bytes are no parcel")]
pub struct NoParcel(usize);

/// A command as a client gives it to a member: one that travels with
/// a block, or one that travels apart from the block that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Given {
    /// It travels with a block.
    Short(Command),
    /// It travels apart.
    Long(Parcel),
}

impl Given {
    /// The command of `bytes`, however long, [`Parcel::LIMIT`] at most.
    ///
    /// # Errors
    ///
    /// When the bytes are more than [`Parcel::LIMIT`].
    pub fn new(bytes: Vec<u8>) -> Result<Self, NoParcel> {
        Self::of(Docket::new(bytes))
    }

    /// The command of `docket`, as [`Given::new`] of its bytes.
    pub(crate) fn of(docket: Docket) -> Result<Self, NoParcel> {
        let len = docket.as_bytes().len();
        if len > Command::LIMIT {
            return Parcel::new(docket.as_bytes()).map(Self::Long);
        }
        let short = Command::of(docket).map_err(|_long| NoParcel(len))?;
        Ok(Self::Short(short))
    }

    /// Its bytes: those of a parcel unpacked anew.
    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Short(command) => command.as_bytes().to_vec(),
            Self::Long(parcel) => parcel.bytes(),
        }
    }
}

impl From<Command> for Given {
    fn from(command: Command) -> Self {
        Self::Short(command)
    }
}

impl From<Parcel> for Given {
    fn from(parcel: Parcel) -> Self {
        Self::Long(parcel)
    }
}

/// Commands that travel apart from the block that names them, in the bytes
/// their author packed them in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parcel {
    packed: Vec<u8>,
    named: Carried,
}

impl Parcel {
    /// How many bytes a parcel is at most before it is packed: 4 MiB. It
    /// holds a chunk of keys a shard hands another, with what proves it.
    pub const LIMIT: usize = 4 * 1024 * 1024;

    /// The parcel of `bytes`.
    ///
    /// # Errors
    ///
    /// When the bytes are no more than [`Command::LIMIT`], which travel
    /// with a block, or more than [`Parcel::LIMIT`].
    pub fn new(bytes: &[u8]) -> Result<Self, NoParcel> {
        Self::of(pack(bytes), bytes.len())
    }

    /// The parcel of the bytes `packed`, as [`Parcel::packed`] has them.
    ///
    /// # Errors
    ///
    /// When they are not packed, or as for [`Parcel::new`].
    pub fn unpack(packed: Vec<u8>) -> Result<Self, DecodeError> {
        let len = unpack(&packed, Self::LIMIT)?.len();
        Self::of(packed, len).map_err(|_| DecodeError::Invalid)
    }

    /// The parcel of `packed`, which holds `len` bytes.
    fn of(packed: Vec<u8>, len: usize) -> Result<Self, NoParcel> {
        let size = u32::try_from(len).ok().filter(|len| Self::fits(*len));
        let size = size.ok_or(NoParcel(len))?;
        let digest = Digest::new(blake3::derive_key(PARCEL_CONTEXT, &packed));
        Ok(Self {
            packed,
            named: Carried::new(size, digest),
        })
    }

    /// Whether `len` bytes are a parcel: more than a batch, and
    /// [`Parcel::LIMIT`] at most.
    pub(super) fn fits(len: u32) -> bool {
        usize::try_from(len)
            .is_ok_and(|len| (Command::LIMIT.saturating_add(1)..=Self::LIMIT).contains(&len))
    }

    /// Its bytes, unpacked anew: it keeps them packed alone.
    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        // It was unpacked when it was made of packed bytes.
        unpack(&self.packed, Self::LIMIT).unwrap_or_default()
    }

    /// Its bytes as its author packed them.
    #[must_use]
    pub fn packed(&self) -> &[u8] {
        &self.packed
    }

    /// How a header names it: its length, and the hash of its packed bytes.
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
    use std::collections::VecDeque;

    use super::{Given, NoParcel, Parcel};
    use crate::vertex::{Batch, Command, Payload, Section};

    #[test]
    fn a_parcel_is_longer_than_a_batch_and_four_mebibytes_at_most() {
        assert_eq!(Parcel::LIMIT, 4_194_304, "4 MiB");
        let short = vec![7; Command::LIMIT];
        assert_eq!(Parcel::new(&short), Err(NoParcel(Command::LIMIT)));
        let least = Parcel::new(&vec![7; Command::LIMIT + 1]).unwrap();
        assert_eq!(least.bytes().len(), Command::LIMIT + 1);
        let most = Parcel::new(&vec![7; Parcel::LIMIT]).unwrap();
        assert_eq!(most.named().size(), 4_194_304);
        let long = vec![7; Parcel::LIMIT + 1];
        assert_eq!(Parcel::new(&long), Err(NoParcel(Parcel::LIMIT + 1)));
    }

    #[test]
    fn a_header_tells_parcels_apart() {
        let one = Parcel::new(&vec![1; (Batch::LIMIT >> 2) + 1]).unwrap();
        let other = Parcel::new(&vec![2; (Batch::LIMIT >> 2) + 1]).unwrap();
        let longer = Parcel::new(&vec![1; (Batch::LIMIT >> 2) + 2]).unwrap();
        assert_eq!(one.payload(), Payload::External(one.named()));
        assert_ne!(one.named().digest(), other.named().digest());
        assert_ne!(one.named().digest(), longer.named().digest());
        assert_eq!(one.named().size() + 1, longer.named().size());
        let again = Parcel::new(&vec![1; (Batch::LIMIT >> 2) + 1]).unwrap();
        assert_eq!(one.named(), again.named());
    }

    #[test]
    fn a_command_travels_with_a_block_or_apart_by_its_length() {
        let short = Given::new(vec![7; Command::LIMIT]).unwrap();
        let Given::Short(command) = short else {
            panic!("it fills a section and no more");
        };
        let batch = Batch::fill(&mut VecDeque::from([command]));
        let limit = u32::try_from(Section::LIMIT).unwrap();
        assert!(matches!(batch.payload(), Payload::Inline(all) if all.size() == limit));
        let long = Given::new(vec![7; Command::LIMIT + 1]).unwrap();
        assert_eq!(
            long,
            Given::Long(Parcel::new(&vec![7; Command::LIMIT + 1]).unwrap())
        );
        let most = Given::new(vec![7; Parcel::LIMIT]);
        assert!(matches!(most, Ok(Given::Long(_))));
        let over = Given::new(vec![7; Parcel::LIMIT + 1]);
        assert_eq!(over, Err(NoParcel(Parcel::LIMIT + 1)));
    }
}
