//! Who made a call of an app, as the shard was told: the procedure asks
//! it to decide what the caller may do.
//!
//! The node that takes a request in names the caller: a principal whose
//! key, or chain of delegations, signed the request; no one, when nothing
//! was signed; the shard itself, for the calls it makes on its own; or the
//! daemon whose program makes it, which the runner of the program names.
//! A replica of a crash fault tolerant shard believes the node that
//! proposed the call, as it believes the rest of the call; a Byzantine
//! fault tolerant shard names the sender of the signed ingress instead, or
//! the signer of the request the call carries, which its members check.

mod daemon;

pub use self::daemon::{BadDaemonName, DaemonName};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;

use crate::error::{Error, Result};

/// Who made a call of an app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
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
    /// The program of the daemon of the app's space that goes by this name.
    Daemon(DaemonName),
}

/// The tag of [`Caller::Anonymous`].
const ANONYMOUS: u8 = 0;
/// The tag of [`Caller::Principal`].
const PRINCIPAL: u8 = 1;
/// The tag of [`Caller::Shard`].
const SHARD: u8 = 2;
/// The tag of [`Caller::Daemon`].
const DAEMON: u8 = 3;

impl Caller {
    /// Appends `0` for no one, `1 | principal` for a principal, length
    /// prefixed, `2` for the shard, or `3 | name` for a daemon.
    pub(crate) fn put(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Anonymous => out.push(ANONYMOUS),
            Self::Principal(principal) => {
                out.push(PRINCIPAL);
                put_bytes(out, principal.as_bytes()).map_err(Error::too_large)?;
            }
            Self::Shard => out.push(SHARD),
            Self::Daemon(daemon) => {
                out.push(DAEMON);
                daemon.encode(out)?;
            }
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
            DAEMON => DaemonName::decode(reader).map(Self::Daemon),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
