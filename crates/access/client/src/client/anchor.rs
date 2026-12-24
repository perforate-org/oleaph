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

use std::collections::BTreeSet;

use oleaph_bft::{Succession, Vouchers};
use oleaph_consensus::{NodeId, Peer};
use oleaph_meta::global::Standing;
use oleaph_shard::ShardId;

use crate::proved;
use crate::remote::{Call, MAX_SUCCESSIONS, Reply, Request};

/// Where a shard stands, as far as a client followed its epochs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Anchor {
    shard: ShardId,
    standing: Standing,
}

impl Anchor {
    /// `shard`, which stands as `standing` says.
    pub(super) const fn new(shard: ShardId, standing: Standing) -> Self {
        Self { shard, standing }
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

    /// Where `id`, a member of that committee, listens.
    pub(super) fn peer(&self, id: NodeId) -> Option<&Peer> {
        self.standing.peers().get(&id)
    }

    /// Whether it followed the shard further than `other` did.
    pub(super) fn past(&self, other: &Self) -> bool {
        self.standing.epoch() > other.standing.epoch()
    }

    /// How many members of the committee are enough that one of them is
    /// honest: `f + 1`.
    const fn enough(&self) -> usize {
        self.vouchers().committee().tolerance().one_honest()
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
    /// before it; and whether there may be more after them.
    fn after(&self, successions: &[Succession]) -> Option<(Self, bool)> {
        let (epoch, vouchers) =
            Succession::chain(self.vouchers(), self.standing.epoch(), successions).ok()?;
        let peers = successions.last().map_or_else(
            || self.standing.peers().clone(),
            |last| last.peers().collect(),
        );
        let followed = Self::new(self.shard, Standing::new(epoch, vouchers, peers));
        Some((followed, successions.len() >= MAX_SUCCESSIONS))
    }
}

/// Following a shard through the successions its members give: from one
/// member after another, each new committee's once the one before handed
/// on, until more than `f` members of the newest committee told of
/// nothing newer, so that one of them is honest. A member that does not
/// answer, or whose successions do not follow, is passed over.
#[derive(Debug)]
pub(super) struct Following {
    anchor: Anchor,
    /// The members asked since the last new epoch.
    asked: BTreeSet<NodeId>,
    /// How many of them told of nothing newer.
    told: usize,
}

impl Following {
    /// Following on from `anchor`.
    pub(super) const fn from(anchor: Anchor) -> Self {
        Self {
            anchor,
            asked: BTreeSet::new(),
            told: 0,
        }
    }

    /// The member to ask next, where it listens, and what to ask it; or
    /// none once enough told of nothing newer, or every member was asked.
    pub(super) fn next(&mut self) -> Option<(NodeId, Peer, Request)> {
        if self.told >= self.anchor.enough() {
            return None;
        }
        let id = self.anchor.unasked(&self.asked)?;
        let _first = self.asked.insert(id);
        Some((id, self.anchor.peer(id)?.clone(), self.anchor.successions()))
    }

    /// Takes the `reply` of `id`, the member asked last, if it answered.
    pub(super) fn take(&mut self, id: NodeId, reply: Option<Reply>) {
        let Some(Reply::Successions(bytes)) = reply else {
            return;
        };
        let Some((followed, more)) =
            proved::successions(&bytes).and_then(|successions| self.anchor.after(&successions))
        else {
            return;
        };
        if !followed.past(&self.anchor) {
            self.told = self.told.saturating_add(1);
            return;
        }
        (self.anchor, self.told) = (followed, 0);
        if more {
            let _again = self.asked.remove(&id);
        }
    }

    /// Where it led.
    pub(super) fn into_anchor(self) -> Anchor {
        self.anchor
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
    use oleaph_bft::dag::{
        Applied, Attested, Block, BlockHeader, Certificate as HeaderCertificate, Claims, Origin,
        Payload, Round,
    };
    use oleaph_bft::{
        Change, ChangeCertificate, Committee, Consented, Division, Domain, Endorsement, Epoch,
        Height, Reshaping, Signatures, Succession, Vouchers,
    };
    use oleaph_codec::put_bytes;
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::merkle::Digest;
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_meta::global::{Finding, Found, Region, Standing, Step};
    use oleaph_meta::{Assurance, Namespace, NamespaceName, Registry};
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Deadline, Version};
    use parking_lot::Mutex;

    use super::{Anchor, Following};
    use crate::client::tests::placed;
    use crate::remote::{Call, MAX_SUCCESSIONS, Reach, Reply, Request, put_count};
    use crate::{Client, Shards as _, Time};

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
                    Peer::new(addr, key(*node).verifying_key()),
                )
            })
            .collect();
        Change::new(Epoch::new(epoch), Committee::new(keys).unwrap(), peers).unwrap()
    }

    /// How `to` succeeds the epoch before, which `signers` decide in
    /// `domain`: its members show they went on to it.
    fn succession(domain: Domain, to: Change, signers: &[u64]) -> Succession {
        let endorsements: Vec<_> = signers
            .iter()
            .map(|node| Endorsement::sign(&key(*node), domain, NodeId::new(*node), &to))
            .collect();
        let certificate = ChangeCertificate::new(to, endorsements);
        let next = domain.next(&certificate);
        let applied = Applied::new(Height::new(1), Digest::new([6; 32]));
        let none = BTreeSet::new();
        let entered: Vec<Block> = certificate
            .committee()
            .members()
            .map(|member| {
                let origin = Origin::new(
                    member,
                    certificate.epoch(),
                    Round::FIRST,
                    oleaph_bft::Time::ZERO,
                );
                let said = Attested::new(applied, applied);
                let header = BlockHeader::new(origin, &none, Claims::NONE, Payload::Empty, said);
                Block::sign(&key(member.get()), next, header, none.clone())
            })
            .collect();
        Succession::new(certificate, next, HeaderCertificate::of(applied, &entered))
    }

    /// The members of the global meta shard: each answers from one
    /// registry, without proofs, and tells the successions it knows.
    #[derive(Debug, Default)]
    struct Members {
        registry: BTreeMap<Vec<u8>, Vec<u8>>,
        successions: BTreeMap<NodeId, Vec<Succession>>,
        /// What each tells of the splits its committee endorsed.
        reshaped: BTreeMap<NodeId, Vec<u8>>,
        down: BTreeSet<NodeId>,
        /// What a region meta answers when asked where the shards are.
        map: Option<Registry>,
        asked: Mutex<Vec<NodeId>>,
        /// The shard of each message brought to one of them.
        delivered: Mutex<Vec<ShardId>>,
    }

    impl Reach for Members {
        async fn reach(&self, node: NodeId, _peer: &Peer, request: &Request) -> io::Result<Reply> {
            self.asked.lock().push(node);
            if self.down.contains(&node) {
                return Err(io::Error::other("down"));
            }
            if let (Request::Map, Some(registry)) = (request, &self.map) {
                return Ok(Reply::Map {
                    registry: registry.clone(),
                    peers: BTreeMap::new(),
                });
            }
            if let Request::Shard(shard, Call::Deliver(..)) = request {
                self.delivered.lock().push(*shard);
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
                | Call::Latest(_)
                | Call::LatestRange(_)
                | Call::LatestRanking(_)
                | Call::LatestIndexing(_)
                | Call::LatestSlice(..)
                | Call::LatestGraph(_)
                | Call::AsOf(_)
                | Call::Moving(_)
                | Call::Fate(_)
                | Call::Search(_)
                | Call::Route(_)
                | Call::Procedures
                | Call::Query(_)
                | Call::Face(_)
                | Call::Readiness(_)
                | Call::Run(_)
                | Call::Rehearse(_)
                | Call::Hold(_)
                | Call::Chunk(_)
                | Call::Await { .. }
                | Call::Propose(_)
                | Call::Submit(_)
                | Call::Status { .. }
                | Call::Watch { .. }
                | Call::Certified(_)
                | Call::Txn(..)
                | Call::Deliver(..)
                | Call::Grounded(..)
                | Call::Listed(_)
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
            let known: Vec<_> = self
                .successions
                .get(&node)
                .into_iter()
                .flatten()
                .filter(|succession| succession.epoch().get() > epoch)
                .take(MAX_SUCCESSIONS)
                .collect();
            let mut bytes = Vec::new();
            put_count(&mut bytes, known.len())?;
            for succession in known {
                succession.encode(&mut bytes)?;
            }
            Ok(Reply::Successions(bytes))
        }
    }

    /// A clock that never waits.
    #[derive(Debug)]
    struct Now;

    impl Time for Now {
        fn now(&self) -> Deadline {
            Deadline::new(10)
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

    /// A registry in which the crash fault tolerant namespace `logs`, 4,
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

    fn name(text: &str) -> NamespaceName {
        text.parse().unwrap()
    }

    /// Where the shard stands by its charter: with nodes 1 to 4.
    fn charter() -> Standing {
        let first = change(0, &[1, 2, 3, 4]);
        let peers = first.peers().clone();
        Standing::new(Epoch::FIRST, Vouchers::first(GLOBAL, &first), peers)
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
                namespace: NamespaceId::new(4),
                operator,
                region: None,
            },
            "a crash fault tolerant namespace"
        );
        let global = client.anchor(GLOBAL).unwrap();
        assert_eq!(
            (global.standing().epoch(), global.vouchers().clone()),
            (Epoch::new(1), next.vouchers()),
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
        let standing = Standing::new(
            Epoch::FIRST,
            first.clone(),
            change(0, &committee).peers().clone(),
        );
        let next = succession(first.domain(), change(1, &[1, 2, 3, 5]), &[1, 2, 3]);
        let forged = succession(first.domain(), change(1, &[6, 7, 8, 9]), &[6, 7, 8]);
        let told = |successions: BTreeMap<NodeId, Vec<Succession>>| {
            let members = Members {
                successions,
                down: BTreeSet::from([NodeId::new(2)]),
                ..Members::default()
            };
            client(members)
                .successions(GLOBAL, &standing)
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
        let standing = Standing::new(
            Epoch::FIRST,
            first.clone(),
            change(0, &committee).peers().clone(),
        );
        let division = Division::new(GLOBAL, oleaph_shard::Epoch::ZERO, "m");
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
        let ledger = NamespaceId::new(5);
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
            &next.vouchers(),
            "to the new committee"
        );

        // A later client starts where that one got to, though no member
        // of the first committee is left to tell of the second.
        let mut gone = told(Vec::new());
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
        client.follow_on().now_or_never().unwrap();
        let epoch = client.standings().get(&GLOBAL).map(Standing::epoch);
        assert_eq!(epoch, Some(Epoch::new(1)), "to the newest told");
    }

    #[test]
    fn no_member_is_asked_once_one_honest_one_told_of_nothing_newer() {
        let mut following = Following::from(Anchor::new(GLOBAL, charter()));
        let nothing = || Some(Reply::Successions(0_u32.to_le_bytes().to_vec()));
        for id in [1, 2] {
            let member = NodeId::new(id);
            let asked = following.next().map(|(asked, ..)| asked);
            assert_eq!(asked, Some(member), "one of f + 1");
            following.take(member, nothing());
        }
        assert_eq!(following.next(), None, "enough");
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
    fn a_client_routes_a_bft_namespace_it_found_to_its_shard() {
        let shard = ShardId::new(90);
        let standing = Standing::new(
            Epoch::FIRST,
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
        let ledger = NamespaceId::new(5);
        assert_eq!(
            client.learn_named(&name("ledger")).now_or_never(),
            Some(Some(ledger))
        );
        assert_eq!(client.namespace(&name("ledger")), Some(ledger), "by name");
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

    /// A client that found the namespace `ledger`, 5, on shard 90, which
    /// split off shard 91 since.
    fn split_since() -> Client<Members, Now> {
        let (shard, right) = (ShardId::new(90), ShardId::new(91));
        let standing = |id: ShardId| {
            Standing::new(
                Epoch::FIRST,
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
        let ledger = NamespaceId::new(5);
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
    fn a_client_learns_the_committees_of_its_namespaces_shards_again() {
        let split_client = split_since();
        let ledger = NamespaceId::new(5);
        let committee: BTreeSet<_> = (11..=14).map(NodeId::new).collect();
        let kept = |shard| (ShardId::new(shard), (ledger, committee.clone()));
        assert_eq!(split_client.committees(), [kept(90)].into(), "before");
        assert_eq!(split_client.learn_committees().now_or_never(), Some(()));
        assert_eq!(split_client.committees(), [kept(90), kept(91)].into());

        let first = charter().vouchers().domain();
        let next = succession(first, change(1, &[2, 3, 4, 5]), &[1, 2, 3]);
        let members = Members {
            successions: BTreeMap::from([(NodeId::new(1), vec![next])]),
            ..Members::default()
        };
        let client = Client::new(members, Now, BTreeMap::new(), 7);
        let client = client.anchored(&name("ledger"), (ledger, GLOBAL), charter());
        assert_eq!(client.learn_committees().now_or_never(), Some(()));
        let newer = (2..=5).map(NodeId::new).collect();
        assert_eq!(client.committees(), [(GLOBAL, (ledger, newer))].into());
    }

    #[test]
    fn a_message_for_keys_that_moved_goes_to_the_shard_that_holds_them_now() {
        let delivers = |client: &Client<Members, Now>, home: &[u8]| {
            let to = (NamespaceId::new(5), home);
            let id = oleaph_storage::MessageId::new([1; 20]);
            let came = client.deliver(to, id, vec![9]).now_or_never();
            assert_eq!(came, Some(None), "these members prove nothing");
            std::mem::take(&mut *client.reach.delivered.lock())
        };
        let (shard, right) = (ShardId::new(90), ShardId::new(91));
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
    fn a_client_finds_a_bft_namespace_again_once_a_shard_of_it_split() {
        let split_client = split_since();
        let (shard, right) = (ShardId::new(90), ShardId::new(91));
        let ledger = NamespaceId::new(5);
        let held = Shard::whole(ledger, shard);
        assert_eq!(split_client.locate(ledger, b"z"), Some(shard), "before");
        assert_eq!(
            split_client.found_again(&held).now_or_never(),
            Some(true),
            "found again"
        );
        assert_eq!(split_client.locate(ledger, b"z"), Some(right), "after");
        assert_eq!(split_client.locate(ledger, b"a"), Some(shard), "the left");
        assert!(
            split_client.committee(right).is_some(),
            "the new shard's committee"
        );
        let other = Shard::whole(NamespaceId::new(6), shard);
        assert_eq!(
            split_client.found_again(&other).now_or_never(),
            Some(false),
            "not found by name"
        );
    }

    #[test]
    fn a_client_routes_a_cft_namespace_it_found_as_its_operator_s_region_meta_maps_it() {
        let operator = Principal::of(&key(9).verifying_key());
        let entries = change(0, &[20]).peers().clone();
        let region = Region::new(operator, 1, entries).unwrap();
        let mut bytes = Vec::new();
        region.encode(&mut bytes).unwrap();
        let mut holder = vec![0];
        put_bytes(&mut holder, operator.as_bytes()).unwrap();
        let logs = NamespaceId::new(4);
        let shard = Shard::whole(logs, ShardId::new(40));
        let mapped = placed(
            &[shard],
            &[20],
            &[(name("logs"), Namespace::new(logs, Assurance::Cft))],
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
        let mut domain = Vouchers::first(GLOBAL, &change(0, &[1, 2, 3, 4])).domain();
        let mut chain = Vec::new();
        for epoch in 1..=65 {
            let next = succession(domain, change(epoch, &[1, 2, 3, 4]), &[1, 2, 3]);
            domain = next.domain();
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
}
