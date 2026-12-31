//! Whoever brings a space that shares its shard a version of an app by the token
//! of a job.
//!
//! The shard keeps nothing of the token, so each step goes with all that is
//! asked by it. A member says that a step is taken once the shard did it, and
//! as well when there was nothing left to do. So the members that are told
//! after the first learn whether it lied, without a block of their own.

use std::iter::repeat_n;

use oleaph_bft::{Consignment, Step};
use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Barred, Debut, Lacked};

use super::super::{SHARE_AGAIN, SHARES};
use super::{Brought, Cargo, Stage, Tally, readying};
use crate::remote::{Call, Noted, Parted, Parting, Publishing, Reply, Request};
use crate::shards::{Error, Shards};

/// One that brings the version of a [`Cargo`] to a space that shares `shard`.
pub(super) struct Consignor<'cargo, S> {
    shards: &'cargo S,
    /// As the client knows it by.
    shard: ShardId,
    cargo: &'cargo Cargo<'cargo>,
}

impl<'cargo, S: Shards> Consignor<'cargo, S> {
    pub(super) const fn new(
        shards: &'cargo S,
        shard: ShardId,
        cargo: &'cargo Cargo<'cargo>,
    ) -> Self {
        Self {
            shards,
            shard,
            cargo,
        }
    }

    /// Has the space put the version in place, if the shard has all its parts
    /// then.
    ///
    /// # Errors
    ///
    /// [`Error::Uncertain`] when too few members answered alike.
    pub(super) async fn bring(&self) -> Result<Brought, Error> {
        match self.agreed(None).await? {
            Stage::Whole => {}
            Stage::Lacking(lacked) => return Ok(Brought::Lacking(lacked)),
            Stage::Refused(why) => return Ok(Brought::Refused(why)),
        }
        match readying::readied(self.shards, self.shard, self.cargo.body).await {
            Err(Error::Failed(why)) => return Ok(Brought::Refused(why)),
            other => other?,
        }
        // It is the only shard of the space: none is to run the version before
        // the app writes what only that reads.
        let goes_on = (self.cargo.debut == Debut::Live).then_some(Step::Format);
        for step in std::iter::once(Step::Version).chain(goes_on) {
            if let Stage::Refused(why) = self.agreed(Some(&step)).await? {
                return Ok(Brought::Refused(why));
            }
        }
        Ok(Brought::InPlace)
    }

    /// What so many members as may lie, and one more, say alike once they were
    /// brought `step`, or else the parts there are.
    async fn agreed(&self, step: Option<&Step>) -> Result<Stage, Error> {
        let members = self.shards.holders(self.shard).unwrap_or_default();
        let mut tally = Tally::of(&members);
        for member in members {
            let stage = match step {
                Some(step) => self.told(member, step.clone()).await,
                None => self.supplied(member).await,
            };
            if let Some(known) = stage.and_then(|stage| tally.count(stage)) {
                return Ok(known);
            }
        }
        Err(Error::Uncertain)
    }

    /// How `member` stands to the version, once it was brought what it lacks and
    /// told to make it ready: `None` if it does not answer.
    async fn supplied(&self, member: NodeId) -> Option<Stage> {
        let mut lacked = self.lacked(member).await?;
        if !lacked.is_empty() && !self.cargo.parts.is_empty() {
            if let Some(refused) = self.sent(member).await? {
                return Some(refused);
            }
            lacked = self.lacked(member).await?;
        }
        if lacked.is_empty() {
            return self.told(member, Step::Ready).await;
        }
        Some(Stage::Lacking(lacked))
    }

    /// Brings `member` the parts there are: `None` if it does not answer, and
    /// else what became of the first that is not taken, if one is not.
    async fn sent(&self, member: NodeId) -> Option<Option<Stage>> {
        for part in self.cargo.parts {
            let stage = self.told(member, Step::Part(part.clone())).await?;
            if stage != Stage::Whole {
                return Some(Some(stage));
            }
        }
        Some(None)
    }

    /// The parts of the version that `member` says its shard lacks.
    async fn lacked(&self, member: NodeId) -> Option<Vec<Lacked>> {
        let manifest = self.cargo.commission.manifest()?;
        let asked = Call::Parting(Parting::Lacking {
            app: Some(self.cargo.app.clone()),
            parts: manifest.parts().to_vec(),
        });
        if let Reply::Parted(Parted::Lacking(lacked)) = self.ask(member, asked).await? {
            Some(lacked)
        } else {
            None
        }
    }

    /// What `member` says became of `step`: [`Stage::Whole`] once it is done.
    /// A space that used up its share of the shard for now is waited for.
    async fn told(&self, member: NodeId, step: Step) -> Option<Stage> {
        let step = Consignment::new(self.cargo.commission.clone(), step);
        let asked = Call::Publish(Publishing::Delivery(step.encode().ok()?));
        let mut shares = repeat_n(SHARE_AGAIN, SHARES);
        loop {
            let reply = self.ask(member, asked.clone()).await?;
            if reply != Reply::Refused(Abort::Barred(Barred::Spent)) {
                return became(reply);
            }
            self.shards.pause(shares.next()?).await;
        }
    }

    async fn ask(&self, member: NodeId, asked: Call) -> Option<Reply> {
        let request = Request::Shard(self.shard, asked);
        self.shards.ask_one(member, request).await
    }
}

/// What `reply` says became of a step, if that is what it tells.
fn became(reply: Reply) -> Option<Stage> {
    let Reply::Noted(noted) = reply else {
        return None;
    };
    if noted == Noted::Taken {
        return Some(Stage::Whole);
    }
    if let Noted::Refused(why) = noted {
        Some(Stage::Refused(why))
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
