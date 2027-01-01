//! What the client does for those that carry keys through it, and that find
//! and open spaces through it.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_bft::dag::Weight;
use oleaph_bft::{Certified, Entries, Grounds, Keys, Listed, Vouchers};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::Principal;
use oleaph_meta::SpaceName;
use oleaph_meta::global::Standing;
use oleaph_meta::tenants::Naming;
use oleaph_shard::{Shard, ShardId, ShardMap, SpaceId};
use oleaph_storage::{Deadline, Prefix, SignIns, Version, Window};

use self::attending::Seats;
use self::hearing::{Known, Seeks, Takes};
use super::agree::Asks;
use super::anchor::Anchor;
use super::carry::{Carries, Lands};
use super::hand::{Budget, Hands, Usual};
use super::tenant::{At, Home, Lodges, Sight, UNALLOWED, Unresolved};
use super::{Client, Time, moment};
use crate::remote::{Call, Reply, Request};
use crate::shards::Shards as _;
use crate::shards::reach::{Missed, Reach};
use crate::signed::Signer;

pub(super) mod attending;
pub(super) mod hearing;

impl<R: Reach, T: Time> Lands for Client<R, T> {
    async fn settle(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        calls: [Call; 2],
    ) -> Option<Reply> {
        self.settle_one(committee, shard, calls).await
    }
}

impl<R: Reach, T: Time> Carries for Client<R, T> {
    fn signer(&self) -> Option<&Signer> {
        self.signs.all()
    }

    fn map(&self, space: SpaceId) -> Option<ShardMap> {
        self.known.lock().maps.get(&space).cloned()
    }

    fn vouchers_of(&self, shard: ShardId) -> Option<Vouchers> {
        Some(self.anchor(shard)?.vouchers().clone())
    }
}

impl<R: Reach, T: Time> Lodges for Client<R, T> {
    fn directory(&self) -> Option<ShardId> {
        self.directory.map(|(directory, _)| directory)
    }

    fn naming(&self) -> Naming {
        self.directory.map(|(_, naming)| naming).unwrap_or_default()
    }

    fn writer(&self) -> Option<Principal> {
        self.signs.all().map(Signer::sender)
    }

    fn believes(&self, shard: ShardId) -> bool {
        self.known.lock().anchors.contains_key(&shard)
    }

    fn kept_by(&self, shard: ShardId) -> Option<BTreeMap<NodeId, Peer>> {
        let known = self.known.lock();
        known
            .anchors
            .get(&shard)
            .map(|anchor| anchor.peers().clone())
    }

    fn believe(&self, shard: ShardId, standing: Standing) {
        self.known.lock().believe(Anchor::new(shard, standing));
    }

    async fn begun(&self, shard: ShardId, at: Option<Version>) -> Result<At, Unresolved> {
        let anchor = self.sitting(shard).await.ok_or(Unresolved::Unanchored)?;
        let committee = anchor.committee();
        if let Some(at) = at {
            return Ok((committee, at));
        }
        let now = self.version(shard, &committee).await;
        Ok((committee, now.ok_or(Unresolved::Unanswered)?))
    }

    async fn value(
        &self,
        shard: ShardId,
        (committee, at): &At,
        key: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, Unresolved> {
        match self
            .read(committee, Call::Get { at: *at, key }, shard)
            .await
        {
            Some(Reply::Value(value)) => Ok(value),
            Some(Reply::Refused(UNALLOWED)) => Err(Unresolved::Kept),
            _ => Err(Unresolved::Unanswered),
        }
    }

    async fn proven(
        &self,
        shard: ShardId,
        windows: Vec<Window>,
        shows: impl Fn(&Entries) -> bool + Send + Sync,
    ) -> Option<(Grounds, Entries)> {
        let anchor = self.sitting(shard).await?;
        let entries = |listed: &Listed| {
            let entries = listed.entries(shard, anchor.vouchers(), &windows).ok();
            entries.filter(&shows)
        };
        let members = anchor.committee();
        let asked = (windows.clone(), Deadline::ZERO);
        let listed = self.listed(shard, members, asked, |listed| entries(listed).is_some());
        let listed = listed.await?;
        let held = entries(&listed)?;
        Some((listed.into_grounds()?, held))
    }

    async fn submit(
        &self,
        shard: ShardId,
        command: Vec<u8>,
        grounds: Option<&Grounds>,
    ) -> Option<Reply> {
        let committee = self.sitting(shard).await?.committee();
        let target = self.target(shard)?;
        let signer = self.signs.all()?;
        let reply = match grounds {
            None => self.batched((signer, &committee), target, command).await,
            Some(grounds) => {
                let calls = signer.sign_grounded(&target, command, self.time.now(), grounds)?;
                self.settle(&committee, shard, calls).await
            }
        }?;
        self.provers.lock().saw(shard, &reply);
        Some(reply)
    }

    fn house(&self, name: &SpaceName, home: Home) -> Result<SpaceId, Unresolved> {
        let mut known = self.known.lock();
        if !known.anchors.contains_key(&home.shard()) {
            return Err(Unresolved::Unanchored);
        }
        let housed = known.house(name, home);
        drop(known);
        housed.ok_or(Unresolved::Unnamed)
    }

    fn keep_from(&self, own: ShardId) {
        self.known.lock().homes.keep_from(own);
    }
}

impl<R: Reach, T: Time> Asks for Client<R, T> {
    /// From the node this client runs in on, if it sits there, and else from
    /// the first on, with those that went away last.
    fn in_turn(&self, committee: &BTreeSet<NodeId>, shard: ShardId) -> Vec<(NodeId, Peer)> {
        let first = self.beside.filter(|me| committee.contains(me));
        let first = first.or_else(|| committee.first().copied());
        let now = self.time.now();
        let mut members: Vec<_> = committee
            .iter()
            .map(|id| (self.absent.away(*id, now), Some(*id) < first, *id))
            .collect();
        members.sort_unstable();
        members
            .into_iter()
            .filter_map(|(.., id)| self.keeper(shard, id))
            .collect()
    }

