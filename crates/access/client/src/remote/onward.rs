//! What a member of a Byzantine fault tolerant shard answers a client that
//! asks what came after an epoch ([`Call::Successions`](super::Call)).

use std::io;

use oleaph_bft::{Presence, Succession};
use oleaph_codec::{DecodeError, Reader};

use super::put_count;

/// The most successions one [`Onward`] holds: a client that gets as many
/// asks again, from the last.
pub(crate) const MAX_SUCCESSIONS: usize = 64;

/// How each epoch after the one asked of succeeded the one before, as far
/// as the member knows, and the member's word that it sits in the last of
/// them, if it does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Onward {
    successions: Vec<Succession>,
    presence: Option<Presence>,
}

impl Onward {
    /// The first [`MAX_SUCCESSIONS`] of `successions`, and, if those are
    /// all of them, `presence`.
    pub(crate) fn new(mut successions: Vec<Succession>, presence: Option<Presence>) -> Self {
        let presence = presence.filter(|_| successions.len() <= MAX_SUCCESSIONS);
        successions.truncate(MAX_SUCCESSIONS);
        Self {
            successions,
            presence,
        }
    }

    /// The first [`MAX_SUCCESSIONS`] of those `known` tells, as many as it
    /// is asked for, and, if those are all of them, `presence`.
    ///
    /// # Errors
    ///
    /// When `known` fails.
    pub(crate) fn of(
        known: impl FnOnce(usize) -> io::Result<Vec<Succession>>,
        presence: Option<Presence>,
    ) -> io::Result<Self> {
        known(MAX_SUCCESSIONS.saturating_add(1)).map(|known| Self::new(known, presence))
    }

    /// The successions.
    pub(crate) fn successions(&self) -> &[Succession] {
        &self.successions
    }

    /// The successions alone.
    pub(crate) fn into_successions(self) -> Vec<Succession> {
        self.successions
    }

    /// The member's word that it sits in the epoch they lead to.
    pub(crate) const fn presence(&self) -> Option<&Presence> {
        self.presence.as_ref()
    }

    /// The bytes of a [`Reply::Successions`](crate::Reply::Successions):
    /// the count, `u32`, each succession, then the member's word, if it
    /// gave one.
    ///
    /// # Errors
    ///
    /// When a part is too long for its count.
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        put_count(&mut out, self.successions.len())?;
        for succession in &self.successions {
            succession.encode(&mut out)?;
        }
        if let Some(presence) = &self.presence {
            presence.encode(&mut out)?;
        }
        Ok(out)
    }

    /// Reads what [`Onward::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When a part does not parse, or there are more than
    /// [`MAX_SUCCESSIONS`] or other bytes after it.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let count = usize::try_from(reader.read::<u32>()?).unwrap_or(usize::MAX);
        if count > MAX_SUCCESSIONS {
            return Err(DecodeError::Invalid);
        }
        let successions = (0..count)
            .map(|_| Succession::decode(&mut reader))
            .collect::<Result<_, _>>()?;
        let presence = (reader.remaining() > 0)
            .then(|| Presence::decode(&mut reader))
            .transpose()?;
        reader.finish()?;
        Ok(Self {
            successions,
            presence,
        })
    }
}
