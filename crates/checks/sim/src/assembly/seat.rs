//! One member of an [`Assembly`](super::Assembly), with what its node
//! keeps for it.

use std::collections::BTreeSet;

use oleaph_bft::Time;
use oleaph_bft::dag::{Block, BlockId, Config, Core, Decision, Event, Round, Slot, Step};
use oleaph_consensus::NodeId;

use super::Discord;

/// Whether a member follows the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conduct {
    Honest,
    TwoFaced,
}

/// A member, or one face of a member with two.
#[derive(Debug)]
pub(super) struct Seat {
    core: Core,
    config: Config,
    conduct: Conduct,
    /// The members its blocks go to.
    audience: BTreeSet<NodeId>,
    /// The blocks on its disk.
    kept: Vec<Block>,
    /// The blocks that came since its last own: lost with the power.
    loose: Vec<Block>,
    /// The blocks it was sent or made since it started, kept or not.
    seen: BTreeSet<BlockId>,
    /// Its last own block.
    last: Option<Block>,
    /// The rounds it made a block of, whatever it remembers.
    rounds: BTreeSet<Round>,
    /// The blocks it lacks.
    wanted: BTreeSet<BlockId>,
    /// The round it waits for the leaders of, and until when.
    timer: Option<(Round, u64)>,
    /// How many slots it has given the decisions of since it started.
    given: usize,
}

impl Seat {
    /// The member of `config`, whose blocks go to `audience`.
    pub(super) fn new(config: Config, audience: BTreeSet<NodeId>) -> Self {
        Self {
            core: Core::new(config.clone()),
            config,
            conduct: Conduct::Honest,
            audience,
            kept: Vec::new(),
            loose: Vec::new(),
            seen: BTreeSet::new(),
            last: None,
            rounds: BTreeSet::new(),
            wanted: BTreeSet::new(),
            timer: None,
            given: 0,
        }
    }

    /// Makes the member two in one, and returns the second: each makes
    /// its own blocks, this one shows them to every other of the members
    /// it sent to and the second to the rest.
    pub(super) fn split(&mut self) -> Self {
        let node = self.node();
        let (one, other): (Vec<_>, Vec<_>) = self
            .audience
            .iter()
            .copied()
            .filter(|to| *to != node)
            .enumerate()
            .partition(|(place, _)| place.is_multiple_of(2));
        let faces = |half: Vec<(usize, NodeId)>| half.into_iter().map(|(_, to)| to).collect();
        self.conduct = Conduct::TwoFaced;
        self.audience = faces(one);
        let mut face = Self::new(self.config.clone(), faces(other));
        face.conduct = Conduct::TwoFaced;
        face
    }

    /// The member.
    pub(super) const fn node(&self) -> NodeId {
        self.core.node()
    }

    /// The round of its last block.
    pub(super) fn round(&self) -> Round {
        self.core.round()
    }

    /// How many slots it has given the decisions of since it started.
    pub(super) const fn given(&self) -> usize {
        self.given
    }

    /// The members its blocks go to.
    pub(super) const fn audience(&self) -> &BTreeSet<NodeId> {
        &self.audience
    }

    /// The block `id`, if it took it in.
    pub(super) fn holds(&self, id: BlockId) -> Option<&Block> {
        self.core.block(id)
    }

    /// Its last own block, to show again, and the blocks it lacks, to
    /// ask for again.
    pub(super) fn reminders(&self) -> (Option<Block>, Vec<BlockId>) {
        (self.last.clone(), self.wanted.iter().copied().collect())
    }

    /// The round it has waited for the leaders of long enough at `now`,
    /// once.
    pub(super) fn timed_out(&mut self, now: u64) -> Option<Round> {
        self.timer
            .take_if(|(_, until)| *until <= now)
            .map(|(round, _)| round)
    }

    /// Starts again with what is on its disk.
    pub(super) fn restart(&mut self) {
        self.core = Core::recover(self.config.clone(), self.kept.iter().cloned());
        self.loose.clear();
        self.seen = self.kept.iter().map(|block| block.header().id()).collect();
        self.wanted.clear();
        self.timer = None;
        self.given = 0;
    }

    /// Is sent `block` at `now`: see [`Self::told`].
    pub(super) fn sent(
        &mut self,
        block: &Block,
        now: u64,
        patience: u64,
        agreed: &mut Vec<(Slot, Decision)>,
    ) -> Result<(Vec<Block>, Vec<BlockId>), Discord> {
        if self.seen.insert(block.header().id()) {
            self.loose.push(block.clone());
        }
        self.told(
            Event::Received(Box::new(block.clone())),
            now,
            patience,
            agreed,
        )
    }

    /// Tells the member of `event` at `now`, keeps what it makes with all
    /// that came before it, sets its timer to run `patience`, and checks
    /// what it decides against `agreed`, the decisions of the others.
    /// Returns the blocks it made, to send, and the blocks it lacks that
    /// it did not ask for yet.
    pub(super) fn told(
        &mut self,
        event: Event,
        now: u64,
        patience: u64,
        agreed: &mut Vec<(Slot, Decision)>,
    ) -> Result<(Vec<Block>, Vec<BlockId>), Discord> {
        self.core.tick(Time::new(now));
        let step = self.core.handle(event);
        self.keep(&step)?;
        self.wanted.retain(|id| !self.seen.contains(id));
        let asked: Vec<BlockId> = step
            .wanted()
            .iter()
            .copied()
            .filter(|id| !self.seen.contains(id) && self.wanted.insert(*id))
            .collect();
        // A timer that runs already for the round runs on.
        if let Some(round) = step.timer()
            && self.timer.is_none_or(|(waited, _)| waited != round)
        {
            self.timer = Some((round, now.saturating_add(patience)));
        }
        self.agree(&step, agreed)?;
        Ok((step.made().to_vec(), asked))
    }

    /// Puts the blocks `step` made on its disk, with all that came before
    /// each.
    fn keep(&mut self, step: &Step) -> Result<(), Discord> {
        for block in step.made() {
            let round = block.header().round();
            if !self.rounds.insert(round) && self.conduct == Conduct::Honest {
                return Err(Discord::TwoBlocks {
                    member: self.node(),
                    round,
                });
            }
            self.kept.append(&mut self.loose);
            self.kept.push(block.clone());
            let _new = self.seen.insert(block.header().id());
            self.last = Some(block.clone());
        }
        Ok(())
    }

    /// Checks what `step` decides against `agreed`, which it adds to: a
    /// member with two faces decides nothing that counts.
    fn agree(&mut self, step: &Step, agreed: &mut Vec<(Slot, Decision)>) -> Result<(), Discord> {
        let decided = match self.conduct {
            Conduct::Honest => step.decided(),
            Conduct::TwoFaced => &[],
        };
        for decision in decided {
            let known = agreed.get(self.given).copied();
            if known.is_some_and(|known| known != *decision) {
                return Err(Discord::Disagreed {
                    member: self.node(),
                    slot: decision.0,
                });
            }
            if known.is_none() {
                agreed.push(*decision);
            }
            self.given = self.given.saturating_add(1);
        }
        Ok(())
    }
}
