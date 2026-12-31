//! Whoever brings the shards of a Byzantine fault tolerant space a version of
//! an app by the token of a job, which every member checks for itself.
//!
//! No member's word is taken alone: what one answers counts once as many more
//! say the same as may lie. Each is brought what it says it lacks, so one that
//! is behind the others catches up, and one that lies is sent for nothing.
//!
//! A space that shares its shard is brought it as [`consignor`] says.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_bft::{Commission, Delivery, Pass};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_meta::Left;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Abort, AppName, Debut, Digest, Lacked, Packed};

use self::consignor::Consignor;
use super::{Controller, Round, readying, untold};
use crate::direct::pauses;
use crate::remote::{Call, Noted, Publishing, Reply, Request};
use crate::shards::{Error, Shards};

mod consignor;

/// A version of an app that a job puts, with the token that lets it.
#[derive(Debug, Clone)]
pub struct Cargo<'parts> {
    commission: Commission,
    pass: Pass,
    app: AppName,
    debut: Debut,
    body: Digest,
    parts: &'parts [Packed],
}

impl Cargo<'_> {
    /// The version of `app` whose body has the digest `body`, which is to come
    /// as `debut` says, by the token of `commission`, whose hash is `pass`.
    #[must_use]
    pub fn new(
        (commission, pass): (Commission, Pass),
        (app, debut): (AppName, Debut),
        body: Digest,
    ) -> Self {
        Self {
            commission,
            pass,
            app,
            debut,
            body,
            parts: &[],
        }
    }

    /// The same, with these of its parts.
    #[must_use]
    pub fn with(self, parts: &[Packed]) -> Cargo<'_> {
        Cargo { parts, ..self }
    }
}

/// What became of a [`Cargo`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Brought {
    /// Every shard has the version.
    InPlace,
    /// The shards lack these parts, which are to be brought with the others,
    /// by the same token.
    Lacking(Vec<Lacked>),
    /// The shards do not take it, for this reason.
    Refused(String),
}

/// How many pauses a shard is given to put a version in place before another of
/// its members is told to.
const GLANCES: usize = 5;

/// What a shard is to come to.
#[derive(Debug, Clone, Copy)]
enum Goal<'cargo> {
    /// It has the version of this in place.
    Placed(&'cargo Cargo<'cargo>),
    /// It has no such app.
    Gone(&'cargo AppName),
}

/// How a member stands to a version that is brought.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// It has all the parts.
    Whole,
    Lacking(Vec<Lacked>),
    Refused(String),
}

/// What members answered so far, of which as many as may lie and one more are
/// to say the same.
struct Tally {
    needed: usize,
    whole: usize,
    lacking: Vec<Vec<Lacked>>,
    refused: usize,
}

impl Tally {
    /// Of a shard with these `members`.
    fn of(members: &BTreeSet<NodeId>) -> Self {
        Self {
            needed: Tolerance::of(members.len()).map_or(1, Tolerance::one_honest),
            whole: 0,
            lacking: Vec::new(),
            refused: 0,
        }
    }

    /// Counts what one more says: what the shard is then known to say.
    fn count(&mut self, stage: Stage) -> Option<Stage> {
        let (count, known) = match stage {
            Stage::Whole => {
                self.whole = self.whole.saturating_add(1);
                (self.whole, Stage::Whole)
            }
            Stage::Lacking(lacked) => {
                self.lacking.push(lacked);
                (self.lacking.len(), Stage::Lacking(united(&self.lacking)))
            }
            Stage::Refused(why) => {
                self.refused = self.refused.saturating_add(1);
                (self.refused, Stage::Refused(why))
            }
        };
        (count >= self.needed).then_some(known)
    }
}

/// All that `each` says is lacking, each part once: packed over what they agree
/// on, or else over none.
fn united(each: &[Vec<Lacked>]) -> Vec<Lacked> {
    let mut over: BTreeMap<Digest, Option<Digest>> = BTreeMap::new();
    for part in each.iter().flatten() {
        let base = over.entry(part.part()).or_insert_with(|| part.base());
        if *base != part.base() {
            *base = None;
        }
    }
    let parts = over.into_iter();
    parts.map(|(part, base)| Lacked::new(part, base)).collect()
}

