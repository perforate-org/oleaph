//! What a node sees of itself and of the nodes beside it at one moment.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;

use super::super::others::Reached;
use super::held::{Held, changes};
use super::trouble::Trouble;
use crate::chores::balance::fare::SCARCE;

/// With less of the disk free than this many hundredths, it is short of room.
const SHORT: u64 = 10;
/// How many more have to be free before that is over: else a disk at the edge
/// would be told of again and again.
const SPARE: u64 = 2;
/// How long a write to the disk may take.
const SLOW: Duration = Duration::from_secs(1);
/// How far the clocks of two nodes may be apart, in milliseconds.
const APART: u64 = 500;

/// What a node sees.
#[derive(Debug, Clone, Default)]
pub(super) struct Sight {
    shards: BTreeMap<ShardId, Held>,
    /// How many hundredths of its disk are free, if the system tells.
    room: Option<u64>,
    /// How long the last write to the disk took, or takes already.
    wrote: Duration,
    others: BTreeMap<NodeId, Reached>,
}

impl Sight {
    /// That of a node that holds `shards`, and to which the `others` are so.
    pub(super) fn new(shards: BTreeMap<ShardId, Held>, others: BTreeMap<NodeId, Reached>) -> Self {
        Self {
            shards,
            others,
            ..Self::default()
        }
    }

    /// The same, on a disk of which `room` hundredths are free, if the system
    /// tells, and where the last write `wrote` for so long.
    pub(super) fn on_disk(self, room: Option<u64>, wrote: Duration) -> Self {
        Self {
            room,
            wrote,
            ..self
        }
    }

    /// The same, with what it saw `before` of the shards that it knows
    /// nothing of now but that they do not run.
    pub(super) fn after(self, before: &Self) -> Self {
        let shards = self.shards.into_iter();
        let shards = shards.map(|(shard, held)| match before.shards.get(&shard) {
            Some(known) => (shard, held.after(known)),
            None => (shard, held),
        });
        Self {
            shards: shards.collect(),
            ..self
        }
    }

    /// What is said of the shards that the node holds now, or held as it saw
    /// `before`.
    pub(super) fn since(&self, before: &Self) -> Vec<String> {
        let ids: BTreeSet<_> = self.shards.keys().chain(before.shards.keys()).collect();
        let said = |id: &ShardId| changes(*id, before.shards.get(id), self.shards.get(id));
        ids.into_iter().flat_map(said).collect()
    }

    /// What is wrong, and what is said of it; `standing` was so just before.
    pub(super) fn troubles(&self, standing: &BTreeSet<Trouble>) -> BTreeMap<Trouble, String> {
        let shards = self.shards.iter();
        let shards = shards.filter_map(|(shard, held)| held.trouble(*shard));
        let others = self.others.iter();
        let others = others.filter_map(|(node, reached)| of_other(*node, *reached, standing));
        shards.chain(others).chain(self.of_disk(standing)).collect()
    }

    fn of_disk(&self, standing: &BTreeSet<Trouble>) -> impl Iterator<Item = (Trouble, String)> {
        let below = |trouble: Trouble, least: u64| {
            let spare = if standing.contains(&trouble) {
                SPARE
            } else {
                0
            };
            let room = self
                .room
                .filter(|room| *room < least.saturating_add(spare))?;
            Some((trouble, format!("{room}% of the disk is free")))
        };
        let slow = (self.wrote >= SLOW).then(|| {
            let took = seconds(self.wrote);
            (Trouble::Slow, format!("a write to the disk took {took}"))
        });
        let room = [below(Trouble::Short, SHORT), below(Trouble::Scarce, SCARCE)];
        room.into_iter().chain([slow]).flatten()
    }
}

/// What is wrong with `node`, which was `reached` so.
fn of_other(
    node: NodeId,
    reached: Reached,
    standing: &BTreeSet<Trouble>,
) -> Option<(Trouble, String)> {
    match reached {
        Reached::Unasked => None,
        Reached::Silent => Some((Trouble::Silent(node), format!("{node} does not answer"))),
        Reached::Answering(ahead) => {
            let trouble = Trouble::Apart(node);
            let most = if standing.contains(&trouble) {
                APART.div_ceil(2)
            } else {
                APART
            };
            let apart = ahead.unsigned_abs();
            let side = if ahead.is_negative() {
                "behind"
            } else {
                "ahead of"
            };
            let by = seconds(Duration::from_millis(apart));
            (apart > most).then(|| {
                let said = format!("the clock of {node} is {by} {side} this node's");
                (trouble, said)
            })
        }
    }
}

/// `span`, as people are told it.
pub(super) fn seconds(span: Duration) -> String {
    let tenths = span.as_millis().div_ceil(100);
    let whole = tenths.checked_div(10).unwrap_or(0);
    match tenths.checked_rem(10) {
        Some(tenth) if whole < 60 => format!("{whole}.{tenth}s"),
        _ => format!("{whole}s"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::seconds;

    #[test]
    fn tenths_of_a_second_are_told_for_less_than_a_minute() {
        let told = |millis| seconds(Duration::from_millis(millis));
        assert_eq!(told(1), "0.1s");
        assert_eq!(told(59_900), "59.9s");
        assert_eq!(told(60_000), "60s");
    }
}
