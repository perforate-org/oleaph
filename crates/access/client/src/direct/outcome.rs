//! What the outcome of a command tells of its kind: another kind's outcome
//! is given back as it is.

use oleaph_graph::Answer as GraphAnswer;
use oleaph_storage::{Answer, Metered, Outcome, Stamp, Version};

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
