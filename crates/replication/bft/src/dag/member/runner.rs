//! What applies the heights the consensus commits: the ledger, the
//! states it keeps at checkpoints, and what the heights hold of the
//! committee's consent.
//!
//! The consensus hands it each height in order ([`Due`]) and learns
//! what became of it ([`Executed`]). The consensus orders blocks without
//! looking at what the heights left: it needs to know only what the
//! runner tells it back, whenever it does.

use std::io;

use super::consents::Consents;
use super::{Applied, Base, Config, Event, Handover, Ran};
use crate::attest::Attesting;
use crate::checkpoint::Height;
use crate::committee::{ChangeCertificate, Vouchers};
use crate::order::Order;
use crate::rejection::Rejection;
use crate::replica::{Depot, Ledger, Outline, Settled};
use crate::view::Time;

/// The ledger a member applies, with what goes along with it.
#[derive(Debug)]
pub(super) struct Runner {
    ledger: Ledger,
    /// The states of the ledger it keeps at checkpoints.
    depot: Depot,
    /// What the heights of its epoch hold of the members' consent to a
    /// change of the committee, and to a split of the shard.
    consents: Consents,
}

/// A height the consensus committed, for the runner to apply: all it
/// needs of the DAG, so that it may apply it apart from the consensus.
#[derive(Debug)]
pub(super) struct Due {
    time: Time,
    commands: Vec<Vec<u8>>,
    /// The ledger as of the height, where a checkpoint falls there or a
    /// command names a change of the committee.
    base: Option<Base>,
}

impl Due {
    /// Whether a command of the height names a change of the committee,
    /// which may end the epoch there.
    pub(super) fn names_change(&self) -> bool {
        self.commands
            .iter()
            .any(|command| Order::names_change(command))
    }

    /// The ledger's next height, at `time`, which runs `commands` in
    /// order, with the ledger as of it where the runner needs that.
    pub(super) const fn new(time: Time, commands: Vec<Vec<u8>>, base: Option<Base>) -> Self {
        Self {
            time,
            commands,
            base,
        }
    }
}

/// What became of a height the runner applied.
#[derive(Debug)]
pub(super) struct Executed {
    /// Each command, with what became of it.
    ran: Vec<Ran>,
    /// The epoch that the height ended, and the next committee's.
    ended: Option<Handover>,
    /// What the consensus is to learn of: the consent it urges, the
    /// state it wrote.
    told: Vec<Event>,
    /// The ledger the height left, as its blocks say it.
    applied: Applied,
    /// Whether every member says, as of the height, the ledger it applied.
    attesting: Attesting,
    /// The ledger the height left, as one behind is shown it.
    outline: Outline,
}

impl Executed {
    /// Each command, with what became of it; the epoch the height
    /// ended; what the consensus is to learn of.
    pub(super) fn parts(self) -> (Vec<Ran>, Option<Handover>, Vec<Event>) {
        (self.ran, self.ended, self.told)
    }

    /// The ledger the height left, as its blocks say it, and whether
    /// every member says the ledger it applied as of the height.
    pub(super) const fn applied(&self) -> (Applied, Attesting) {
        (self.applied, self.attesting)
    }

    /// The ledger the height left, as one behind is shown it.
    pub(super) fn outline(&self) -> Outline {
        self.outline.clone()
    }
}

impl Runner {
    /// The runner of `ledger`, whose checkpoints `depot` keeps, with the
    /// consent its heights hold.
    pub(super) const fn new(ledger: Ledger, depot: Depot, consents: Consents) -> Self {
        Self {
            ledger,
            depot,
            consents,
        }
    }

    /// The ledger, as far as it applied it.
    pub(super) const fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// What it checks its callers' chains of delegations with.
    pub(super) const fn trust(&self) -> &oleaph_crypto::Trust {
        self.ledger.trusted()
    }

    /// The ledger, to move it to a state taken from the others.
    pub(super) const fn ledger_mut(&mut self) -> &mut Ledger {
        &mut self.ledger
    }

    /// The ledger, once the member stops.
    pub(super) fn into_ledger(self) -> Ledger {
        self.ledger
    }

    /// The states it keeps at checkpoints.
    pub(super) const fn depot(&self) -> &Depot {
        &self.depot
    }

