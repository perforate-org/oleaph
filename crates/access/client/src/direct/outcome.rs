//! What the outcome of a command tells of its kind, where another kind's is
//! given back as it is, and what is left to do after a refusal: try again, or
//! run the call across shards.

use oleaph_graph::{Answer as GraphAnswer, Ask, Finding, Refusal};
use oleaph_shard::Shard;
use oleaph_storage::{Abort, Answer, Call, Metered, Outcome, Pledge, Stamp, Version};

use crate::remote::Reply;
use crate::shards::Error;

/// The version a write batch or transaction applied at.
pub(super) fn committed(outcome: Outcome) -> Result<Version, Outcome> {
    match outcome {
        Outcome::Committed(version) => Ok(version),
        other @ (Outcome::Prepared { .. } | Outcome::Aborted(_) | Outcome::Ran { .. } | _) => {
            Err(other)
        }
    }
}

/// What a call came to, and when.
pub(super) fn called(outcome: Outcome) -> Result<(Metered, Stamp), Outcome> {
    match outcome {
        Outcome::Called { at, reply, burned } => Ok((Metered::new(reply, burned), at)),
        other @ (Outcome::Committed(_) | Outcome::Aborted(_) | _) => Err(other),
    }
}

/// What a call came to that asks for a random value to draw of.
pub(super) enum Promised {
    /// The shard gave it this one, and has it run.
    Pledged(Pledge),
    /// It ran before, and came to this.
    Ran(Metered),
}

/// What a call that asks for a random value came to.
pub(super) fn promised(outcome: Outcome) -> Result<Promised, Outcome> {
    match outcome {
        Outcome::Pledged { pledge, .. } => Ok(Promised::Pledged(pledge)),
        other @ (Outcome::Called { .. } | _) => called(other).map(|(ran, _)| Promised::Ran(ran)),
    }
}

/// What the graph answered a change.
pub(super) fn graphed(outcome: Outcome) -> Result<GraphAnswer, Outcome> {
    match outcome {
        Outcome::Graphed { answer, .. } => Ok(answer),
        other @ (Outcome::Committed(_) | Outcome::Aborted(_) | _) => Err(other),
    }
}

/// What a script answered.
pub(super) fn ran(outcome: Outcome) -> Result<Vec<Answer>, Outcome> {
    match outcome {
        Outcome::Ran { answers, .. } => Ok(answers),
        other @ (Outcome::Committed(_) | Outcome::Prepared { .. } | Outcome::Aborted(_) | _) => {
            Err(other)
        }
    }
}

/// What `reply`, to a proposal, tells became of it: what `taken` takes from the
/// outcome, or why it wrote nothing.
pub(super) fn settled<T>(
    reply: Reply,
    taken: fn(Outcome) -> Result<T, Outcome>,
) -> Result<Result<T, Abort>, Error> {
    match reply {
        Reply::Applied(Outcome::Aborted(abort)) => Ok(Err(abort)),
        Reply::Applied(outcome) => match taken(outcome) {
            Ok(taken) => Ok(Ok(taken)),
            Err(outcome) => Err(Error::of(Reply::Applied(outcome))),
        },
        Reply::Stopped(_) => Err(Error::Contended),
        other @ (Reply::Map { .. } | _) => Err(Error::of(other)),
    }
}

/// `finding` as what `A` finds.
///
/// # Errors
///
/// [`Error::Failed`] when it answers another read than an `A`.
pub(super) fn answer_to<A: Ask>(finding: Finding) -> Result<Result<A::Found, Refusal>, Error> {
    let another = || Error::Failed("an answer to the read".to_owned());
    finding.map_or_else(
        |refusal| Ok(Err(refusal)),
        |found| A::found(found).ok_or_else(another).map(Ok),
    )
}

/// Whether `error`, a misroute, says the keys `call` may touch lie on
/// more than one shard: the shard it names holds `home`, but not every
/// key the call may touch.
pub(super) fn spans(call: &Call, home: &[u8], error: &Error) -> bool {
    matches!(error, Error::Misrouted(held) if overlaps(call, home, held))
}

/// Whether `held` holds `home`, but not every key `call` may touch.
pub(super) fn overlaps(call: &Call, home: &[u8], held: &Shard) -> bool {
    held.keys().contains(home) && !call.fits(held.keys())
}

/// Whether `abort` says that `call` reached for a part of the graph on
/// another shard than the one that ran it, or asked for what another is to
/// handle, and may run across them.
pub(super) fn strays(call: &Call, abort: &Abort) -> bool {
    *abort == Abort::Ungraphed && call.app_name().is_some()
}

/// `error`, if trying again could pass it: the shard split, and the
/// client learned the shards afresh as it heard so.
pub(super) const fn misrouted(error: Error) -> Result<Error, Error> {
    if matches!(error, Error::Misrouted(_)) {
        Ok(error)
    } else {
        Err(error)
    }
}

/// What `abort`, for which a shard refused its part of a call across
/// shards, means once no try is left, if running the call again may pass
/// it: something else changed what it read, or was in its way.
pub(super) fn outrun(abort: Abort) -> Result<Error, Error> {
    match abort {
        Abort::Conflict { .. }
        | Abort::Unreadable(_)
        | Abort::Unfounded(_)
        | Abort::Reinstalled
        | Abort::Redrawn
        | Abort::Locked { .. }
        | Abort::Held { .. }
        | Abort::RolledBack(_)
        | Abort::Fenced(_) => Ok(Error::Contended),
        Abort::Crowded | Abort::Starting | Abort::Undrawn => Ok(Error::Refused(abort)),
        Abort::Unlisted(_) | _ => Err(Error::Refused(abort)),
    }
}
