//! What a courier asks of a Byzantine fault tolerant shard about the mails
//! its apps sent a daemon, as [`Call::Mails`](crate::remote::Call::Mails).
//!
//! ```text
//! asked = bytes(daemon) (0 | 1 at u64 | index u32 | 2 bytes(area) (0 | 1 mail [24]))
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{DaemonName, MailId, OutcallId, Prefix, Version};
#[cfg(feature = "bft")]
use oleaph_storage::{Limit, Order, Posting, Window};

use crate::remote::procedure::utf8;
use crate::remote::{MAILS, NONE, SOME, put_tagged};

/// How many mails to apps of an area one answer shows at most.
#[cfg(feature = "bft")]
const MOST: u64 = 256;

/// How many bytes of them fill an answer: it shows no more after them.
#[cfg(feature = "bft")]
const FILLS: u64 = 256 << 10;

/// The tag of [`Sought::Area`].
const AREA: u8 = 2;

/// Which mail it was, for the shard that showed it to tell of those after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MailPlace {
    /// The one an app of the shard's own sent as this outcall.
    Outcall(OutcallId),
    /// This one, of the apps of a space that shares its shard: it keeps its
    /// number on every shard the space comes to.
    Mail(MailId),
}

/// The mails to a daemon that a courier asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sought {
    /// Those of the shard's own apps past this outcall, or all.
    Shard(DaemonName, Option<OutcallId>),
    /// Those of the apps of an area past this one, or all.
    Area(Prefix, DaemonName, Option<MailId>),
}

impl Sought {
    /// Those to `daemon` past `after` of the apps of `area`, or of the shard's
    /// own.
    #[cfg(feature = "bft")]
    pub(crate) fn past(
        area: Option<Prefix>,
        daemon: &DaemonName,
        after: Option<MailPlace>,
    ) -> Self {
        let daemon = daemon.clone();
        match (area, after) {
            (None, Some(MailPlace::Outcall(after))) => Self::Shard(daemon, Some(after)),
            (None, Some(MailPlace::Mail(_)) | None) => Self::Shard(daemon, None),
            (Some(area), Some(MailPlace::Mail(after))) => Self::Area(area, daemon, Some(after)),
            (Some(area), Some(MailPlace::Outcall(_)) | None) => Self::Area(area, daemon, None),
        }
    }

    /// The keys that hold the first of them, if keys do.
    #[cfg(feature = "bft")]
    pub(crate) fn window(&self) -> Option<Window> {
        let Self::Area(area, daemon, after) = self else {
            return None;
        };
        let span = area.span(&Posting::span(daemon, *after)?)?;
        let limit = Limit::entries(MOST).within(FILLS);
        Some(Window::new(span, Order::Ascending, limit))
    }

    /// Appends the question, tagged.
    pub(in crate::remote) fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (Self::Shard(daemon, _) | Self::Area(_, daemon, _)) = self;
        put_tagged(out, MAILS, daemon.to_string().as_bytes())?;
        match self {
            Self::Shard(_, None) => out.push(NONE),
            Self::Shard(_, Some(after)) => {
                let (at, index) = after.parts();
                out.push(SOME);
                out.extend_from_slice(&at.get().to_le_bytes());
                out.extend_from_slice(&index.to_le_bytes());
            }
            Self::Area(area, _, after) => {
                out.push(AREA);
                put_bytes(out, &area.key(&[]))?;
                match after {
                    None => out.push(NONE),
                    Some(after) => {
                        out.push(SOME);
                        out.extend_from_slice(&<[u8; MailId::LEN]>::from(*after));
                    }
                }
            }
        }
        Ok(())
    }

    /// Reads what [`Sought::put`] wrote past its tag.
    pub(in crate::remote) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let daemon = utf8(reader)?;
        let daemon = daemon.parse().map_err(|_| DecodeError::Invalid)?;
        Ok(match reader.read::<u8>()? {
            NONE => Self::Shard(daemon, None),
            SOME => {
                let at = Version::new(reader.read()?);
                Self::Shard(daemon, Some(OutcallId::new(at, reader.read()?)))
            }
            AREA => {
                let area = Prefix::new(reader.bytes()?);
                let after = match reader.read::<u8>()? {
                    NONE => None,
                    SOME => Some(MailId::from(reader.read::<[u8; MailId::LEN]>()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                Self::Area(area, daemon, after)
            }
            other => return Err(DecodeError::Tag(other)),
        })
    }
}
