//! Whether a shard lets spaces in.

use oleaph_bft::{Burden, Tenant};
use oleaph_codec::{DecodeError, Reader};

use super::{BUSY, FULL, ROOMY, tenant};

/// Below which percent of what its spaces may use past their shares in a
/// minute a busy shard is so no more.
const CALM: u8 = 50;

/// Whether spaces open on a shard, in the order of where they had better.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Door {
    #[default]
    Open,
    /// It is busy: only while the others are, too.
    Busy,
    /// It is nearly full: none does.
    Full,
    /// It is this one's alone: none does.
    Only(Tenant),
    /// It is to be empty: none does, and those on it leave.
    Shut,
}

/// Whose spaces a shard takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Taking {
    /// Any that open, or come from others.
    Any,
    /// This one alone: it is reserved for it.
    Only(Tenant),
    /// None: it is to be [empty](super::Ask::Empty).
    Nothing,
}

impl Door {
    /// What it is of a shard that carries `burden`: it takes less for one to
    /// stay busy or full than to become so, or it would be told of each write.
    /// One's alone stays so, whatever it carries, and so does one to be empty.
    pub(super) fn after(self, burden: Burden) -> Self {
        let (full, busy) = match self {
            Self::Only(_) | Self::Shut => return self,
            Self::Open => (FULL, BUSY),
            Self::Busy => (FULL, CALM),
            Self::Full => (ROOMY, BUSY),
        };
        if burden.is_filled(full) {
            Self::Full
        } else if burden.is_strained(busy) {
            Self::Busy
        } else {
            Self::Open
        }
    }

    /// Whose spaces go in.
    pub(super) const fn taking(self) -> Taking {
        match self {
            Self::Only(tenant) => Taking::Only(tenant),
            Self::Shut => Taking::Nothing,
            Self::Open | Self::Busy | Self::Full => Taking::Any,
        }
    }

    /// Writes 0 open, 1 busy, 2 full, 4 shut, or 3 and the number of the one it is
    /// alone for, `u64`.
    pub(super) fn put(self, out: &mut Vec<u8>) {
        match self {
            Self::Open => out.push(0),
            Self::Busy => out.push(1),
            Self::Full => out.push(2),
            Self::Shut => out.push(4),
            Self::Only(tenant) => {
                out.push(3);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
        }
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Open),
            1 => Ok(Self::Busy),
            2 => Ok(Self::Full),
            3 => tenant(reader).map(Self::Only),
            4 => Ok(Self::Shut),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}
