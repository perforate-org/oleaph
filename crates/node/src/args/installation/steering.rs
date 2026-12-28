//! What is to become of the version of an app that is on its way to everybody.

use oleaph_meta::{Rolling, Steering};
use oleaph_rollout::{Pace, Plan};
use oleaph_storage::Edition;

/// What a controller asks of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steer {
    /// How far it is.
    Tell,
    /// To set out: the version, which the app keeps, by the plan.
    Begin(Edition, Plan),
    /// To take its next step now.
    Next,
    /// To go on once its step's time is over, or not to.
    Pace(Pace),
    /// To go to nobody any more.
    Abort,
}

impl Steer {
    /// What `words` ask, those after the app: `begin <version> [<plan>]`,
    /// `next`, `hold`, `resume`, `abort` or none.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        Some(match words {
            [] => Self::Tell,
            ["begin", version] => Self::Begin(version.parse().ok()?, Plan::default()),
            ["begin", version, plan @ ..] => {
                Self::Begin(version.parse().ok()?, plan.join(" ").parse().ok()?)
            }
            ["next"] => Self::Next,
            ["hold"] => Self::Pace(Pace::Held),
            ["resume"] => Self::Pace(Pace::Going),
            ["abort"] => Self::Abort,
            _ => return None,
        })
    }

    /// Asks it through `send`: of the version that is on its way and the step
    /// it is at just now, where it is of one. None when none is.
    ///
    /// # Errors
    ///
    /// Those of `send`.
    pub async fn ask<E>(
        self,
        send: impl AsyncFn(Steering) -> Result<Rolling, E>,
    ) -> Result<Option<Rolling>, E> {
        match self {
            Self::Tell => return send(Steering::Tell).await.map(Some),
            Self::Begin(version, plan) => {
                return send(Steering::Begin(version, plan)).await.map(Some);
            }
            Self::Next | Self::Pace(_) | Self::Abort => {}
        }
        let rollout = match send(Steering::Tell).await? {
            Rolling::Underway(_, rollout) => rollout,
            Rolling::Settled(..) => return Ok(None),
            other => return Ok(Some(other)),
        };
        let turn = rollout.turn();
        let steering = match self {
            Self::Pace(pace) => Steering::Pace(turn, pace),
            Self::Abort => Steering::Stop(turn),
            Self::Next | _ => Steering::Next(turn, rollout.underway().nth()),
        };
        send(steering).await.map(Some)
    }
}