    fn probed(&self, members: &[(NodeId, Peer)]) -> BTreeSet<NodeId> {
        let members = members.iter().map(|(id, _)| *id);
        self.absent.probed(members, self.time.now())
    }

    async fn answer(&self, id: NodeId, peer: Peer, request: &Request) -> Result<Reply, Missed> {
        self.ask_noting(id, peer, request).await
    }

    fn missed(&self, members: &BTreeSet<NodeId>) {
        let now = self.time.now();
        for id in members {
            self.absent.missed(*id, now);
        }
    }
}

impl<R: Reach, T: Time> Seats for Client<R, T> {
    type Clock = T;

    fn clock(&self) -> &T {
        &self.time
    }

    fn neighbour(&self) -> Option<NodeId> {
        self.beside
    }

    async fn stand(&self, shard: ShardId) -> Option<Anchor> {
        self.sitting(shard).await
    }

    async fn next(&self, shard: ShardId, committee: &BTreeSet<NodeId>) -> Option<BTreeSet<NodeId>> {
        self.succeeded(shard, committee).await
    }

    async fn learns(&self, shard: ShardId, reply: &Reply) {
        self.provers.lock().saw(shard, reply);
        self.heard(reply).await;
    }

    fn floor(&self, shard: ShardId) -> Version {
        self.provers.lock().floor(shard)
    }

    fn raise(&self, shard: ShardId, at: Version) {
        self.provers.lock().reach(shard, at);
    }

    fn lodged(&self, own: ShardId) -> Option<(Shard, Home, Sight)> {
        let (home, sight) = self.housed(own)?;
        Some((self.mapped(own)?, home, sight))
    }
}

impl<R: Reach, T: Time> Seeks for Client<R, T> {
    async fn seek(&self, (space, key): (SpaceId, &[u8]), known: Known) -> Option<ShardId> {
        let located = self.locate(space, key).filter(|_| known == Known::Well);
        if let Some(located) = located {
            return Some(located);
        }
        self.traced(space).await?;
        self.locate(space, key)
    }
}

impl<R: Reach, T: Time> Takes for Client<R, T> {
    fn sign_ins(&self, space: SpaceId) -> SignIns {
        let known = self.known.lock();
        known.sign_ins.get(&space).cloned().unwrap_or_default()
    }

    fn lodging_of(&self, space: SpaceId) -> Option<(ShardId, Prefix)> {
        let (shard, tenant) = self.home(space)?;
        Some((shard, tenant.prefix()))
    }

    fn shards_of(&self, space: SpaceId) -> Vec<ShardId> {
        let known = self.known.lock();
        let map = known.maps.get(&space).cloned();
        drop(known);
        map.map_or_else(Vec::new, |map| map.iter().map(Shard::id).collect())
    }

    async fn agreed(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let committee = self.sitting(shard).await?.committee();
        self.read(&committee, call, shard).await
    }

    async fn proven_since(
        &self,
        shard: ShardId,
        leaf: Vec<u8>,
        (certified, since): (&Certified, Deadline),
    ) -> Option<Vec<u8>> {
        let vouched = self.vouched(shard, certified, Weight::Quorum).await?;
        if vouched.time() < moment(since) {
            return None;
        }
        let Ok(Keys::Read(held)) = vouched.newest(&BTreeSet::from([leaf])) else {
            return None;
        };
        held.into_iter().next().map(|(_, value)| value)
    }
}

impl<R: Reach, T: Time> Hands for Client<R, T> {
    fn by_turn(
        &self,
        shard: ShardId,
        committee: &BTreeSet<NodeId>,
        turn: usize,
    ) -> Vec<(NodeId, Peer)> {
        self.absent
            .by_turn(committee, turn, self.time.now())
            .filter_map(|id| self.keeper(shard, id))
            .collect()
    }

    async fn hears(&self, id: NodeId, peer: Peer, request: &Request) -> Result<Reply, Missed> {
        let answer = match self.ask_once(id, peer, request).await {
            Ok(Reply::NoReplica) => Err(Missed::Unanswered),
            answer => answer,
        };
        self.note(id, &answer);
        answer
    }

    async fn takes(
        &self,
        shard: ShardId,
        (id, peer): (NodeId, Peer),
        request: &Request,
    ) -> Option<Reply> {
        self.absent.missed(id, self.time.now());
        let reply = self.ask(shard, id, &peer, request).await.ok()?;
        if !matches!(reply, Reply::Discarded(_)) {
            self.absent.answered(id);
        }
        Some(reply)
    }

    fn budget(&self) -> &Budget {
        &self.hands
    }

    fn away(&self, id: NodeId) -> bool {
        self.absent.away(id, self.time.now())
    }

    fn usual(&self) -> &Usual {
        &self.usual
    }

    fn passed_by(&self, members: &BTreeSet<NodeId>) {
        let now = self.time.now();
        for id in members {
            self.absent.passed_by(*id, now);
        }
    }
}
