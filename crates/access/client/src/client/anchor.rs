//! Whom a client believes about a Byzantine fault tolerant shard, and how
//! it follows the shard's committee on as it changes.
//!
//! A client starts from an anchor someone it trusts gave it: a shard's
//! charter, which names the first committee, the domain it signs in, and
//! where its members listen; or the global meta shard, whose committee
//! proves where another shard stands. From there it follows how each of
//! the shard's epochs succeeded the one before, each succession signed by
//! the committee before it, so a member can withhold successions but not
//! forge one. What a region meta says of the shard, no committee signed:
//! the client takes neither members, keys nor addresses from it.
//!
//! The members may withhold that their epoch ended, and the keys of a
//! committee that ended come into other hands with time. So a client
//! takes the word of `f + 1` members for the shard's state only while a
//! quorum of them said lately that they sit in the epoch still
//! ([`CHECKED_FOR`]): none of the honest says so once the epoch ended
//! (`specs/tenure/tenure.qnt`).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use futures_util::StreamExt as _;
use futures_util::lock::Mutex as Turns;
use futures_util::stream::FuturesUnordered;
use oleaph_bft::{
    CHECKED_FOR, DRIFT, LIFETIME, LINGER, Onward, Presence, Succession, Time, Vouchers,
};
use oleaph_consensus::{NodeId, Peer};
use oleaph_meta::global::Standing;
use oleaph_shard::ShardId;
use parking_lot::Mutex;

use crate::proved::FRESHNESS;
use crate::remote::{Call, Reply, Request};
use crate::signed::STATUS_PAUSE;

// Until then a client signs its writes for that committee, so the shard must
// take one for it until the last of them expired.
const _: () = assert!(
    LINGER.as_secs() > CHECKED_FOR.as_secs() + LIFETIME.as_secs() + DRIFT.as_secs(),
    "a shard forgets a committee that a client may still sign for"
);

/// Where a shard stands, as far as a client followed its epochs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Anchor {
    shard: ShardId,
    standing: Standing,
    /// When a quorum of the committee last said that it sits in the epoch.
    checked: Option<Time>,
    /// The date of the latest state that the node beside the client showed
    /// the committee attests.
    beside: Option<Time>,
}

impl Anchor {
    /// `shard`, which stands as `standing` says, as far as anyone told.
    pub(super) const fn new(shard: ShardId, standing: Standing) -> Self {
        Self {
            shard,
            standing,
            checked: None,
            beside: None,
        }
    }

    /// The same, if a quorum of its committee said that it sits in the
    /// epoch no longer than [`CHECKED_FOR`] before `now`.
    pub(super) fn checked(self, now: Time) -> Option<Self> {
        let until = self.checked?.after(CHECKED_FOR);
        (until >= now).then_some(self)
    }

    /// This, once the members `seated` said at `now` that they sit in the
    /// epoch: it counts if they are enough.
    fn told_by(mut self, seated: &BTreeSet<NodeId>, now: Time) -> Self {
        if seated.len() >= self.enough() {
            self.checked = Some(now);
        }
        self
    }

    /// Notes that the node beside the client showed that the committee
    /// attests a state of `time`.
    pub(super) fn showed(&mut self, time: Time) {
        self.beside = self.beside.max(Some(time));
    }

    /// Whether the node beside the client is known at `now` to keep up with
    /// a committee that sits: it showed that one attests a state as fresh as
    /// it would have to show now. What it applied since is newer still.
    pub(super) fn keeps_up(&self, now: Time) -> bool {
        let lately = |time: Option<Time>, within| time.is_some_and(|at| at.after(within) >= now);
        lately(self.checked, CHECKED_FOR) && lately(self.beside, FRESHNESS)
    }

    /// This, or, where `known` is of the same epoch of the same shard, with
    /// what a quorum said of that the later.
    pub(super) fn knowing(mut self, known: &Self) -> Self {
        if self.vouchers() == known.vouchers() {
            self.checked = self.checked.max(known.checked);
            self.beside = self.beside.max(known.beside);
        }
        self
    }

    /// The shard.
    pub(super) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Where the shard stands.
    pub(super) const fn standing(&self) -> &Standing {
        &self.standing
    }

    /// Who vouches for the shard's state.
    pub(super) const fn vouchers(&self) -> &Vouchers {
        self.standing.vouchers()
    }

    /// The members of the committee it followed to.
    pub(super) fn committee(&self) -> BTreeSet<NodeId> {
        self.vouchers().committee().members().collect()
    }

    /// Where each member of that committee listens.
    pub(super) const fn peers(&self) -> &BTreeMap<NodeId, Peer> {
        self.standing.peers()
    }

    /// Where `id`, a member of that committee, listens.
    pub(super) fn peer(&self, id: NodeId) -> Option<&Peer> {
        self.peers().get(&id)
    }

    /// Whether it followed the shard further than `other` did.
    pub(super) fn past(&self, other: &Self) -> bool {
        self.standing.epoch() > other.standing.epoch()
    }

    /// How many members of the committee it takes to say that it sits
    /// still: a quorum, as that many end its epoch.
    const fn enough(&self) -> usize {
        self.vouchers().committee().quorum()
    }

    /// The first member of the committee that `asked` does not hold.
    fn unasked(&self, asked: &BTreeSet<NodeId>) -> Option<NodeId> {
        self.vouchers()
            .committee()
            .members()
            .find(|id| !asked.contains(id))
    }

    /// What to ask a member for the successions after the epoch it
    /// followed to.
    const fn successions(&self) -> Request {
        let epoch = self.standing.epoch();
        Request::Shard(self.shard, Call::Successions(epoch.get()))
    }

    /// The same, after `successions`, if each follows from the committee
    /// before it.
    fn after(&self, successions: &[Succession]) -> Option<Self> {
        let vouchers = Succession::chain(self.vouchers(), successions).ok()?;
        let Some(last) = successions.last() else {
            return Some(self.clone());
        };
        let standing = Standing::new(vouchers, last.peers().collect());
        Some(Self::new(self.shard, standing))
    }

    /// Whether `member` of its committee said by `word`, lately at `now`,
    /// that it sits in the epoch.
    fn seats(&self, member: NodeId, word: &Presence, now: Time) -> bool {
        word.is_within(FRESHNESS, now) && word.verify(member, self.vouchers()).is_ok()
    }
}

