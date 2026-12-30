//! What a controller of a Byzantine fault tolerant space says of a version of
//! an app on its way to everybody.

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::Plan;

use crate::command::body::Digest;

/// What is to become of a version of an app that some people get before
/// everybody does.
///
/// Each has a turn, which is later than that of any the app had before. Whoever
/// steers one says its turn, so that an order which comes late moves no other.
/// Each shard goes by the plan on its own from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steer {
    /// This version, which the app keeps, sets out by the plan, instead of
    /// another that was on its way. Everybody has the version of `base` first,
    /// where that other one left a shard with another.
    Begin {
        /// Its turn.
        turn: u64,
        /// The digest of its body.
        digest: Digest,
        /// The digest of the version that the others get meanwhile, and that
        /// everybody goes back to when this one is stopped.
        base: Digest,
        /// Who gets it when.
        plan: Plan,
    },
    /// The one of this turn takes the step after the one of this number, now.
    Next {
        /// Its turn.
        turn: u64,
        /// The number of the step it is at, from 0.
        nth: u8,
    },
    /// The one of this turn stays at its step.
    Hold(u64),
    /// The one of this turn goes on by itself again.
    Resume(u64),
    /// The one of this turn goes to nobody any more.
    Stop(u64),
}

/// The tag of [`Steer::Begin`].
const BEGIN: u8 = 0;
/// The tag of [`Steer::Next`].
const NEXT: u8 = 1;
/// The tag of [`Steer::Hold`].
const HOLD: u8 = 2;
/// The tag of [`Steer::Resume`].
const RESUME: u8 = 3;
/// The tag of [`Steer::Stop`].
const STOP: u8 = 4;

impl Steer {
    /// Appends `0 | turn u64 | digest | base | plan` for one that sets out,
    /// `1 | turn u64 | nth u8` for the next step, and `2`, `3` or `4` and the
    /// turn to hold it, to let it go on, or to stop it.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        let tag = match self {
            Self::Begin { .. } => BEGIN,
            Self::Next { .. } => NEXT,
            Self::Hold(_) => HOLD,
            Self::Resume(_) => RESUME,
            Self::Stop(_) => STOP,
        };
        out.push(tag);
        match self {
            Self::Begin {
                turn,
                digest,
                base,
                plan,
            } => {
                out.extend_from_slice(&turn.to_le_bytes());
                digest.encode(out);
                base.encode(out);
                plan.encode(out);
            }
            Self::Next { turn, nth } => {
                out.extend_from_slice(&turn.to_le_bytes());
                out.push(*nth);
            }
            Self::Hold(turn) | Self::Resume(turn) | Self::Stop(turn) => {
                out.extend_from_slice(&turn.to_le_bytes());
            }
        }
    }

    /// Reads what [`Steer::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let turn = reader.read()?;
        Ok(match tag {
            BEGIN => Self::Begin {
                turn,
                digest: Digest::decode(reader)?,
                base: Digest::decode(reader)?,
                plan: Plan::decode(reader)?,
            },
            NEXT => Self::Next {
                turn,
                nth: reader.read()?,
            },
            HOLD => Self::Hold(turn),
            RESUME => Self::Resume(turn),
            STOP => Self::Stop(turn),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}
