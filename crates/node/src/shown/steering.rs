//! A new version of an app on its way to everybody, as an operator in the
//! browser sees it and steers it.

use std::sync::Arc;
use std::time::Duration;

use oleaph_meta::{Meta, Rollout, SpaceName, Steering};
use oleaph_net::{Quic, Replica};
use oleaph_rollout::{Pace, Step, Tally};
use oleaph_storage::{AppName, Deadline, Others};
use serde::{Deserialize, Serialize};

use super::linking::spelled;
use crate::NodeError;
use crate::chores::install::asked::Operated;

/// How long an operator waits: a shard with no majority changes nothing.
const PATIENCE: Duration = Duration::from_secs(30);

/// A version of an app on its way to everybody.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Way {
    /// Its number, which no other of the app has.
    turn: u64,
    version: String,
    /// The steps that it takes, before everybody gets it.
    steps: Vec<Stage>,
    /// Which of them it is at, from 0.
    at: u8,
    /// When that one is over, in milliseconds since the Unix epoch: never, while
    /// it is held.
    over: Option<u64>,
    failed: Failed,
    /// How those fare who get the version before.
    others: Faring,
}

/// A step on the way to everybody.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Stage {
    /// How many of the people get the version, in hundredths of a percent:
    /// nobody does while it is tried in the shadow.
    share: u16,
    /// For how many seconds.
    lasts: u64,
}

/// How many people were failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) struct Failed {
    /// By the new version.
    new: u32,
    /// By the one before.
    old: u32,
    /// By the new one alone, in the shadow.
    shadow: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Faring {
    AsBefore,
    Worse,
}

/// What an operator asks of a version on its way.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Steer {
    #[serde(deserialize_with = "spelled")]
    space: SpaceName,
    #[serde(deserialize_with = "spelled")]
    app: AppName,
    /// The version they saw on its way, by its number.
    turn: u64,
    word: Word,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Word {
    /// To go on now from the step of this number, which they saw it at.
    Next(u8),
    Hold,
    Resume,
    Abort,
}

impl From<&Rollout> for Way {
    fn from(rollout: &Rollout) -> Self {
        let underway = rollout.underway();
        Self {
            turn: rollout.turn(),
            version: rollout.version().to_string(),
            steps: underway.steps().iter().map(Stage::from).collect(),
            at: underway.nth(),
            over: underway.over().map(Deadline::millis),
            failed: rollout.tally().into(),
            others: match rollout.others() {
                Others::AsBefore => Faring::AsBefore,
                Others::Worse => Faring::Worse,
            },
        }
    }
}

impl From<&Step> for Stage {
    fn from(step: &Step) -> Self {
        Self {
            share: step.share().hundredths(),
            lasts: step.lasts().as_secs(),
        }
    }
}

impl From<Tally> for Failed {
    fn from(tally: Tally) -> Self {
        Self {
            new: tally.new_version(),
            old: tally.old_version(),
            shadow: tally.in_shadow(),
        }
    }
}

impl Word {
    /// The same, for the version of `turn`.
    const fn to(self, turn: u64) -> Steering {
        match self {
            Self::Next(nth) => Steering::Next(turn, nth),
            Self::Hold => Steering::Pace(turn, Pace::Held),
            Self::Resume => Steering::Pace(turn, Pace::Going),
            Self::Abort => Steering::Stop(turn),
        }
    }
}

/// Does what `steer` says, by `held`, the node's replica of the meta shard if
/// it has one, whose leader it reaches through `quic`. It tells how far the
/// version is then, if it is still on its way.
pub(super) async fn steered(
    held: Option<Arc<Replica>>,
    quic: &Quic,
    steer: Steer,
) -> Result<Option<Way>, String> {
    let steering = steer.word.to(steer.turn);
    let rolls = async |meta: &Replica| {
        let operated = Operated::new(Meta::new(meta, quic), steer.space);
        operated.rolls(steer.app, steering).await
    };
    let rollout = patiently(held, rolls).await?;
    Ok(rollout.as_ref().map(Way::from))
}

/// Does `work` by `meta`, or says why it was not done, also when it takes too
/// long.
pub(super) async fn patiently<T>(
    meta: Option<Arc<Replica>>,
    work: impl AsyncFnOnce(&Replica) -> Result<T, NodeError>,
) -> Result<T, String> {
    let meta = meta.ok_or("this node holds no replica of the meta shard: ask one that does")?;
    timely(async { work(&meta).await.map_err(|error| error.to_string()) }).await
}

/// What comes of `work`, if it takes no longer than an operator waits.
pub(super) async fn timely<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    let done = tokio::time::timeout(PATIENCE, work).await;
    done.map_err(|_late| "it took too long: try again".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_operator_says_a_word_to_the_version_they_saw() {
        for (word, steering) in [
            (r#"{"next":2}"#, "next 7 2"),
            (r#""hold""#, "hold 7"),
            (r#""resume""#, "resume 7"),
            (r#""abort""#, "stop 7"),
        ] {
            let asked = format!(r#"{{"space":"default","app":"shop","turn":7,"word":{word}}}"#);
            let steer: Steer = serde_json::from_str(&asked).unwrap();
            assert_eq!(steer.word.to(steer.turn).to_string(), steering);
        }
    }
}