/// Following a shard through the successions its members give, each new
/// committee's once the one before handed on, until a quorum of the newest
/// committee said that it sits in its epoch. A member that does not
/// answer, or whose successions do not follow, is passed over.
#[derive(Debug)]
pub(super) struct Following {
    anchor: Anchor,
    /// When it began: what a member says of its epoch counts from then on
    /// only.
    now: Time,
    /// The members asked since the last new epoch.
    asked: BTreeSet<NodeId>,
    /// Those of them that said they sit in it.
    seated: BTreeSet<NodeId>,
}

/// Where an answer led a [`Following`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Led {
    /// Nowhere new: the answers to come count.
    Nowhere,
    /// To a later epoch: the answers to come are about one that ended.
    On,
}

impl Following {
    /// Following on from `anchor` at `now`.
    pub(super) const fn from(anchor: Anchor, now: Time) -> Self {
        Self {
            anchor,
            now,
            asked: BTreeSet::new(),
            seated: BTreeSet::new(),
        }
    }

    /// Follows on until a quorum of the newest committee said that it sits
    /// in its epoch, or no member is left to ask: `ask` asks a member, and
    /// `time` tells how long to wait for one. Where it led.
    pub(super) async fn through<T: super::Time, A>(
        mut self,
        time: &T,
        ask: impl Fn((NodeId, Peer, Request)) -> A,
    ) -> Anchor
    where
        A: Future<Output = (NodeId, Option<Reply>)> + Send,
    {
        let mut asked = FuturesUnordered::new();
        // Those asked that may answer soon: one that went away would keep
        // the caller waiting, so others are asked beside it.
        let mut awaited: usize = 0;
        while !self.is_settled() {
            while let Some(member) = self.next(awaited) {
                asked.push(ask(member));
                awaited = awaited.saturating_add(1);
            }
            let Some(heard) = time.within(STATUS_PAUSE, asked.next()).await else {
                awaited = 0;
                continue;
            };
            let Some((id, reply)) = heard else {
                break;
            };
            awaited = awaited.saturating_sub(1);
            if self.take(id, reply) == Led::On {
                asked = FuturesUnordered::new();
                awaited = 0;
            }
        }
        self.into_anchor()
    }

    /// The member to ask next, where it listens, and what to ask it, while
    /// `waiting` were asked and may answer soon; or none if they are
    /// enough once they answer, or every member was asked.
    fn next(&mut self, waiting: usize) -> Option<(NodeId, Peer, Request)> {
        if self.seated.len().saturating_add(waiting) >= self.anchor.enough() {
            return None;
        }
        let id = self.anchor.unasked(&self.asked)?;
        let _first = self.asked.insert(id);
        Some((id, self.anchor.peer(id)?.clone(), self.anchor.successions()))
    }

    /// Takes the `reply` of `id`, a member asked, if it answered.
    fn take(&mut self, id: NodeId, reply: Option<Reply>) -> Led {
        let Some(Reply::Successions(bytes)) = reply else {
            return Led::Nowhere;
        };
        let Ok(onward) = Onward::decode(&bytes) else {
            return Led::Nowhere;
        };
        let Some(followed) = self.anchor.after(onward.successions()) else {
            return Led::Nowhere;
        };
        let led = if followed.past(&self.anchor) {
            *self = Self::from(followed, self.now);
            Led::On
        } else {
            Led::Nowhere
        };
        let word = onward.presence();
        if word.is_some_and(|word| self.anchor.seats(id, word, self.now)) {
            let _asked = self.asked.insert(id);
            let _seated = self.seated.insert(id);
        }
        led
    }

    /// Whether a quorum of the newest committee said that it sits in its
    /// epoch: there is nothing more to ask.
    fn is_settled(&self) -> bool {
        self.seated.len() >= self.anchor.enough()
    }

    /// Where it led.
    fn into_anchor(self) -> Anchor {
        self.anchor.told_by(&self.seated, self.now)
    }
}

/// Whose turn it is to check that a shard's committee sits still: the calls
/// that need it wait for the one that asks.
#[derive(Debug, Default)]
pub(super) struct Checks(Mutex<BTreeMap<ShardId, Arc<Turns<()>>>>);

impl Checks {
    /// The turn to check `shard`'s committee.
    pub(super) fn of(&self, shard: ShardId) -> Arc<Turns<()>> {
        Arc::clone(self.0.lock().entry(shard).or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::future::Future;
    use std::io;
    use std::net::SocketAddr;
    use std::time::Duration;

    use futures_util::FutureExt as _;

    use oleaph_bft::{
        Change, Committee, Consented, Division, Domain, Epoch, Milestone, Onward, Presence,
        Reshaping, Signatures, Succession, Vouchers,
    };
    use oleaph_codec::put_bytes;
    use oleaph_consensus::{NodeId, Peer};

    use oleaph_crypto::{Algorithm, Principal, ResistantKey, SigningKey};
    use oleaph_meta::global::{Finding, Found, Region, Standing, Step};
    use oleaph_meta::{Assurance, Registry, Space, SpaceName};
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{Deadline, Version};
    use parking_lot::Mutex;

    use super::{Anchor, CHECKED_FOR, Checks, Following, Led};
    use crate::client::tests::placed;
    use crate::proved::FRESHNESS;
    use crate::remote::{Call, Reply, Request};
    use crate::shards::reach::Reach;
    use crate::{Client, Occupants, Shards as _, Time};

    /// The global meta shard of the tests.
    const GLOBAL: ShardId = ShardId::new(80);

    fn key(node: u64) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [u8::try_from(node).unwrap(); 32])
    }

    /// `members` in `epoch`, each on its own port of the loopback address.
    fn change(epoch: u64, members: &[u64]) -> Change {
        let keys = members
            .iter()
            .map(|node| (NodeId::new(*node), key(*node).verifying_key()))
            .collect();
        let peers = members
            .iter()
            .map(|node| {
                let port = u16::try_from(*node).unwrap().checked_add(7000).unwrap();
                let addr = SocketAddr::from(([127, 0, 0, 1], port));
                (
                    NodeId::new(*node),
                    Peer::new(addr, ResistantKey::new(key(*node).verifying_key()).unwrap()),
                )
            })
            .collect();
        Change::new(Epoch::new(epoch), Committee::new(keys).unwrap(), peers).unwrap()
    }

    /// How `to` succeeds the epoch before, which `signers` closed with it
    /// in `domain`.
    fn succession(domain: Domain, to: Change, signers: &[u64]) -> Succession {
        let keys: Vec<_> = signers.iter().map(|node| key(*node)).collect();
        let signers = signers.iter().map(|node| NodeId::new(*node)).zip(&keys);
        Succession::sign(to, Milestone::NONE, domain, signers)
    }

