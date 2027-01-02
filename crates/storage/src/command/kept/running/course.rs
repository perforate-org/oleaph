//! How far the call ran that a claim is of.
//!
//! A call that comes to a request to the web which it awaits the answer to stops
//! there, and is made again with that. Shards that trust no coordinator prepare
//! what it did until then as they do what a whole call does, and so hold what it
//! touched: but such a part never commits. Once the answer is there, a later turn
//! of the same transaction takes its place (`specs/payments/apart.qnt`).

use oleaph_codec::{DecodeError, Reader};

use crate::command::call::Call;
use crate::command::outcall::awaited::Wanted;
use crate::error::Result;
use crate::span::Spans;

/// The context the digests of claims are derived in.
const CLAIM: &str = "oleaph 2026-12 call claim";

const ENDED: u8 = 0;
const HALTS: u8 = 1;
const HALTS_HERE: u8 = 2;

/// A call that stopped for answers, as the shard of its first key keeps it with
/// its part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Halting {
    call: Call,
    wanted: Wanted,
}

impl Halting {
    /// That `call` stopped for the answers to `wanted`.
    pub(crate) const fn new(call: Call, wanted: Wanted) -> Self {
        Self { call, wanted }
    }

    /// Whether the shard that holds `keys` has the requests sent: that of the
    /// call's first key.
    fn is_sent_from(&self, keys: &Spans) -> bool {
        keys.contains(&self.call.home())
    }

    /// The call, with the answers it had.
    #[must_use]
    pub const fn call(&self) -> &Call {
        &self.call
    }

    /// What it stopped for.
    #[must_use]
    pub const fn wanted(&self) -> &Wanted {
        &self.wanted
    }
}

/// How far a call ran.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Course {
    /// To its end.
    Ended,
    /// It stopped for answers.
    Halts,
    /// The same, in the part of the shard that has the requests sent.
    HaltsHere(Box<Halting>),
}

/// What names a [`Claim`](crate::Claim) in the parts it makes: the hash of
/// its encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClaimDigest([u8; 32]);

/// The claim that a shard found a part from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Claimed {
    claim: ClaimDigest,
    turn: u32,
    course: Course,
}

impl Claimed {
    /// The claim that encodes as `encoded`, of the `turn` of its transaction, whose
    /// call stopped as `halting` says, or ran to its end.
    pub(crate) fn of(encoded: &[u8], turn: u32, halting: Option<Halting>) -> Self {
        Self {
            claim: ClaimDigest(blake3::derive_key(CLAIM, encoded)),
            turn,
            course: halting.map_or(Course::Ended, |here| Course::HaltsHere(Box::new(here))),
        }
    }

    /// The same for the part of the shard that holds `keys`.
    pub(crate) fn within(&self, keys: &Spans) -> Self {
        let course = match &self.course {
            Course::HaltsHere(halting) if halting.is_sent_from(keys) => {
                Course::HaltsHere(halting.clone())
            }
            Course::HaltsHere(_) | Course::Halts => Course::Halts,
            Course::Ended => Course::Ended,
        };
        Self { course, ..*self }
    }

    /// Which turn of its transaction it is of.
    pub(crate) const fn turn(&self) -> u32 {
        self.turn
    }

    /// Whether the call stopped for answers.
    pub(crate) const fn halts(&self) -> bool {
        !matches!(self.course, Course::Ended)
    }

    /// What is kept of the call here, if it stopped.
    pub(crate) fn halting(&self) -> Option<&Halting> {
        match &self.course {
            Course::HaltsHere(halting) => Some(halting),
            Course::Ended | Course::Halts => None,
        }
    }

    /// Appends `claim [32] | turn u32 | 0`, or in place of that 0 a `1` where the
    /// call stopped, or `2 | call | wanted` where that is kept.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let ClaimDigest(claim) = &self.claim;
        out.extend_from_slice(claim);
        out.extend_from_slice(&self.turn.to_le_bytes());
        match &self.course {
            Course::Ended => out.push(ENDED),
            Course::Halts => out.push(HALTS),
            Course::HaltsHere(halting) => {
                out.push(HALTS_HERE);
                halting.call.encode(out)?;
                halting.wanted.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Claimed::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let claim = ClaimDigest(reader.read()?);
        let turn = reader.read()?;
        let course = match reader.read::<u8>()? {
            ENDED => Course::Ended,
            HALTS => Course::Halts,
            HALTS_HERE => {
                let call = Call::decode(reader)?;
                Course::HaltsHere(Box::new(Halting::new(call, Wanted::decode(reader)?)))
            }
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            claim,
            turn,
            course,
        })
    }
}
