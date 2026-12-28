//! What the client does for those that carry keys through it, and that find
//! and open spaces through it.

use std::collections::BTreeSet;

use oleaph_bft::{Grounds, Listed, Vouchers};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::Principal;
use oleaph_meta::SpaceName;
use oleaph_meta::global::Standing;
use oleaph_shard::{ShardId, ShardMap, SpaceId};
use oleaph_storage::{Deadline, Version, Window};

use super::agree::Asks;
use super::anchor::Anchor;
use super::carry::{Carries, Lands};
use super::hand::{Budget, Hands, Usual};
use super::tenant::{At, Home, Lodges, UNALLOWED, Unresolved};
use super::{Client, Missed, Time};
use crate::remote::{Call, Reply, Request};
use crate::shards::reach::Reach;
use crate::signed::Signer;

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
        self.directory
    }

    fn writer(&self) -> Option<Principal> {
        self.signs.all().map(Signer::sender)
    }

    fn believes(&self, shard: ShardId) -> bool {
        self.known.lock().anchors.contains_key(&shard)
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

    async fn proof(&self, shard: ShardId, window: Window) -> Option<Grounds> {
        let anchor = self.sitting(shard).await?;
        let windows = [window];
        let shows = |listed: &Listed| {
            let entries = listed.entries(shard, anchor.vouchers(), &windows);
            entries.is_ok_and(|entries| !entries.is_empty())
        };
        let members = anchor.committee();
        let listed = self.listed(shard, members, (windows.to_vec(), Deadline::ZERO), shows);
        listed.await?.into_grounds()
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