    /// A shard of nodes 11 to 14, and the one that split off it.
    const SPLIT: ShardId = ShardId::new(90);
    const RIGHT: ShardId = ShardId::new(91);

    /// More questions than any of these tests has a client ask: one that asks
    /// more goes round in a circle, and would hang as the clock stands still.
    const ENOUGH: usize = 200;

    /// The members of the global meta shard: each answers from one
    /// registry, without proofs, tells the successions it knows, and says
    /// that it sits in the newest epoch any of them tells of. Those of
    /// [`SPLIT`] and [`RIGHT`] say that they sit in the first.
    #[derive(Debug, Default)]
    struct Members {
        registry: BTreeMap<Vec<u8>, Vec<u8>>,
        successions: BTreeMap<NodeId, Vec<Succession>>,
        /// What each tells of the splits its committee endorsed.
        reshaped: BTreeMap<NodeId, Vec<u8>>,
        down: BTreeSet<NodeId>,
        /// Those that say nothing of the epoch they sit in.
        coy: BTreeSet<NodeId>,
        /// What a region meta answers when asked where the shards are.
        map: Option<Registry>,
        asked: Mutex<Vec<NodeId>>,
        /// The shard of each message brought to one of them.
        delivered: Mutex<Vec<ShardId>>,
    }

    impl Reach for Members {
        async fn reach(&self, node: NodeId, _peer: &Peer, request: &Request) -> io::Result<Reply> {
            let asked = {
                let mut asked = self.asked.lock();
                asked.push(node);
                asked.len()
            };
            assert!(asked <= ENOUGH, "asked round and round");
            if self.down.contains(&node) {
                return Err(io::Error::other("down"));
            }
            if let (Request::Map, Some(registry)) = (request, &self.map) {
                return Ok(Reply::Map {
                    registry: Box::new(registry.clone()),
                    peers: BTreeMap::new(),
                });
            }
            if let Request::Shard(shard, Call::Deliver(..)) = request {
                self.delivered.lock().push(*shard);
            }
            if let Request::Shard(shard @ (SPLIT | RIGHT), Call::Successions(_)) = request {
                let domain = Vouchers::first(*shard, &change(0, &[11, 12, 13, 14])).domain();
                return Ok(sits(node.get(), domain, NOW));
            }
            let Request::Shard(GLOBAL, call) = request else {
                return Ok(Reply::NoReplica);
            };
            Ok(match call {
                Call::Begin => Reply::Begun {
                    shard: Shard::first(),
                    at: Version::new(4),
                },
                Call::Get { key, .. } => Reply::Value(self.registry.get(key).cloned()),
                Call::Successions(epoch) => self.successions(node, *epoch)?,
                Call::Reshaped => self
                    .reshaped
                    .get(&node)
                    .map_or(Reply::Uncertified, |told| Reply::Reshaped(told.clone())),
                Call::Scan { .. }
                | Call::Latest(..)
                | Call::Stored(_)
                | Call::LatestRange(_)
                | Call::LatestRanking(_)
                | Call::LatestIndexing(_)
                | Call::LatestSlice(..)
                | Call::LatestGraph(_)
                | Call::AsOf(_)
                | Call::Moving(_)
                | Call::History(_)
                | Call::Fate(_)
                | Call::Locked(_)
                | Call::Search(_)
                | Call::Words(_)
                | Call::Route(_)
                | Call::Procedures
                | Call::Query(_)
                | Call::Face(_)
                | Call::Editions(_)
                | Call::Rollout(_)
                | Call::Live(_)
                | Call::Readiness(_)
                | Call::Parting(_)
                | Call::Publish(_)
                | Call::Hearing(_)
                | Call::Within(..)
                | Call::Run(_)
                | Call::Rehearse(_)
                | Call::Share(_)
                | Call::Hold(_)
                | Call::Await { .. }
                | Call::Propose(_)
                | Call::Submit(_)
                | Call::Status { .. }
                | Call::Watch { .. }
                | Call::Certified(_)
                | Call::Txn(..)
                | Call::Deliver(..)
                | Call::Grounded(..)
                | Call::Listed(..)
                | Call::Mails(_)
                | Call::Parcel { .. }
                | Call::Digests(_)
                | Call::Accept { .. }
                | Call::Witness { .. } => Reply::Uncertified,
            })
        }
    }

    impl Members {
        /// What `node` tells of the successions after `epoch`.
        fn successions(&self, node: NodeId, epoch: u64) -> io::Result<Reply> {
            let known = self.successions.get(&node).into_iter().flatten();
            let known = known.filter(|succession| succession.epoch().get() > epoch);
            let says = !self.coy.contains(&node);
            let word = says.then(|| Presence::sign(&key(node.get()), self.newest(), NOW));
            let onward = Onward::new(known.cloned().collect(), word);
            Ok(Reply::Successions(onward.encode()?))
        }

        /// The domain of the newest epoch any member tells of.
        fn newest(&self) -> Domain {
            let first = charter();
            let told = self.successions.values();
            let led = told.filter_map(|chain| Succession::chain(first.vouchers(), chain).ok());
            let newest = led.max_by_key(Vouchers::epoch);
            newest.map_or_else(|| first.vouchers().domain(), |vouchers| vouchers.domain())
        }
    }

    /// When the members say where they sit, by their clocks and the
    /// client's.
    const NOW: oleaph_bft::Time = oleaph_bft::Time::new(10_000);

    /// A clock that never waits.
    #[derive(Debug)]
    struct Now;

    impl Time for Now {
        fn now(&self) -> Deadline {
            Deadline::from_millis(10)
        }

        async fn pause(&self, _length: Duration) {}

        async fn within<F>(&self, _limit: Duration, future: F) -> Option<F::Output>
        where
            F: Future + Send,
            F::Output: Send,
        {
            Some(future.await)
        }
    }

