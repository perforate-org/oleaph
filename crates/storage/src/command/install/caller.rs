//! Who made a call of an app, as the shard was told: the procedure asks
//! it to decide what the caller may do.
//!
//! The node that takes a request in names the caller: a principal whose
//! key, or chain of delegations, signed the request; no one, when nothing
//! was signed; or the shard itself, for the calls it makes on its own.
//! A replica of a crash fault tolerant shard believes the node that
//! proposed the call, as it believes the rest of the call; a Byzantine
//! fault tolerant shard names the sender of the signed ingress instead, or
//! the signer of the request the call carries, which its members check.

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;

use crate::error::{Error, Result};

/// Who made a call of an app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Caller {
    /// No one proved who they are.
    #[default]
    Anonymous,
    /// The principal whose key, or chain of delegations, signed the
    /// request.
    Principal(Principal),
    /// The shard itself: the call that takes an outcall's answer, a
    /// message's reply, a timer, or delivers a message.
    Shard,
}

/// The tag of [`Caller::Anonymous`].
const ANONYMOUS: u8 = 0;
/// The tag of [`Caller::Principal`].
const PRINCIPAL: u8 = 1;
/// The tag of [`Caller::Shard`].
const SHARD: u8 = 2;

impl Caller {
    /// Appends `0` for no one, `1 | principal` for a principal, length
    /// prefixed, or `2` for the shard.
    pub(crate) fn put(self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Anonymous => out.push(ANONYMOUS),
            Self::Principal(principal) => {
                out.push(PRINCIPAL);
                put_bytes(out, principal.as_bytes()).map_err(Error::too_large)?;
            }
            Self::Shard => out.push(SHARD),
        }
        Ok(())
    }

    /// Reads what [`Caller::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ANONYMOUS => Ok(Self::Anonymous),
            PRINCIPAL => Principal::from_bytes(reader.bytes()?)
                .map(Self::Principal)
                .ok_or(DecodeError::Invalid),
            SHARD => Ok(Self::Shard),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