/// Brings Byzantine fault tolerant spaces versions of apps, through the shards
/// `S` reaches, by the tokens of jobs: it signs nothing itself.
#[derive(Debug)]
pub struct Bearer<'shards, S> {
    controller: Controller<'shards, S>,
}

impl<'shards, S: Shards> Bearer<'shards, S> {
    /// One that reaches the shards through `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self {
            controller: Controller::new(shards),
        }
    }

    const fn shards(&self) -> &'shards S {
        self.controller.shards
    }

    /// Has every shard of `space` put the version of `cargo` in place, if they
    /// have all its parts then. Bringing it again changes nothing, so one that
    /// failed on the way is brought again.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when no shard of the space is known, and
    /// [`Error::Uncertain`] when too few members of one answered alike. The
    /// shards before that one may have the version.
    pub async fn bring(&self, space: SpaceId, cargo: &Cargo<'_>) -> Result<Brought, Error> {
        if let Some(shard) = self.controller.shared(space).await? {
            return Consignor::new(self.shards(), shard, cargo).bring().await;
        }
        // All are asked first: a version that is not whole goes to none, and
        // what any lacks is asked for at once.
        let mut lacking = Vec::new();
        let mut asked = BTreeSet::new();
        while let Some(shard) = untold(&self.controller.shards_of(space).await?, &asked) {
            match self.stage(shard, cargo).await? {
                Stage::Whole => {}
                Stage::Lacking(lacked) => lacking.push(lacked),
                Stage::Refused(why) => return Ok(Brought::Refused(why)),
            }
            let _first = asked.insert(shard);
        }
        if !lacking.is_empty() {
            return Ok(Brought::Lacking(united(&lacking)));
        }
        if cargo.debut == Debut::Live
            && let Some(why) = self.tried(space, cargo).await?
        {
            return Ok(Brought::Refused(why));
        }
        let mut round = Round::of((cargo.debut == Debut::Live).then_some(&cargo.app));
        let holder = |area: &[u8]| self.shards().locate(space, area);
        while let Some(shard) = round.next(&self.controller.shards_of(space).await?, holder) {
            // One that split off another since has what that had.
            let step = Delivery::Version(cargo.pass);
            if let Some(why) = self.place(shard, cargo, &step).await? {
                return Ok(Brought::Refused(why));
            }
        }
        if cargo.debut == Debut::Live {
            self.go_on(space, cargo).await?;
        }
        Ok(Brought::InPlace)
    }

    /// Has the shards of `space` keep the version of `cargo` to be tried, if one
    /// of them has data of the app left in a format of before: it may be one
    /// that the version does not read, and none runs it unless all would. Why
    /// one does not, if so.
    async fn tried(&self, space: SpaceId, cargo: &Cargo<'_>) -> Result<Option<String>, Error> {
        let kept = self.controller.kept(space, &cargo.app).await?;
        if kept.iter().all(|(_, _, left)| *left == Left::Nothing) {
            return Ok(None);
        }
        let trial = Cargo {
            debut: Debut::Trial,
            ..cargo.clone()
        };
        for (shard, ..) in kept {
            let step = Delivery::Trial(cargo.pass);
            if let Some(why) = self.place(shard, &trial, &step).await? {
                return Ok(Some(why));
            }
        }
        Ok(None)
    }

    /// Has every shard of `space`, which all run the version of `cargo`, go on
    /// to the newest format that it knows of the app's data.
    async fn go_on(&self, space: SpaceId, cargo: &Cargo<'_>) -> Result<(), Error> {
        let mut told = BTreeSet::new();
        while let Some(shard) = untold(&self.controller.shards_of(space).await?, &told) {
            self.settled(shard, cargo).await?;
            let _first = told.insert(shard);
        }
        Ok(())
    }

    /// Has one honest member of `shard` told that every shard runs the version
    /// of `cargo`.
    async fn settled(&self, shard: ShardId, cargo: &Cargo<'_>) -> Result<(), Error> {
        let members = self.shards().holders(shard).unwrap_or_default();
        let mut needed = Tolerance::of(members.len()).map_or(1, Tolerance::one_honest);
        for member in members {
            if needed == 0 {
                break;
            }
            // It refuses where another version runs by now, or it went on
            // before: there is nothing left to do then.
            if self.settle((member, shard), cargo).await.is_some() {
                needed = needed.saturating_sub(1);
            }
        }
        if needed > 0 {
            return Err(Error::Uncertain);
        }
        Ok(())
    }

    /// Tells `member` that every shard runs the version of `cargo`: `None` if it
    /// does not answer.
    async fn settle(&self, member: (NodeId, ShardId), cargo: &Cargo<'_>) -> Option<()> {
        // The version may be there by another token, whose job broke off.
        if self.lacked(member, cargo.pass).await?.is_none() {
            let token = Delivery::Token(Box::new(cargo.commission.clone()));
            let _refused = self.deliver(member, &token).await?;
        }
        let _refused = self.deliver(member, &Delivery::Format(cargo.pass)).await?;
        Some(())
    }

    /// Has every shard of `space` remove `app`, which stands in for another
    /// one for a pull request, by the token of `commission`, which closes that.
    /// Bringing it again changes nothing.
    ///
    /// # Errors
    ///
    /// As [`Bearer::bring`].
    pub async fn close(
        &self,
        space: SpaceId,
        (commission, app): (Commission, &AppName),
    ) -> Result<Brought, Error> {
        if self.controller.shared(space).await?.is_some() {
            let why = "on a shard that spaces share, no app runs for a pull request";
            return Ok(Brought::Refused(why.to_owned()));
        }
        let word = Delivery::Token(Box::new(commission));
        let mut told = BTreeSet::new();
        while let Some(shard) = untold(&self.controller.shards_of(space).await?, &told) {
            if let Some(why) = self.tell(shard, &word, Goal::Gone(app)).await? {
                return Ok(Brought::Refused(why));
            }
            let _first = told.insert(shard);
        }
        Ok(Brought::InPlace)
    }

    /// How `shard` stands to the version of `cargo`, once it was brought the
    /// token and those of the parts there are.
    async fn stage(&self, shard: ShardId, cargo: &Cargo<'_>) -> Result<Stage, Error> {
        if self.is_at(shard, Goal::Placed(cargo)).await? {
            return Ok(Stage::Whole);
        }
        let members = self.shards().holders(shard).unwrap_or_default();
        let mut tally = Tally::of(&members);
        for member in members {
            let Some(stage) = self.supply((member, shard), cargo).await else {
                continue;
            };
            if let Some(known) = tally.count(stage) {
                return Ok(known);
            }
        }
        Err(Error::Uncertain)
    }

    /// How `member` stands to it, once it was brought what it lacks: `None` if
    /// it does not answer.
    async fn supply(&self, member: (NodeId, ShardId), cargo: &Cargo<'_>) -> Option<Stage> {
        let mut lacked = self.lacked(member, cargo.pass).await?;
        if lacked.is_none() {
            let token = Delivery::Token(Box::new(cargo.commission.clone()));
            let refused = self.deliver(member, &token).await?;
            // It may have been brought before, which this member was yet to
            // learn.
            lacked = self.lacked(member, cargo.pass).await?;
            if let (None, Err(why)) = (&lacked, refused) {
                return Some(Stage::Refused(why));
            }
        }
        if lacked.as_ref().is_some_and(|parts| !parts.is_empty()) && !cargo.parts.is_empty() {
            if let Err(why) = self.send(member, cargo).await? {
                return Some(Stage::Refused(why));
            }
            lacked = self.lacked(member, cargo.pass).await?;
        }
        Some(match lacked {
            Some(parts) if parts.is_empty() => Stage::Whole,
            Some(parts) => Stage::Lacking(parts),
            None => Stage::Refused("the token is one that versions come by no more".to_owned()),
        })
    }

    /// Brings `member` the parts of `cargo`. Whether its shard took them all, or
    /// why it did not take one.
    async fn send(
        &self,
        member: (NodeId, ShardId),
        cargo: &Cargo<'_>,
    ) -> Option<Result<(), String>> {
        for part in cargo.parts {
            let part = Delivery::Part(cargo.pass, part.clone());
            if let refused @ Err(_) = self.deliver(member, &part).await? {
                return Some(refused);
            }
        }
        Some(Ok(()))
    }

    /// Has `shard`, which has all the parts, put the version of `cargo` in
    /// place by `step` once its members are ready to run it. Why it does not, if so.
    async fn place(
        &self,
        shard: ShardId,
        cargo: &Cargo<'_>,
        step: &Delivery,
    ) -> Result<Option<String>, Error> {
        let goal = Goal::Placed(cargo);
        if self.is_at(shard, goal).await? {
            return Ok(None);
        }
        match readying::readied(self.shards(), shard, cargo.body).await {
            Err(Error::Failed(why)) => return Ok(Some(why)),
            other => other?,
        }
        self.tell(shard, step, goal).await
    }

    /// Has `shard` come to `goal`, unless it is there, by telling its members
    /// `word`, one after the other. Why it does not, if so.
    async fn tell(
        &self,
        shard: ShardId,
        word: &Delivery,
        goal: Goal<'_>,
    ) -> Result<Option<String>, Error> {
        if self.is_at(shard, goal).await? {
            return Ok(None);
        }
        let members = self.shards().holders(shard).unwrap_or_default();
        let mut tally = Tally::of(&members);
        for member in members {
            let Some(taken) = self.deliver((member, shard), word).await else {
                continue;
            };
            // One that lies says so and tells no other, so the next is told
            // where nothing comes of it.
            let glances = pauses().take(GLANCES);
            if taken.is_ok() && self.comes(shard, goal, glances).await? {
                return Ok(None);
            }
            let refused = taken.err().map(Stage::Refused);
            let Some(Stage::Refused(why)) = refused.and_then(|it| tally.count(it)) else {
                continue;
            };
            // It may have been told before.
            let is_there = self.is_at(shard, goal).await?;
            return Ok((!is_there).then_some(why));
        }
        if self.comes(shard, goal, pauses()).await? {
            Ok(None)
        } else {
            Err(Error::Uncertain)
        }
    }

    /// Whether `shard` comes to `goal` by the end of `pauses`.
    async fn comes(
        &self,
        shard: ShardId,
        goal: Goal<'_>,
        pauses: impl Iterator<Item = Duration> + Send,
    ) -> Result<bool, Error> {
        for pause in pauses {
            if self.is_at(shard, goal).await? {
                return Ok(true);
            }
            self.shards().pause(pause).await;
        }
        self.is_at(shard, goal).await
    }

    /// Whether `shard` came to `goal`, as its members agree.
    async fn is_at(&self, shard: ShardId, goal: Goal<'_>) -> Result<bool, Error> {
        let app = match goal {
            Goal::Placed(cargo) => &cargo.app,
            Goal::Gone(app) => app,
        };
        match self.shards().call(shard, Call::Editions(app.clone())).await {
            Some(Reply::Editions(kept, _)) => Ok(match goal {
                Goal::Placed(cargo) => {
                    let is_tried =
                        cargo.debut == Debut::Trial && kept.tried().contains(&cargo.body);
                    kept.live() == cargo.body || is_tried
                }
                Goal::Gone(_) => false,
            }),
            Some(Reply::Refused(Abort::Uninstalled)) => Ok(matches!(goal, Goal::Gone(_))),
            Some(other) => Err(Error::of(other)),
            None => Err(Error::Uncertain),
        }
    }

    /// What of the version that comes by `pass` this member says its shard
    /// lacks: `Some(None)` when nothing comes by it.
    async fn lacked(&self, member: (NodeId, ShardId), pass: Pass) -> Option<Option<Vec<Lacked>>> {
        let asked = Publishing::Lacking(*pass.as_bytes());
        let Noted::Lacking(lacked) = self.ask(member, asked).await? else {
            return None;
        };
        Some(lacked)
    }

    /// Whether the member's shard took `delivery`, or why not.
    async fn deliver(
        &self,
        member: (NodeId, ShardId),
        delivery: &Delivery,
    ) -> Option<Result<(), String>> {
        let delivery = Publishing::Delivery(delivery.encode().ok()?);
        match self.ask(member, delivery).await? {
            Noted::Taken => Some(Ok(())),
            Noted::Refused(why) => Some(Err(why)),
            Noted::Lacking(_) | _ => None,
        }
    }

    async fn ask(&self, (node, shard): (NodeId, ShardId), asked: Publishing) -> Option<Noted> {
        let request = Request::Shard(shard, Call::Publish(asked));
        let Reply::Noted(told) = self.shards().ask_one(node, request).await? else {
            return None;
        };
        Some(told)
    }
}

#[cfg(test)]
mod tests;