    /// The states it keeps at checkpoints, to keep one it took.
    pub(super) const fn depot_mut(&mut self) -> &mut Depot {
        &mut self.depot
    }

    /// What the heights of its epoch hold of the committee's consent.
    pub(super) const fn consents(&self) -> &Consents {
        &self.consents
    }

    /// Whether it needs the ledger as of `height`, which runs `commands`,
    /// to apply it: where a checkpoint falls, or a command names a change
    /// of the committee.
    pub(super) fn wants_base(&self, height: Height, commands: &[Vec<u8>]) -> bool {
        self.ledger.falls_at(height) || commands.iter().any(|command| Order::names_change(command))
    }

    /// Starts again from a state whose heights hold `consents`.
    pub(super) fn restart(&mut self, consents: Consents) {
        self.consents = consents;
    }

    /// Applies `due`, the ledger's next height, under `config`, whose
    /// signers `vouchers` names. The first change among its commands
    /// that the committee made ends its epoch at this height: the state
    /// there is kept, whenever the last was, for the next committee
    /// starts from it.
    ///
    /// # Errors
    ///
    /// When the state at a checkpoint cannot be kept, or `due` lacks the
    /// ledger as of a height that needs it.
    pub(super) fn run(
        &mut self,
        due: Due,
        config: &Config,
        vouchers: &Vouchers,
    ) -> io::Result<Executed> {
        let Due {
            time,
            commands,
            base,
        } = due;
        let prior = self.ledger.now();
        let advanced = commands.iter().map(Vec::as_slice);
        let mut settled = self.ledger.advance(time, advanced, vouchers);
        let mut ended = None;
        let changes = commands.iter().zip(&mut settled);
        for (command, became) in changes.filter(|(_, became)| matches!(became, Settled::Change(_)))
        {
            let Ok(Order::Change(change)) = Order::decode(command) else {
                *became = Settled::Garbled;
                continue;
            };
            match Self::made(config, &change, ended.as_ref(), base.as_ref()) {
                Ok(handover) => ended = Some(handover),
                Err(rejection) => *became = Settled::Refused(rejection),
            }
        }
        for (command, became) in commands.iter().zip(&settled) {
            if *became == Settled::Endorsed {
                self.consents.note(config, command);
            }
        }
        let mut told = Vec::new();
        if ended.is_none() {
            told.extend(self.consents.urge(config));
        }
        let ran = commands.into_iter().zip(settled);
        let ran = ran.map(|(command, became)| Ran {
            command,
            settled: became,
        });
        let ran: Vec<Ran> = ran.collect();
        let saved = if self.ledger.falls() || ended.is_some() {
            let base =
                base.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
            let mut start = Vec::new();
            base.encode(&mut start)?;
            // The epoch after one that ended starts with no consent.
            let consents = match ended {
                Some(_) => Consents::default(),
                None => self.consents.clone(),
            };
            let snapshot = consents.snapshot(&mut self.ledger, &start)?;
            if ended.is_some() {
                // The journal lets the epoch's blocks go next: the state
                // is whole on disk before that.
                self.depot.take(&snapshot)?;
                Some(self.ledger.height())
            } else {
                self.depot.keep(snapshot)?
            }
        } else {
            None
        };
        told.extend(saved.map(Event::Saved));
        let ledger = &self.ledger;
        Ok(Executed {
            ran,
            ended,
            told,
            applied: Applied::new(ledger.height(), ledger.attested()),
            attesting: Attesting::after(prior, time),
            outline: ledger.outline(),
        })
    }

    /// The epoch that `change` starts after this one, if the committee
    /// of `config` made the change and no other `ended` the epoch
    /// before it: `base` is the ledger as of the height that holds it.
    pub(super) fn made(
        config: &Config,
        change: &ChangeCertificate,
        ended: Option<&Handover>,
        base: Option<&Base>,
    ) -> Result<Handover, Rejection> {
        if ended.is_some() {
            return Err(Rejection::Ended(config.epoch()));
        }
        // The votes of the epoch's sub-DAGs up to this height's.
        let scores = base.map(|base| base.scores().clone()).unwrap_or_default();
        Handover::after(config, change, scores)
    }
}
