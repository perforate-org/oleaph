//! The client as the shards that what runs on them reads and writes.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_meta::keepers::Layouts;
use oleaph_meta::{Assurance, Space};
use oleaph_shard::{Shard, ShardId, SpaceId};
#[cfg(feature = "bft")]
use oleaph_storage::Version;
use oleaph_storage::{
    Abort, Allowance, AppName, Deadline, Editions, Outcome, Pauses, Searchable, Settling, TxnId,
};

use super::Client;
#[cfg(feature = "bft")]
use super::attending;
#[cfg(feature = "bft")]
use super::hearing;
#[cfg(feature = "bft")]
use super::tenant::Home;
#[cfg(feature = "bft")]
use crate::proved;
use crate::remote::{Call, JUDGE_PATIENCE, Judging, Live, Placed, Reply, Request};
use crate::shards::reach::Reach;
use crate::shards::time::Time;
use crate::shards::untold::Untold;
use crate::shards::voices::{Attended, Trusting, Voice};
use crate::shards::{Ended, Shards, Witnesses};
#[cfg(feature = "bft")]
use crate::signed::moment;
#[cfg(feature = "bft")]
use oleaph_bft::dag::Weight;

impl<R: Reach, T: Time> Shards for Client<R, T> {
    #[cfg(feature = "bft")]
    fn known_as(&self, shard: ShardId) -> ShardId {
        self.housed(shard).map_or(shard, |(home, _)| home.shard())
    }

    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        let known = self.known.lock();
        Some(known.maps.get(&space)?.locate(key).id())
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        let known = self.known.lock();
        Some(known.maps.get(&space)?.locate(key).clone())
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        let known = self.known.lock();
        known
            .spaces
            .values()
            .find(|named| named.id() == space)
            .map(Space::assurance)
    }

    async fn refresh(&self) -> Vec<Shard> {
        let _learned: bool = self.learn().await;
        self.shards()
    }

    async fn refresh_of(&self, space: SpaceId) -> Option<Vec<Shard>> {
        #[cfg(feature = "bft")]
        let found = self.found_again(space).await;
        #[cfg(not(feature = "bft"))]
        let found = false;
        // The nodes tell nothing of a Byzantine fault tolerant space, whose
        // shards the global meta shard maps, if this client finds in one.
        #[cfg(feature = "bft")]
        if !found && self.global.is_some() && self.name_of(space).is_some() {
            return None;
        }
        if !found {
            let _learned: bool = self.learn().await;
        }
        let map = self.known.lock().maps.get(&space).cloned();
        map.map(|map| map.iter().cloned().collect())
    }

    /// A reply that the shard does not hold the key makes the client
    /// learn the shards afresh. A read of a Byzantine fault tolerant shard
    /// is the reply its committee agrees on, and a write to one is told
    /// once it settled or expired. One whose committee nothing but a region
    /// meta tells of is not asked.
    ///
    /// One that reads or writes what a transaction of this client changed
    /// waits until the shard is told that it committed.
    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        self.untold
            .told(|on, changed| on == shard && changed.meets_any(&call))
            .await;
        #[cfg(feature = "bft")]
        if let Some(word) = hearing::shown(&call).cloned() {
            let again = || self.call_routed(shard, call.clone());
            let is_unheard: fn(&Reply) -> bool = hearing::is_unheard;
            let came = (again().await, is_unheard);
            let at = self.known_as(shard);
            return Box::pin(hearing::heard(self, (at, &word), came, again)).await;
        }
        self.call_routed(shard, call).await
    }

    /// Of a Byzantine fault tolerant shard, as many members as must agree find
    /// the same, and watch it.
    async fn attend(&self, shard: ShardId, live: Live, trusting: Trusting<'_>) -> Option<Attended> {
        #[cfg(feature = "bft")]
        if self.committee(shard).is_some() || self.housed(shard).is_some() {
            let call = Call::Live(Box::new(live.clone()));
            let attend = || attending::attend(self, (shard, live.clone()), trusting);
            let came = Box::pin(attend()).await;
            let Some(word) = hearing::shown(&call) else {
                return came;
            };
            let is_unheard: fn(&Attended) -> bool =
                |told| matches!(told, Attended::Unwatched(reply) if hearing::is_unheard(reply));
            let at = self.known_as(shard);
            let heard = hearing::heard(self, (at, word), (came, is_unheard), attend);
            return Box::pin(heard).await;
        }
        if !matches!(trusting, Trusting::Shard(_)) {
            return None;
        }
        let reply = self.call(shard, Call::Live(Box::new(live))).await?;
        Some(Attended::of(Voice::Leader, reply))
    }

    fn now(&self) -> Deadline {
        self.time.now()
    }

    async fn pause(&self, length: Duration) {
        self.time.pause(length).await;
    }

    fn untold(&self) -> Option<&Untold> {
        Some(&self.untold)
    }

    fn settling(&self, refused: Option<(Settling, &Abort)>) -> Settling {
        self.meets.settling(self.now(), refused)
    }

    fn next_txn(&self) -> TxnId {
        let low = self.txns.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let high = u128::from(self.origin).checked_shl(u64::BITS).unwrap_or(0);
        // The low half of `high` is zero, so the sum is exact.
        TxnId::new(high.saturating_add(u128::from(low)))
    }

    /// The shard's replicas, as the registry the client learned last
    /// places them, when its space takes writes on the fast path.
    fn fast(&self, shard: ShardId) -> Option<Witnesses> {
        // A committee's shard takes no write on the fast path, whatever a
        // region meta says of it.
        #[cfg(feature = "bft")]
        if self.committee(shard).is_some() {
            return None;
        }
        let replicas = self.known.lock().fast.get(&shard)?.clone();
        Some(self.fasts.next(replicas))
    }

    /// Nothing, unless the replica shows that its committee attested its
    /// state lately: one cut off from the others would tell of an old state
    /// as the newest. Nor when this client saw a later version since.
    #[cfg(feature = "bft")]
    async fn applied(&self, shard: ShardId) -> Option<(Shard, Version)> {
        let (own, home) = (shard, self.known.lock().homes.of(shard));
        let shard = home.map_or(shard, Home::shard);
        let (id, peer) = self.keeper(shard, self.beside?)?;
        // What it showed for one read stands for those that follow, for as
        // long as it would do for them.
        if !self.keeps_up(shard) {
            let attested = Request::Shard(shard, Call::Certified(Box::new(Call::Begin)));
            let reply = self.ask_member(id, peer.clone(), &attested).await?;
            let certified = proved::shown(reply)?;
            let vouched = self.vouched(shard, &certified, Weight::OneHonest).await?;
            if !proved::is_fresh(&vouched, moment(self.time.now())) {
                return None;
            }
            if let Some(anchor) = self.known.lock().anchors.get_mut(&shard) {
                anchor.showed(vouched.time());
            }
        }
        let begin = Request::Shard(shard, Call::Begin);
        let newest = self.ask_member(id, peer, &begin).await?;
        let Reply::Begun { shard: held, at } = newest else {
            return None;
        };
        if at < self.provers.lock().floor(shard) {
            return None;
        }
        let held = match home {
            Some(_) => self.mapped(own)?,
            None => held,
        };
        Some((held, at))
    }

    fn finished(&self, write: &Witnesses, end: Ended) {
        self.fasts.finished(write, end);
    }

    fn holders(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        #[cfg(feature = "bft")]
        {
            let home = self.known.lock().homes.of(shard);
            if let Some(committee) = self.committee(home.map_or(shard, Home::shard)) {
                return Some(committee);
            }
        }
        self.known.lock().placed.get(&shard).cloned()
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        #[cfg(feature = "bft")]
        if let Request::Shard(shard, call) = &request
            && let Some((home, _)) = self.housed(*shard)
        {
            let (id, peer) = self.keeper(home.shard(), node)?;
            let asked = Request::Shard(home.shard(), home.ask(call.clone())?);
            let reply = self.ask_member(id, peer, &asked).await?;
            return Some(home.tell(reply));
        }
        let (id, peer) = match &request {
            Request::Shard(shard, _) => self.keeper(*shard, node)?,
            Request::Map | Request::Judge(_) | Request::Share(..) => self.reached(node)?,
        };
        self.ask_member(id, peer, &request).await
    }

    fn layouts(&self) -> Arc<Layouts> {
        Arc::clone(&self.known.lock().layouts)
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        self.known.lock().everyone().into_keys().collect()
    }

    fn inside(&self) -> Option<NodeId> {
        self.beside
    }

    async fn alone(&self, shard: ShardId, query: &Call) -> Option<Reply> {
        let query = Request::Shard(shard, query.clone());
        let reply = self.ask_one(self.beside?, query).await;
        // Where the space moved away from, its new shard has to say.
        let barred = |outcome: &_| matches!(outcome, Outcome::Aborted(Abort::Barred(_)));
        reply.filter(|reply| matches!(reply, Reply::Applied(outcome) if !barred(outcome)))
    }

    fn installed(&self, space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        let known = self.known.lock();
        let installed = known
            .apps
            .get(&space)
            .and_then(|(apps, allowance)| Some((apps.get(app)?.clone(), *allowance)));
        drop(known);
        installed
    }

    fn paused(&self, space: SpaceId, app: &AppName) -> Pauses {
        let pauses = self.known.lock().pauses.get(&(space, app.clone())).cloned();
        pauses.unwrap_or_default()
    }

    fn searchable(&self, space: SpaceId) -> Option<Searchable> {
        let known = self.known.lock();
        let declared = known.searchable.get(&space).copied();
        let mapped = known.maps.contains_key(&space);
        drop(known);
        // Every space this client knows is not searchable unless declared.
        declared.or_else(|| mapped.then_some(Searchable::Not))
    }

    /// Asks the judges in turn, from one after the last a search asked, so
    /// that searches share them out.
    async fn judge(&self, judging: &Judging) -> Option<Vec<Placed>> {
        let judges = self.known.lock().judges.clone();
        let turn = usize::try_from(self.judged.fetch_add(1, Ordering::Relaxed)).unwrap_or(0);
        let start = turn.checked_rem(judges.len()).unwrap_or(0);
        let request = Request::Judge(judging.clone());
        for id in judges.iter().cycle().skip(start).take(judges.len()) {
            let Some((id, peer)) = self.reached(*id) else {
                continue;
            };
            let answer = self
                .time
                .within(JUDGE_PATIENCE, self.reach.reach(id, &peer, &request))
                .await;
            if let Some(Ok(Reply::Judged(placed))) = answer {
                return Some(placed);
            }
        }
        None
    }
}