    /// A registry in which the crash fault tolerant space `logs`, 4,
    /// is `operator`'s, whose region meta is nowhere yet.
    fn registry(operator: Principal) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let finding = Finding::new(name("logs"));
        let id = 4_u32.to_le_bytes().to_vec();
        let Ok(Step::Read(holder)) = finding.clone().read(Some(&id)) else {
            panic!("the holder next")
        };
        let mut runs = vec![0];
        put_bytes(&mut runs, operator.as_bytes()).unwrap();
        BTreeMap::from([(finding.key(), id), (holder.key(), runs)])
    }

    fn name(text: &str) -> SpaceName {
        text.parse().unwrap()
    }

    /// Where the shard stands by its charter: with nodes 1 to 4.
    fn charter() -> Standing {
        let first = change(0, &[1, 2, 3, 4]);
        let peers = first.peers().clone();
        Standing::new(Vouchers::first(GLOBAL, &first), peers)
    }

    fn client(members: Members) -> Client<Members, Now> {
        Client::new(members, Now, BTreeMap::new(), 7).finding(GLOBAL, charter())
    }

    /// What `client` finds of `text`.
    fn found(client: &Client<Members, Now>, text: &str) -> Found {
        match client.find(&name(text)).now_or_never() {
            Some(Some(found)) => found,
            other => panic!("found nothing: {other:?}"),
        }
    }

    #[test]
    fn a_client_finds_by_name_after_following_the_committee_on() {
        let operator = Principal::of(&key(9).verifying_key());
        let first = Vouchers::first(GLOBAL, &change(0, &[1, 2, 3, 4]));
        let next = succession(first.domain(), change(1, &[1, 2, 3, 5]), &[1, 2, 3]);
        let forged = succession(first.domain(), change(1, &[6, 7, 8, 9]), &[6, 7, 8]);
        let members = Members {
            registry: registry(operator),
            successions: BTreeMap::from([
                (NodeId::new(1), vec![forged]),
                (NodeId::new(3), vec![next.clone()]),
            ]),
            down: BTreeSet::from([NodeId::new(2)]),
            ..Members::default()
        };
        let client = client(members);
        assert_eq!(
            found(&client, "logs"),
            Found::Region {
                space: SpaceId::new(4),
                operator,
                region: None,
            },
            "a crash fault tolerant space"
        );
        let global = client.anchor(GLOBAL).unwrap();
        assert_eq!(
            (global.standing().epoch(), global.vouchers().clone()),
            (Epoch::new(1), next.follow(&first).unwrap()),
            "the committee a forger, one down and an honest member led to"
        );
        assert!(
            global.peer(NodeId::new(5)).is_some(),
            "where the new member listens"
        );
        assert_eq!(found(&client, "nowhere"), Found::Unnamed, "no name");
    }

    #[test]
    fn a_client_learns_how_a_shard_went_on_from_a_member_whose_word_checks() {
        let committee = [1, 2, 3, 4];
        let first = Vouchers::first(GLOBAL, &change(0, &committee));
        let standing = Standing::new(first.clone(), change(0, &committee).peers().clone());
        let next = succession(first.domain(), change(1, &[1, 2, 3, 5]), &[1, 2, 3]);
        let forged = succession(first.domain(), change(1, &[6, 7, 8, 9]), &[6, 7, 8]);
        let told = |successions: BTreeMap<NodeId, Vec<Succession>>| {
            let members = Members {
                successions,
                down: BTreeSet::from([NodeId::new(2)]),
                ..Members::default()
            };
            client(members)
                .successions(GLOBAL, standing.vouchers(), standing.peers())
                .now_or_never()
                .unwrap()
        };
        assert_eq!(
            told(BTreeMap::from([
                (NodeId::new(1), vec![forged.clone()]),
                (NodeId::new(3), vec![next.clone()]),
            ])),
            vec![next],
            "past a forger and one down"
        );
        assert_eq!(
            told(BTreeMap::from([(NodeId::new(1), vec![forged])])),
            Vec::new(),
            "none that checks"
        );
    }

    #[test]
    fn a_client_learns_of_a_split_from_a_member_whose_word_checks() {
        let committee = [1, 2, 3, 4];
        let first = Vouchers::first(GLOBAL, &change(0, &committee));
        let standing = Standing::new(first.clone(), change(0, &committee).peers().clone());
        let division = Division::new(
            GLOBAL,
            oleaph_shard::Epoch::ZERO,
            "m",
            change(1, &committee).committee().clone(),
        );
        let division = Reshaping::Split(division);
        let signed = |signers: &[u64]| {
            let statement = division.statement(first.domain());
            Signatures::new(
                signers
                    .iter()
                    .map(|node| (NodeId::new(*node), key(*node).sign(&statement))),
            )
        };
        let told = |signatures: &Signatures| {
            let mut bytes = 1_u32.to_le_bytes().to_vec();
            let consented = Consented::new(division.clone(), signatures.clone());
            consented.encode(&mut bytes).unwrap();
            bytes
        };
        let ask = |reshaped: BTreeMap<NodeId, Vec<u8>>| {
            let members = Members {
                reshaped,
                down: BTreeSet::from([NodeId::new(2)]),
                ..Members::default()
            };
            client(members)
                .reshaped(GLOBAL, &standing)
                .now_or_never()
                .unwrap()
        };
        let quorum = signed(&[1, 2, 3]);
        assert_eq!(
            ask(BTreeMap::from([
                (NodeId::new(1), told(&signed(&[6, 7, 8]))),
                (NodeId::new(3), told(&quorum)),
            ])),
            [(division.clone(), quorum)],
            "past a forger and one down"
        );
        assert_eq!(
            ask(BTreeMap::from([(NodeId::new(1), told(&signed(&[1, 2])))])),
            [],
            "none that checks"
        );
    }

    #[test]
    fn one_member_telling_of_nothing_newer_is_not_enough() {
        let first = Vouchers::first(GLOBAL, &change(0, &[1, 2, 3, 4]));
        let next = succession(first.domain(), change(1, &[1, 2, 3, 4]), &[1, 2, 3]);
        let members = Members {
            registry: registry(Principal::of(&key(9).verifying_key())),
            successions: BTreeMap::from([(NodeId::new(2), vec![next])]),
            ..Members::default()
        };
        let client = client(members);
        assert_ne!(found(&client, "logs"), Found::Unnamed, "found");
        assert_eq!(
            client.anchor(GLOBAL).unwrap().standing().epoch(),
            Epoch::new(1),
            "past a member that withholds what the next one tells"
        );
    }

    /// What `client` reads of `k` in the ledger's one shard.
    fn read_k(client: &Client<Members, Now>) -> Option<Reply> {
        let call = Call::Get {
            at: Version::new(4),
            key: b"k".to_vec(),
        };
        client.call(GLOBAL, call).now_or_never()?
    }

    //= docs/bft.md#read-and-write
    //# It starts from the first committee in the charter, and follows the
    //# changes that each committee signed over to the next.
    #[test]
    fn a_client_given_a_charter_follows_the_committee_on_when_it_no_longer_answers() {
        let first = charter().vouchers().domain();
        let next = succession(first, change(1, &[4, 5, 6, 7]), &[1, 2, 3]);
        let value = Some(b"v".to_vec());
        let told = |successions: Vec<Succession>| Members {
            registry: BTreeMap::from([(b"k".to_vec(), b"v".to_vec())]),
            successions: BTreeMap::from([(NodeId::new(4), successions)]),
            down: (1..=3).map(NodeId::new).collect(),
            ..Members::default()
        };
        let ledger = SpaceId::new(5);
        let start = |members, standing| {
            Client::new(members, Now, BTreeMap::new(), 7).anchored(
                &name("ledger"),
                (ledger, GLOBAL),
                standing,
            )
        };
        let hidden = start(told(Vec::new()), charter());
        assert_eq!(read_k(&hidden), None, "a member hides who took over");
        assert_eq!(hidden.standings().get(&GLOBAL), Some(&charter()), "so far");

        let followed = start(told(vec![next.clone()]), charter());
        assert_eq!(
            followed.locate(ledger, b"k"),
            Some(GLOBAL),
            "by the charter"
        );
        assert_eq!(read_k(&followed), Some(Reply::Value(value.clone())), "read");
        let standing = followed.standings().remove(&GLOBAL).unwrap();
        assert_eq!(standing.epoch(), Epoch::new(1), "followed on");
        assert_eq!(
            standing.vouchers(),
            &next.follow(charter().vouchers()).unwrap(),
            "to the new committee"
        );

        // A later client starts where that one got to, though no member
        // of the first committee is left to tell of the second.
        let mut gone = told(vec![next]);
        assert!(gone.down.insert(NodeId::new(4)), "all four");
        let later = start(gone, standing.clone());
        assert_eq!(read_k(&later), Some(Reply::Value(value)), "read");
        let again = later.anchored(&name("ledger"), (ledger, GLOBAL), charter());
        assert_eq!(
            again.standings().get(&GLOBAL),
            Some(&standing),
            "never back to an older committee"
        );
    }

    #[test]
    fn a_read_of_a_committee_that_handed_over_since_it_was_checked_goes_to_the_next() {
        let next = succession(
            charter().vouchers().domain(),
            change(1, &[4, 5, 6, 7]),
            &[1, 2, 3],
        );
        let mut client = client(Members {
            registry: BTreeMap::from([(b"k".to_vec(), b"v".to_vec())]),
            ..Members::default()
        });
        let value = Some(Reply::Value(Some(b"v".to_vec())));
        assert_eq!(read_k(&client), value, "of the first, which said it sits");
        client.reach.successions = BTreeMap::from([(NodeId::new(4), vec![next])]);
        client.reach.down = (1..=3).map(NodeId::new).collect();
        assert_eq!(read_k(&client), value, "of the next, in the same call");
        let epoch = client.standings().get(&GLOBAL).map(Standing::epoch);
        assert_eq!(epoch, Some(Epoch::new(1)), "followed on");
    }

    #[test]
    fn a_client_follows_each_shard_it_has_a_charter_of_on_when_asked() {
        let next = succession(
            charter().vouchers().domain(),
            change(1, &[1, 2, 3, 5]),
            &[1, 2, 3],
        );
        let client = client(Members {
            successions: BTreeMap::from([(NodeId::new(2), vec![next])]),
            ..Members::default()
        });
        assert!(client.follow_on().now_or_never().unwrap(), "a quorum sits");
        let epoch = client.standings().get(&GLOBAL).map(Standing::epoch);
        assert_eq!(epoch, Some(Epoch::new(1)), "to the newest told");
    }

    #[test]
    fn a_client_says_so_when_no_quorum_of_a_committee_answers() {
        let mut client = client(Members::default());
        client.reach.down = (1..=4).map(NodeId::new).collect();
        assert!(
            !client.follow_on().now_or_never().unwrap(),
            "nobody is there"
        );
    }

    /// What `node` answers that knows of nothing newer than `domain`, and
    /// says at `time` that it sits there.
    fn sits(node: u64, domain: Domain, time: oleaph_bft::Time) -> Reply {
        let word = Presence::sign(&key(node), domain, time);
        let onward = Onward::new(Vec::new(), Some(word));
        Reply::Successions(onward.encode().unwrap())
    }

    /// Following the charter's committee, of which three were asked at once.
    fn asking() -> Following {
        let mut following = Following::from(Anchor::new(GLOBAL, charter()), NOW);
        for (waiting, id) in [1, 2, 3].into_iter().enumerate() {
            let asked = following.next(waiting).map(|(asked, ..)| asked);
            assert_eq!(asked, Some(NodeId::new(id)), "a quorum at once");
        }
        assert_eq!(following.next(3), None, "and no more");
        following
    }

    #[test]
    fn a_committee_is_checked_once_a_quorum_says_it_sits() {
        let domain = charter().vouchers().domain();
        let mut following = asking();
        for id in [1, 2, 3] {
            let word = sits(id, domain, NOW);
            assert_eq!(following.take(NodeId::new(id), Some(word)), Led::Nowhere);
        }
        assert_eq!(following.next(0), None, "enough");
        let anchor = following.into_anchor();
        let last = NOW.after(CHECKED_FOR);
        assert!(anchor.clone().checked(last).is_some(), "for a while");
        let over = last.after(Duration::from_nanos(1));
        assert_eq!(anchor.checked(over), None, "and no longer");
    }

    #[test]
    fn a_word_that_does_not_count_leaves_a_committee_unchecked() {
        let domain = charter().vouchers().domain();
        let long_ago = Following::from(Anchor::new(GLOBAL, charter()), NOW.after(FRESHNESS * 2));
        let words = [
            (
                "of another epoch",
                asking(),
                Some(sits(3, Domain::new([8; 32]), NOW)),
            ),
            ("of another member", asking(), Some(sits(4, domain, NOW))),
            ("of none", asking(), Some(Reply::Successions(vec![0; 4]))),
            ("lost", asking(), None),
            ("said long ago", long_ago, Some(sits(3, domain, NOW))),
        ];
        for (what, mut following, third) in words {
            for id in [1, 2] {
                let _led = following.take(NodeId::new(id), Some(sits(id, domain, NOW)));
            }
            let _led = following.take(NodeId::new(3), third);
            assert_eq!(following.into_anchor().checked(NOW), None, "{what}");
        }
    }

    #[test]
    fn what_was_said_of_an_epoch_does_not_count_for_the_next() {
        let domain = charter().vouchers().domain();
        let next = succession(domain, change(1, &[1, 2, 3, 4]), &[1, 2, 3]);
        let later = next.follow(charter().vouchers()).unwrap();
        let mut following = asking();
        for id in [1, 2] {
            let _led = following.take(NodeId::new(id), Some(sits(id, domain, NOW)));
        }
        let word = Presence::sign(&key(3), later.domain(), NOW);
        let onward = Onward::new(vec![next], Some(word)).encode().unwrap();
        let led = following.take(NodeId::new(3), Some(Reply::Successions(onward)));
        assert_eq!(led, Led::On);
        // The third sits in the new epoch; the first is asked again.
        let asked: Vec<_> = (1..4)
            .map_while(|waiting| following.next(waiting))
            .map(|(asked, ..)| asked.get())
            .collect();
        assert_eq!(asked, [1], "one more waits with the two that do");
        assert_eq!(following.into_anchor().checked(NOW), None);
    }

    #[test]
    fn a_shard_known_anew_stays_checked_only_in_the_same_epoch() {
        let domain = charter().vouchers().domain();
        let mut following = asking();
        for id in [1, 2, 3] {
            let _led = following.take(NodeId::new(id), Some(sits(id, domain, NOW)));
        }
        let checked = following.into_anchor();
        let anew = Anchor::new(GLOBAL, charter());
        assert_eq!(anew.clone().checked(NOW), None, "nobody said so");
        assert_eq!(anew.clone().knowing(&checked), checked, "known before");
        assert_eq!(checked.clone().knowing(&anew), checked, "nor forgotten");
        let next = succession(domain, change(1, &[1, 2, 3, 4]), &[1, 2, 3]);
        let on = anew.after(&[next]).unwrap();
        assert_eq!(on.clone().knowing(&checked), on, "another epoch");
    }

    #[test]
    fn a_client_does_not_take_the_word_of_f_plus_one_for_a_committee_no_quorum_sits_in() {
        // Two members of a committee whose epoch ended answer alike, with
        // keys a thief came by, and a third is gone.
        let told = |coy: &[u64], down: &[u64]| Members {
            registry: BTreeMap::from([(b"k".to_vec(), b"v".to_vec())]),
            coy: coy.iter().copied().map(NodeId::new).collect(),
            down: down.iter().copied().map(NodeId::new).collect(),
            ..Members::default()
        };
        let thieves = client(told(&[3], &[4]));
        assert_eq!(read_k(&thieves), None, "two say they sit");
        assert_eq!(thieves.find(&name("logs")).now_or_never(), Some(None));
        let quorum = client(told(&[], &[4]));
        let value = Some(b"v".to_vec());
        assert_eq!(read_k(&quorum), Some(Reply::Value(value)), "three do");
    }

    /// A registry in which the name `text` leads, read after read, to
    /// `values`.
    fn leading(text: &str, values: Vec<Vec<u8>>) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let mut finding = Finding::new(name(text));
        let mut registry = BTreeMap::new();
        for value in values {
            let key = finding.key();
            let step = finding.read(Some(&value)).unwrap();
            drop(registry.insert(key, value));
            match step {
                Step::Read(next) => finding = next,
                Step::Found(_) => break,
                _ => panic!("an unknown step"),
            }
        }
        registry
    }

    #[test]
    fn a_client_routes_a_bft_space_it_found_to_its_shard() {
        let shard = ShardId::new(90);
        let standing = Standing::new(
            Vouchers::first(shard, &change(0, &[11, 12, 13, 14])),
            change(0, &[11, 12, 13, 14]).peers().clone(),
        );
        let mut holder = vec![1];
        holder.extend_from_slice(&shard.get().to_le_bytes());
        let members = Members {
            registry: leading(
                "ledger",
                vec![5_u32.to_le_bytes().to_vec(), holder, standing.to_bytes()],
            ),
            ..Members::default()
        };
        let client = client(members);
        let ledger = SpaceId::new(5);
        assert_eq!(
            client.learn_named(&name("ledger")).now_or_never(),
            Some(Some(ledger))
        );
        assert_eq!(client.space(&name("ledger")), Some(ledger), "by name");
        assert_eq!(client.locate(ledger, b"k"), Some(shard), "to its shard");
        assert_eq!(client.assurance(ledger), Some(Assurance::Bft), "BFT");
        assert_eq!(
            client.committee(shard),
            Some((11..=14).map(NodeId::new).collect()),
            "its committee"
        );
        assert!(
            client.keeper(shard, NodeId::new(12)).is_some(),
            "where a member listens"
        );
        assert_eq!(
            client.learn_named(&name("nowhere")).now_or_never(),
            Some(None),
            "no name"
        );
        assert_eq!(
            client.resolve(&name("nowhere")).now_or_never(),
            Some(Err(super::super::Unresolved::Unnamed)),
            "the registry's word, with no region meta to ask"
        );
    }

    /// A client that found the space `ledger`, 5, on shard 90, which
    /// split off shard 91 since.
    fn split_since() -> Client<Members, Now> {
        let (shard, right) = (SPLIT, RIGHT);
        let standing = |id: ShardId| {
            Standing::new(
                Vouchers::first(id, &change(0, &[11, 12, 13, 14])),
                change(0, &[11, 12, 13, 14]).peers().clone(),
            )
            .to_bytes()
        };
        let mut holder = vec![1];
        holder.extend_from_slice(&shard.get().to_le_bytes());
        // A turn of the shard's span that split it.
        let mut split = vec![0];
        oleaph_shard::Split::new("m", right, oleaph_shard::Epoch::ZERO)
            .encode(&mut split)
            .unwrap();
        let found = [5_u32.to_le_bytes().to_vec(), holder, standing(shard)];
        let registry = |values: &[Vec<u8>]| leading("ledger", values.to_vec());
        let client = client(Members {
            registry: registry(&found),
            ..Members::default()
        });
        let ledger = SpaceId::new(5);
        assert_eq!(
            client.learn_named(&name("ledger")).now_or_never(),
            Some(Some(ledger))
        );
        let split = [found.as_slice(), &[split, standing(right)]].concat();
        let mut split_client = client;
        split_client.reach = Members {
            registry: registry(&split),
            ..Members::default()
        };
        split_client
    }

    #[test]
    fn a_client_learns_the_committees_of_its_spaces_shards_again() {
        let split_client = split_since();
        let ledger = SpaceId::new(5);
        let committee: BTreeSet<_> = (11..=14).map(NodeId::new).collect();
        let kept = |shard| {
            let ledger = Occupants::whole(ledger);
            (ShardId::new(shard), (ledger, committee.clone()))
        };
        assert_eq!(split_client.committees(), [kept(90)].into(), "before");
        assert_eq!(split_client.learn_committees().now_or_never(), Some(()));
        assert_eq!(split_client.committees(), [kept(90), kept(91)].into());

        let first = charter().vouchers().domain();
        let next = succession(first, change(1, &[2, 3, 4, 5]), &[1, 2, 3]);
        let members = Members {
            successions: BTreeMap::from([(NodeId::new(1), vec![next])]),
            ..Members::default()
        };
        let told = change(9, &[7, 8]).peers().clone();
        let client = Client::new(members, Now, told, 7);
        let client = client.anchored(&name("ledger"), (ledger, GLOBAL), charter());
        assert_eq!(client.learn_committees().now_or_never(), Some(()));
        let newer = (2..=5).map(NodeId::new).collect();
        assert_eq!(
            client.committees(),
            [(GLOBAL, (Occupants::whole(ledger), newer))].into()
        );
        let seated = change(1, &[2, 3, 4, 5]).peers().clone();
        assert_eq!(
            client.keepers(ledger),
            seated,
            "not whom the cluster tells of"
        );
        assert_eq!(client.keepers(SpaceId::new(6)), BTreeMap::new());
    }

    #[test]
    fn a_message_for_keys_that_moved_goes_to_the_shard_that_holds_them_now() {
        let delivers = |client: &Client<Members, Now>, home: &[u8]| {
            let to = (SpaceId::new(5), home);
            let id = oleaph_storage::MessageId::new([1; 20]);
            let came = client.deliver(to, &[id].into(), vec![9]).now_or_never();
            assert_eq!(came, Some(None), "these members prove nothing");
            std::mem::take(&mut *client.reach.delivered.lock())
        };
        let (shard, right) = (SPLIT, RIGHT);
        let client = split_since();
        let once = |held| {
            delivers(&client, b"z")
                .iter()
                .filter(|to| **to == held)
                .count()
        };
        let both = delivers(&split_since(), b"z");
        assert!(both.contains(&shard) && both.contains(&right), "{both:?}");
        assert_eq!(both.first(), Some(&shard), "where they were");
        let stays = delivers(&split_since(), b"a");
        assert!(stays.iter().all(|to| *to == shard), "the left: {stays:?}");
        assert!(once(right) > 0, "found on the way");
        assert_eq!(once(shard), 0, "not asked where they were any more");
    }

    #[test]
    fn a_client_asked_for_every_shard_of_a_bft_space_finds_it_again() {
        let split_client = split_since();
        let spans = |client: &Client<Members, Now>, space| {
            let spanning = client.refresh_of(space).now_or_never().unwrap()?;
            Some(spanning.iter().map(Shard::id).collect::<Vec<_>>())
        };
        let ledger = SpaceId::new(5);
        let known = Shard::whole(ledger, SPLIT);
        assert_eq!(split_client.shards().last(), Some(&known), "before");
        assert_eq!(spans(&split_client, ledger), Some(vec![SPLIT, RIGHT]));
        assert_eq!(spans(&split_client, SpaceId::new(6)), None);
        let mut silent = split_since();
        silent.reach = Members::default();
        assert_eq!(spans(&silent, ledger), None, "it may have split since");
    }

    #[test]
    fn a_client_finds_a_bft_space_again_once_a_shard_of_it_split() {
        let split_client = split_since();
        let (shard, right) = (SPLIT, RIGHT);
        let ledger = SpaceId::new(5);
        assert_eq!(split_client.locate(ledger, b"z"), Some(shard), "before");
        let told = split_client.refresh_of(ledger).now_or_never().unwrap();
        let told: Vec<_> = told.iter().flatten().map(Shard::id).collect();
        assert_eq!(told, [shard, right], "found again");
        assert_eq!(split_client.locate(ledger, b"z"), Some(right), "after");
        assert_eq!(split_client.locate(ledger, b"a"), Some(shard), "the left");
        assert!(
            split_client.committee(right).is_some(),
            "the new shard's committee"
        );
        assert_eq!(
            split_client.found_again(SpaceId::new(6)).now_or_never(),
            Some(false),
            "not found by name"
        );
    }

    #[test]
    fn a_client_routes_a_cft_space_it_found_as_its_operator_s_region_meta_maps_it() {
        let operator = Principal::of(&key(9).verifying_key());
        let entries = change(0, &[20]).peers().clone();
        let region = Region::new(operator, 1, entries).unwrap();
        let mut bytes = Vec::new();
        region.encode(&mut bytes).unwrap();
        let mut holder = vec![0];
        put_bytes(&mut holder, operator.as_bytes()).unwrap();
        let logs = SpaceId::new(4);
        let shard = Shard::whole(logs, ShardId::new(40));
        let mapped = placed(
            &[shard],
            &[20],
            &[(name("logs"), Space::new(logs, Assurance::Cft))],
            &[],
        );
        let members = Members {
            registry: leading("logs", vec![4_u32.to_le_bytes().to_vec(), holder, bytes]),
            map: Some(mapped),
            ..Members::default()
        };
        let client = client(members);
        assert_eq!(
            client.learn_named(&name("logs")).now_or_never(),
            Some(Some(logs))
        );
        assert_eq!(
            client.locate(logs, b"k"),
            Some(ShardId::new(40)),
            "as mapped"
        );
        assert!(
            client.reach.asked.lock().contains(&NodeId::new(20)),
            "the region meta asked"
        );
    }

    #[test]
    fn a_client_does_not_route_where_its_operator_has_not_said() {
        let client = client(Members {
            registry: registry(Principal::of(&key(9).verifying_key())),
            map: Some(placed(&[], &[], &[], &[])),
            ..Members::default()
        });
        assert_eq!(client.learn_named(&name("logs")).now_or_never(), Some(None));
    }

    #[test]
    fn a_member_that_knows_more_than_one_reply_holds_is_asked_again() {
        let mut deciding = Vouchers::first(GLOBAL, &change(0, &[1, 2, 3, 4]));
        let mut chain = Vec::new();
        for epoch in 1..=65 {
            let next = succession(deciding.domain(), change(epoch, &[1, 2, 3, 4]), &[1, 2, 3]);
            deciding = next.follow(&deciding).unwrap();
            chain.push(next);
        }
        let members = Members {
            registry: registry(Principal::of(&key(9).verifying_key())),
            successions: BTreeMap::from([(NodeId::new(1), chain)]),
            ..Members::default()
        };
        let client = client(members);
        assert_ne!(found(&client, "logs"), Found::Unnamed, "found");
        assert_eq!(
            client.anchor(GLOBAL).unwrap().standing().epoch(),
            Epoch::new(65),
            "past the first reply's 64"
        );
    }

    #[test]
    fn a_client_that_finds_in_no_global_meta_shard_finds_nothing() {
        let client = Client::new(Members::default(), Now, BTreeMap::new(), 7);
        assert_eq!(client.find(&name("logs")).now_or_never().unwrap(), None);
    }

    #[test]
    fn the_calls_that_need_a_shards_committee_checked_take_turns() {
        let checks = Checks::default();
        let turns = checks.of(ShardId::new(1));
        let turn = turns.lock().now_or_never();
        assert!(turn.is_some(), "the first asks");
        let waits = |shard| checks.of(shard).lock().now_or_never().is_none();
        assert!(waits(ShardId::new(1)), "another waits for it");
        assert!(!waits(ShardId::new(2)), "but not for another shard's");
        drop(turn);
        assert!(!waits(ShardId::new(1)), "until it is done");
    }

    mod stolen {
        //! What a thief does with vote keys of an epoch that ended: of the first
        //! committee, members 1 to 4, it holds those of 1 and 2. No more are left,
        //! as the members that went on erased theirs: at most one is faulty, and
        //! at most one was away when a quorum of three went on.

        use super::*;

        /// The members a thief would have the shard go on to.
        const THIEVES: [u64; 4] = [21, 22, 23, 24];

        /// How the first committee went on: to members 5 to 8.
        fn real() -> Succession {
            let first = charter().vouchers().domain();
            succession(first, change(1, &[5, 6, 7, 8]), &[1, 2, 3])
        }

        /// Who `client` believes decides the global meta shard, once it asked.
        fn followed(client: &Client<Members, Now>) -> Vec<u64> {
            let _heard = client.follow_on().now_or_never().unwrap();
            let anchor = client.anchor(GLOBAL).unwrap();
            anchor.committee().into_iter().map(NodeId::get).collect()
        }

        /// A client from the charter, whose first two members tell `forged` and
        /// the others `real`.
        fn torn_between(forged: &Succession, real: &Succession) -> Client<Members, Now> {
            let told = [(1, forged), (2, forged), (3, real), (4, real)];
            let told = told.map(|(node, chain)| (NodeId::new(node), vec![chain.clone()]));
            client(Members {
                successions: told.into(),
                ..Members::default()
            })
        }

        #[test]
        fn keys_left_of_the_first_committee_lead_no_new_client_to_another() {
            let first = charter().vouchers().domain();
            let forged = succession(first, change(1, &THIEVES), &[1, 2]);
            let client = torn_between(&forged, &real());
            assert_eq!(followed(&client), [5, 6, 7, 8], "how it went on");
        }

        #[test]
        fn a_change_that_was_never_made_leads_nowhere_on_the_word_of_those_it_names() {
            // The first committee consented to it, and then made another: every
            // member it names has a key, and none of them began its epoch.
            let first = charter().vouchers().domain();
            let unmade = change(1, &[2, 9, 10, 11]);
            let after = charter().vouchers().after(&unmade).domain();
            for domain in [first, after] {
                let forged = succession(domain, unmade.clone(), &[2, 9, 10, 11]);
                let client = torn_between(&forged, &real());
                assert_eq!(followed(&client), [5, 6, 7, 8], "how it went on");
            }
        }

        #[test]
        fn members_that_hide_a_change_keep_no_client_in_the_epoch_it_ended() {
            let first = charter().vouchers().domain();
            let hiding = || {
                let mut following = asking();
                let mut hides = |id| following.take(NodeId::new(id), Some(sits(id, first, NOW)));
                let _led = (hides(1), hides(2));
                following
            };
            let checked = hiding().into_anchor().checked(NOW);
            assert_eq!(checked, None, "two are not enough");
            // Whoever else is asked either tells of the change or says nothing.
            let mut following = hiding();
            let told = Onward::new(vec![real()], None).encode().unwrap();
            let led = following.take(NodeId::new(3), Some(Reply::Successions(told)));
            assert_eq!(led, Led::On);
            let on = following.into_anchor();
            assert_eq!(on.committee(), [5, 6, 7, 8].map(NodeId::new).into());
        }

        #[test]
        fn keys_left_of_an_epoch_certify_no_state_to_a_client() {
            // Two make a certificate, as one of them is correct while the epoch
            // lasts. The others are out of reach.
            let thieves = Members {
                registry: BTreeMap::from([(b"k".to_vec(), b"forged".to_vec())]),
                down: [3, 4].map(NodeId::new).into(),
                ..Members::default()
            };
            let client = client(thieves);
            assert_eq!(read_k(&client), None, "no quorum sits there");
            assert_eq!(client.find(&name("logs")).now_or_never(), Some(None));
        }
    }

    #[test]
    fn the_node_beside_keeps_up_while_both_what_it_showed_and_the_committee_count() {
        let committee = change(1, &[1, 2, 3, 4]).committee().clone();
        let vouchers = Vouchers::new(Epoch::new(1), committee, Domain::new([7; 32]));
        let fresh = Anchor::new(SPLIT, Standing::new(vouchers, BTreeMap::new()));
        let at = |secs| oleaph_bft::Time::new(0).after(Duration::from_secs(secs));
        let of = |checked, beside| Anchor {
            checked: Some(at(checked)),
            beside: Some(at(beside)),
            ..fresh.clone()
        };
        let (sits, shown) = (CHECKED_FOR.as_secs(), FRESHNESS.as_secs());
        assert!(of(sits, sits).keeps_up(at(sits + shown)));
        assert!(!of(sits, sits).keeps_up(at(sits + shown + 1)));
        assert!(of(0, sits).keeps_up(at(sits)), "the committee sits");
        assert!(!of(0, sits).keeps_up(at(sits + 1)), "it may not");
        assert!(!fresh.keeps_up(at(0)), "no one told");
        let mut later = of(5, 1);
        later.showed(at(4));
        later.showed(at(3));
        assert_eq!(later.beside, Some(at(4)));
        assert_eq!(of(5, 1).knowing(&later), later, "the later of both");
        assert_eq!(later.clone().knowing(&of(5, 1)), later);
    }
}
