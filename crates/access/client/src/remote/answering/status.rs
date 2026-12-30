//! What a member of a committee tells of a signed ingress, as
//! [`Reply::Status`](crate::remote::Reply::Status).

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::Shard;
use oleaph_storage::Outcome;

const SETTLED_APPLIED: u8 = 0;
const SETTLED_MISROUTED: u8 = 1;
const UNAPPLIED: u8 = 2;
const FORBIDDEN: u8 = 3;
const PENDING: u8 = 4;
const EXPIRED: u8 = 5;
const FORGOTTEN: u8 = 6;
const UNGROUNDED: u8 = 7;
#[cfg(feature = "bft")]
const IMPORTED: u8 = 8;
#[cfg(feature = "bft")]
const UNIMPORTED: u8 = 9;
#[cfg(feature = "bft")]
const DRAFTED: u8 = 10;

/// What became of an ingress, as a replica of a Byzantine fault tolerant
/// shard knows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    /// Its command applied, or aborted.
    Applied(Outcome),
    /// Its command does not fit the shard as it is: this is the shard.
    Misrouted(Shard),
    /// It changed nothing: its command did not decode, or asked what only
    /// a crash fault tolerant shard does.
    Unapplied,
    /// Its sender may not write to the shard.
    Forbidden,
    /// No decided block held it yet; one still may.
    Pending,
    /// Its expiry passed before a decided block held it: it never applies.
    Expired,
    /// Its expiry is so long past that what became of it is forgotten.
    Forgotten,
    /// It decides a transaction across shards without the proofs the
    /// shard needs: it changed nothing and left no receipt, so it may come
    /// again with them ([`Call::Grounded`](crate::remote::Call::Grounded)).
    Ungrounded,
    /// It was a step of an import that the shard took: it opened, staged
    /// into or abandoned it. A seal that wrote is [`Status::Applied`].
    #[cfg(feature = "bft")]
    Imported,
    /// It was a step of an import that the shard refused, for the reason
    /// given: it changed nothing.
    #[cfg(feature = "bft")]
    Unimported(oleaph_bft::Unimported),
    /// It was the draft of an import, whose part has this digest.
    #[cfg(feature = "bft")]
    Drafted(oleaph_storage::PartDigest),
}

impl Status {
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Applied(outcome) => {
                out.push(SETTLED_APPLIED);
                outcome.encode(out).map_err(io::Error::other)?;
            }
            Self::Misrouted(shard) => {
                out.push(SETTLED_MISROUTED);
                shard.encode(out)?;
            }
            Self::Unapplied => out.push(UNAPPLIED),
            Self::Forbidden => out.push(FORBIDDEN),
            Self::Pending => out.push(PENDING),
            Self::Expired => out.push(EXPIRED),
            Self::Forgotten => out.push(FORGOTTEN),
            Self::Ungrounded => out.push(UNGROUNDED),
            #[cfg(feature = "bft")]
            Self::Imported => out.push(IMPORTED),
            #[cfg(feature = "bft")]
            Self::Unimported(unimported) => {
                out.push(UNIMPORTED);
                unimported.encode(out);
            }
            #[cfg(feature = "bft")]
            Self::Drafted(part) => {
                out.push(DRAFTED);
                out.extend_from_slice(part.as_bytes());
            }
        }
        Ok(())
    }

    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SETTLED_APPLIED => Ok(Self::Applied(Outcome::decode(reader)?)),
            SETTLED_MISROUTED => Ok(Self::Misrouted(Shard::decode(reader)?)),
            UNAPPLIED => Ok(Self::Unapplied),
            FORBIDDEN => Ok(Self::Forbidden),
            PENDING => Ok(Self::Pending),
            EXPIRED => Ok(Self::Expired),
            FORGOTTEN => Ok(Self::Forgotten),
            UNGROUNDED => Ok(Self::Ungrounded),
            #[cfg(feature = "bft")]
            IMPORTED => Ok(Self::Imported),
            #[cfg(feature = "bft")]
            UNIMPORTED => Ok(Self::Unimported(oleaph_bft::Unimported::decode(reader)?)),
            #[cfg(feature = "bft")]
            DRAFTED => Ok(Self::Drafted(oleaph_storage::PartDigest::new(
                reader.read()?,
            ))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
