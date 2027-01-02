//! Reads a client believes from one member of a Byzantine fault tolerant
//! shard: the member proves its answer against a state that more than `f`
//! members attested, so one of them is honest, and the client checks the
//! proof instead of asking `f + 1` members alike.
//!
//! A proof shows a state, not the newest one: the attested state may be a
//! little behind. A read at a version the state reached answers the same
//! as the newest state would, since versions below the newest never
//! change. A [`Call::Begin`] and a pending [`Call::Status`] are about the
//! newest state, so the client takes them only from a state attested
//! lately, by [`FRESHNESS`], and a [`Call::Begin`] only at a version no
//! older than the last this client wrote: it reads its own writes.
//!
//! When no proof comes, or one does not check, the client asks the
//! committee for `f + 1` alike instead.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::time::Duration;

use oleaph_bft::dag::Weight;
use oleaph_bft::{
    Annals, Certified, Consented, IngressId, Keys, Lookup, Reshaping, Signatures, Time, Vouched,
    Vouchers,
};
use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Dispatch, Outcome, Posting, Unreadable, Version};

use crate::remote::{Call, MailPlace, Reply, Sought, Status};
use crate::terms::{one, status};

/// How long ago a state may have been attested for a client to begin a
/// transaction at it, or to believe that an ingress is still pending in
/// it. Members attest on every timeout of a view, which comes at the
/// latest after 8 s, so a live committee attests its state well within it.
pub(crate) const FRESHNESS: Duration = Duration::from_secs(20);

/// What `call` answers as `vouched` shows it, when it shows it well
/// enough: fresh enough at `now`, at `floor` or later for a
/// [`Call::Begin`], and at the version read for a read.
pub(crate) fn answer(
    call: &Call,
    vouched: &Vouched<'_>,
    now: Time,
    floor: Version,
) -> Option<Reply> {
    let fresh = is_fresh(vouched, now);
    match call {
        Call::Begin => {
            let summary = vouched.state().ok()?;
            (fresh && summary.version() >= floor).then(|| Reply::Begun {
                shard: summary.shard().clone(),
                at: summary.version(),
            })
        }
        Call::Get { at, key } => read(vouched.keys(*at, &one(key)?.into()).ok()?, |entries| {
            Reply::Value(entries.into_iter().next().map(|(_, value)| value))
        }),
        Call::Scan { at, window } => read(vouched.keys(*at, window).ok()?, Reply::Entries),
        Call::Latest(keys, _) => {
            // The newest the client may read: as fresh as a transaction
            // begins at, and after its own writes.
            let at = vouched.state().ok()?.version();
            if !fresh || at < floor {
                return None;
            }
            let asked = keys.iter().cloned().collect();
            read(vouched.newest(&asked).ok()?, |entries| {
                let held: BTreeMap<_, _> = entries.into_iter().collect();
                Reply::Values(at, keys.iter().map(|key| held.get(key).cloned()).collect())
            })
        }
        Call::Stored(key) => {
            // As fresh as a read of the newest keys.
            let at = vouched.state().ok()?.version();
            if !fresh || at < floor {
                return None;
            }
            Some(match vouched.stored_newest(key).ok()? {
                Ok(held) => Reply::Values(at, vec![held]),
                Err(astray) => read(astray, Reply::Entries)?,
            })
        }
        Call::LatestGraph(read) => {
            // As fresh as a read of the newest keys.
            let at = vouched.state().ok()?.version();
            if !fresh || at < floor {
                return None;
            }
            Some(Reply::Graph(vouched.graph(read).ok()?))
        }
        Call::Status { ingress, expiry } => {
            let lookup = vouched
                .status(IngressId::new(*ingress), Time::new(*expiry))
                .ok()?;
            (fresh || !matches!(lookup, Lookup::Pending)).then(|| Reply::Status(status(lookup)))
        }
        // The proof itself answers where a transaction stands, or what a
        // message came to.
        Call::Txn(..)
        | Call::Deliver(..)
        | Call::LatestRange(_)
        | Call::LatestRanking(_)
        | Call::LatestIndexing(_)
        | Call::LatestSlice(..)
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
        | Call::Watch { .. }
        | Call::Propose(_)
        | Call::Grounded(..)
        | Call::Submit(_)
        | Call::Certified(_)
        | Call::Listed(..)
        | Call::Mails(_)
        | Call::Successions(_)
        | Call::Reshaped
        | Call::Parcel { .. }
        | Call::Digests(_)
        | Call::Accept { .. }
        | Call::Witness { .. } => None,
    }
}

/// Of how many members the word is to be that proves the answer to `call`:
/// of a quorum where another shard's ledger is to act on the proof, as it
/// cannot tell whether the committee sits still.
pub(crate) const fn weight(call: &Call) -> Weight {
    if matches!(call, Call::Txn(..) | Call::Deliver(..)) {
        Weight::Quorum
    } else {
        Weight::OneHonest
    }
}

/// Whether the committee attested the state of `vouched` lately, at `now`.
pub(crate) fn is_fresh(vouched: &Vouched<'_>, now: Time) -> bool {
    vouched.time().after(FRESHNESS) >= now
}

/// The mails that `vouched` shows of those `sought`, each with where the ones
/// after it go on: `None` when it shows something else.
pub(crate) fn mails(vouched: &Vouched<'_>, sought: &Sought) -> Option<Vec<(MailPlace, Dispatch)>> {
    match sought {
        Sought::Shard(daemon, after) => {
            let mails = vouched.mails(daemon, *after).ok()?.into_iter();
            let placed = mails.map(|(id, mail)| (MailPlace::Outcall(id), mail));
            Some(placed.collect())
        }
        Sought::Area(..) => {
            let at = vouched.state().ok()?.version();
            let Keys::Read(held) = vouched.keys(at, &sought.window()?).ok()? else {
                return None;
            };
            let mails = held.iter().map(|(_, value)| {
                let posting = Posting::read(value)?;
                Some((MailPlace::Mail(posting.mail()), posting.into_dispatch()))
            });
            mails.collect()
        }
    }
}

/// The reply to a read that came out as `keys`, with `entries` making the
/// reply to what it read. A state behind the version read says nothing
/// of it.
fn read(keys: Keys, entries: impl FnOnce(Vec<(Vec<u8>, Vec<u8>)>) -> Reply) -> Option<Reply> {
    match keys {
        Keys::Read(read) => Some(entries(read)),
        Keys::Unreadable(Unreadable::Ahead { .. }) => None,
        Keys::Unreadable(unreadable) => Some(Reply::Refused(Abort::Unreadable(unreadable))),
        Keys::Misrouted(shard) => Some(Reply::Misrouted(shard)),
        _ => None,
    }
}

/// The proof `reply` holds, if it is one.
pub(crate) fn shown(reply: Reply) -> Option<Certified> {
    if let Reply::Certified(bytes) = reply {
        decode(&bytes)
    } else {
        None
    }
}

/// What `bytes`, a [`Reply::Certified`], hold.
pub(crate) fn decode(bytes: &[u8]) -> Option<Certified> {
    let mut reader = Reader::new(bytes);
    let certified = Certified::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    Some(certified)
}

/// What `bytes`, a [`Reply::Reshaped`], hold: what changes the span of
/// `shard`, each with the signatures of a quorum of `vouchers`, the
/// committee the registry records for it, in its domain; or `None` when
/// one does not check, or there are more than they can endorse.
pub(crate) fn reshaped(
    bytes: &[u8],
    shard: ShardId,
    vouchers: &Vouchers,
) -> Option<Vec<(Reshaping, Signatures)>> {
    let mut reader = Reader::new(bytes);
    let count = usize::try_from(reader.read::<u32>().ok()?).ok()?;
    if count > Annals::most_reshaped(vouchers.committee()) {
        return None;
    }
    let reshaped = (0..count)
        .map(|_| Consented::decode(&mut reader).ok()?.open(shard, vouchers))
        .collect::<Option<Vec<_>>>()?;
    reader.finish().ok()?;
    Some(reshaped)
}

/// What a client keeps to ask for proofs: which member to ask, and how far it saw each shard get.
#[derive(Debug, Default)]
pub(crate) struct Provers {
    /// The member to ask next for a proof of each shard's state.
    next: BTreeMap<ShardId, NodeId>,
    /// The newest version of each shard this client saw: one that a write
    /// of its own applied at, or that it read.
    floors: BTreeMap<ShardId, Version>,
}

impl Provers {
    /// The member of `committee` to ask for a proof of `shard`: `first`, if
    /// it sits there, unless one before proved nothing.
    pub(crate) fn member(
        &self,
        shard: ShardId,
        committee: &BTreeSet<NodeId>,
        first: Option<NodeId>,
    ) -> Option<NodeId> {
        let next = self.next.get(&shard).copied();
        let sits = |id: &NodeId| committee.contains(id);
        next.filter(sits)
            .or_else(|| first.filter(sits))
            .or_else(|| committee.first().copied())
    }

    /// Asks the member after `id` in `committee` next: `id` proved
    /// nothing.
    pub(crate) fn pass(&mut self, shard: ShardId, committee: &BTreeSet<NodeId>, id: NodeId) {
        let after = committee
            .range((Bound::Excluded(id), Bound::Unbounded))
            .next()
            .or_else(|| committee.first())
            .copied();
        if let Some(after) = after {
            let _previous: Option<NodeId> = self.next.insert(shard, after);
        }
    }

    /// The oldest version a transaction on `shard` may begin at, or a read
    /// of its newest values be of: the newest this client saw. Members are
    /// not equally far, so without it one asked after another could show
    /// an older state than the other did. A caller that watches a key and
    /// then reads it would take a value from before the watch, which a
    /// write in between does not break.
    pub(crate) fn floor(&self, shard: ShardId) -> Version {
        self.floors.get(&shard).copied().unwrap_or(Version::ZERO)
    }

    /// Notes that `shard` replied `reply`: a write that applied raises the
    /// floor, and so does the version a read was of.
    pub(crate) fn saw(&mut self, shard: ShardId, reply: &Reply) {
        if let Reply::Begun { at, .. } | Reply::Values(at, _) = reply {
            self.reach(shard, *at);
        }
        let (Reply::Applied(outcome) | Reply::Status(Status::Applied(outcome))) = reply else {
            return;
        };
        let at = match outcome {
            Outcome::Committed(at)
            | Outcome::Prepared { version: at, .. }
            | Outcome::Ran { at, .. }
            | Outcome::Graphed { at, .. }
            | Outcome::Pledged { at, .. } => *at,
            Outcome::Decided(at) | Outcome::Called { at, .. } => at.version(),
            Outcome::Aborted(_) | _ => return,
        };
        self.reach(shard, at);
    }

    /// Notes that `shard` got to `at`.
    pub(crate) fn reach(&mut self, shard: ShardId, at: Version) {
        let floor = self.floors.entry(shard).or_insert(at);
        *floor = (*floor).max(at);
    }
}

/// A ledger, its committee, and certificates of its state, for tests.
#[cfg(test)]
pub(crate) mod fixture {
    use oleaph_storage::Sure as _;
    use std::collections::BTreeMap;
    use std::num::NonZeroU64;

    use std::collections::BTreeSet;

    use oleaph_bft::dag::{
        Applied, Attested, Block, BlockHeader, Certificate as HeaderCertificate, Claims, Origin,
        Payload, Round,
    };
    use oleaph_bft::{Certified, Claim, Committee, Domain, Epoch, Ledger, Time, Vouchers};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_shard::{Shard, ShardState};
    use oleaph_storage::{Command, KvState, Retention, Version, WriteBatch};

    /// The domain the committee signs in.
    pub(crate) const DOMAIN: Domain = Domain::new([3; 32]);

    /// When the members attested the state, by their clocks.
    pub(crate) const ATTESTED: Time = Time::new(1_000_000_000_000);

    /// Member `member`'s key.
    pub(crate) fn key(member: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [member; 32])
    }

    /// Members 1 to 4, signing in [`DOMAIN`].
    pub(crate) fn vouchers() -> Vouchers {
        let members: BTreeMap<NodeId, _> = (1..=4)
            .map(|member| (NodeId::new(u64::from(member)), key(member).verifying_key()))
            .collect();
        Vouchers::new(Epoch::FIRST, Committee::new(members).unwrap(), DOMAIN)
    }

    /// `shard`'s ledger, which keeps one version behind its newest: `a`
    /// was put at versions 1 and 3, and `b` at version 2.
    pub(crate) fn ledger(shard: Shard) -> Ledger {
        ledger_after(shard, None)
    }

    /// [`ledger`], which then applied `last` from version 4 on.
    pub(crate) fn ledger_after(shard: Shard, last: impl IntoIterator<Item = Command>) -> Ledger {
        let mut kv = KvState::new(Retention::new(NonZeroU64::MIN));
        for (at, key, value) in [(1, "a", "1"), (2, "b", "2"), (3, "a", "3")] {
            let _applied = kv
                .apply(
                    Version::new(at),
                    Command::Kv(WriteBatch::new().put(key, value)),
                )
                .sure();
        }
        for (at, command) in (4..).zip(last) {
            let _applied = kv.apply(Version::new(at), command).sure();
        }
        Ledger::new(ShardState::new(shard, kv))
    }

    /// The word of each of `signers` that it applied `ledger` by `time`:
    /// the headers of blocks they sign in `domain`, which carry and
    /// refer to nothing.
    pub(crate) fn certificate(
        ledger: &Ledger,
        signers: impl IntoIterator<Item = (NodeId, SigningKey)>,
        domain: Domain,
        time: Time,
    ) -> HeaderCertificate {
        let applied = Applied::new(ledger.height(), ledger.attested());
        let none = BTreeSet::new();
        let blocks: Vec<Block> = signers
            .into_iter()
            .map(|(member, key)| {
                let origin = Origin::new(member, Epoch::FIRST, Round::FIRST, time);
                let said = Attested::new(applied, applied);
                let header = BlockHeader::new(origin, &none, Claims::NONE, Payload::Empty, said);
                Block::sign(&key, domain, header, none.clone())
            })
            .collect();
        HeaderCertificate::of(applied, &blocks)
    }

    /// A proof of `claim` from `ledger`, with the certificate that members
    /// 1 and 2 said they applied its state at `time`, and member 3 for a
    /// claim other shards act on.
    pub(crate) fn certified(ledger: &Ledger, claim: &Claim, time: Time) -> Certified {
        let settles = matches!(claim, Claim::Txn(_) | Claim::Taken(_));
        certified_by(if settles { 3 } else { 2 }, ledger, claim, time)
    }

    /// The same, on the word of the first `many` members.
    pub(crate) fn certified_by(many: u8, ledger: &Ledger, claim: &Claim, time: Time) -> Certified {
        let signers = (1..=many).map(|member| (NodeId::new(u64::from(member)), key(member)));
        let certificate = certificate(ledger, signers, DOMAIN, time);
        Certified::new(ledger.prove(claim).unwrap(), certificate)
    }

    /// `certified`, as a member sends it.
    pub(crate) fn encoded(certified: &Certified) -> Vec<u8> {
        let mut bytes = Vec::new();
        certified.encode(&mut bytes).unwrap();
        bytes
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use oleaph_bft::dag::Weight;
    use oleaph_bft::{Claim, Domain, Time, Vouchers};
    use oleaph_consensus::NodeId;
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{
        Abort, Command, End, Lifetime, Outcome, Quota, Span, Stored, Unreadable, Version,
        WriteBatch,
    };
    use oleaph_storage::{Deadline, Moments, Stamp};

    use oleaph_bft::{Consented, Division, Reshaping, Signatures};

    use super::fixture::{ATTESTED, DOMAIN, certified, encoded, key, ledger, vouchers};
    use super::{Annals, FRESHNESS, Provers, answer, decode, reshaped};
    use crate::remote::{Call, Reply, Status};
    use crate::terms::claim;
    use lara_graph::{Direction, EdgeLabel};
    use oleaph_graph::{GlobalVertexId, GraphRead, Neighbors, Refusal, Vgp};

    /// The keys before `m`.
    fn left() -> Shard {
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::new(1))
    }

    fn get(at: u64, key: &str) -> Call {
        Call::Get {
            at: Version::new(at),
            key: key.as_bytes().to_vec(),
        }
    }

    /// A scan from `start` to `end`.
    fn scan(at: u64, start: &str, end: End) -> Call {
        Call::Scan {
            at: Version::new(at),
            window: Span::new(start, end).unwrap().into(),
        }
    }

    /// The end of [`left`].
    fn within() -> End {
        End::Before(b"m".to_vec())
    }

    fn status() -> Call {
        Call::Status {
            ingress: [7; 32],
            expiry: u64::MAX,
        }
    }

    fn after(seconds: u64) -> Time {
        ATTESTED.after(Duration::from_secs(seconds))
    }

    /// What one member's proof answers to `call`, at `now`, above `floor`.
    fn proved(call: &Call, now: Time, floor: u64) -> Option<Reply> {
        let ledger = ledger(left());
        let certified = certified(&ledger, &claim(call)?, ATTESTED);
        let vouched = certified.open(&vouchers(), Weight::OneHonest).unwrap();
        answer(call, &vouched, now, Version::new(floor))
    }

    #[test]
    fn a_proof_answers_a_read_at_any_version_its_state_reads() {
        let value = |byte: &str| Some(Reply::Value(Some(byte.as_bytes().to_vec())));
        assert_eq!(proved(&get(3, "a"), after(60), 0), value("3"), "newest");
        assert_eq!(
            proved(&get(2, "a"), after(60), 0),
            value("1"),
            "older, however stale"
        );
        assert_eq!(
            proved(&get(3, "c"), after(0), 0),
            Some(Reply::Value(None)),
            "absent"
        );
        assert_eq!(
            proved(&scan(2, "", within()), after(0), 0),
            Some(Reply::Entries(vec![
                (b"a".to_vec(), b"1".to_vec()),
                (b"b".to_vec(), b"2".to_vec()),
            ])),
            "scan"
        );
        assert_eq!(
            proved(&get(4, "a"), after(0), 0),
            None,
            "the state is behind"
        );
        assert_eq!(
            proved(&get(1, "a"), after(0), 0),
            Some(Reply::Refused(Abort::Unreadable(Unreadable::Forgotten {
                at: Version::new(1),
                horizon: Version::new(2),
            }))),
            "forgotten"
        );
        assert_eq!(
            proved(&scan(3, "k", End::Unbounded), after(0), 0),
            Some(Reply::Misrouted(left())),
            "past the shard"
        );
    }

    #[test]
    fn a_begin_takes_a_fresh_state_no_older_than_its_writes() {
        let begun = Some(Reply::Begun {
            shard: left(),
            at: Version::new(3),
        });
        let fresh = FRESHNESS.as_secs();
        assert_eq!(proved(&Call::Begin, after(fresh), 3), begun, "fresh enough");
        assert_eq!(proved(&Call::Begin, after(fresh + 1), 0), None, "stale");
        assert_eq!(proved(&Call::Begin, after(0), 4), None, "behind its writes");
    }

    #[test]
    fn a_newest_value_takes_a_fresh_state_no_older_than_its_writes() {
        let latest = |key: &str| Call::Latest(vec![key.as_bytes().to_vec()], Quota::MOST);
        let fresh = FRESHNESS.as_secs();
        assert_eq!(
            proved(&latest("a"), after(fresh), 3),
            Some(Reply::Values(Version::new(3), vec![Some(b"3".to_vec())])),
            "the newest, at the state's version"
        );
        assert_eq!(
            proved(&latest("c"), after(0), 0),
            Some(Reply::Values(Version::new(3), vec![None])),
            "absent"
        );
        let stored = |key: &str| Call::Stored(key.as_bytes().to_vec());
        let three = Stored::new(b"3", Lifetime::Lasting).encode();
        assert_eq!(
            proved(&stored("a"), after(fresh), 3),
            Some(Reply::Values(Version::new(3), vec![Some(three)])),
            "with how long it lives"
        );
        assert_eq!(
            proved(&stored("c"), after(0), 0),
            Some(Reply::Values(Version::new(3), vec![None])),
            "absent, too"
        );
        assert_eq!(
            proved(&stored("z"), after(0), 0),
            Some(Reply::Misrouted(left())),
            "past the shard"
        );
        assert_eq!(proved(&stored("a"), after(fresh + 1), 0), None, "stale");
        assert_eq!(proved(&stored("a"), after(0), 4), None, "behind its writes");
        assert_eq!(proved(&latest("a"), after(fresh + 1), 0), None, "stale");
        assert_eq!(proved(&latest("a"), after(0), 4), None, "behind its writes");
        let two = Call::Latest(vec![b"a".to_vec(), b"b".to_vec()], Quota::MOST);
        assert_eq!(
            proved(&two, after(0), 0),
            Some(Reply::Values(
                Version::new(3),
                vec![Some(b"3".to_vec()), Some(b"2".to_vec())]
            )),
            "both of one state"
        );
    }

    #[test]
    fn a_newest_neighbor_read_takes_a_fresh_state_no_older_than_its_writes() {
        let vgp = Vgp::new(5);
        let read = Call::LatestGraph(GraphRead::Neighbors(Neighbors::new(
            GlobalVertexId::new(vgp, lara_graph::NodeId::new(0)),
            EdgeLabel::new(0),
            Direction::Outgoing,
        )));
        let fresh = FRESHNESS.as_secs();
        assert_eq!(
            proved(&read, after(fresh), 3),
            Some(Reply::Graph(Err(Refusal::Unheld(vgp)))),
            "a partition the shard does not hold, proved absent"
        );
        assert_eq!(proved(&read, after(fresh + 1), 0), None, "stale");
        assert_eq!(proved(&read, after(0), 4), None, "behind its writes");
    }

    #[test]
    fn a_pending_ingress_is_believed_only_of_a_fresh_state() {
        let fresh = FRESHNESS.as_secs();
        assert_eq!(
            proved(&status(), after(fresh), 0),
            Some(Reply::Status(Status::Pending)),
            "fresh"
        );
        assert_eq!(proved(&status(), after(fresh + 1), 0), None, "stale");
    }

    #[test]
    fn calls_no_proof_answers_get_none() {
        let ledger = ledger(left());
        let certified = certified(&ledger, &Claim::State, ATTESTED);
        let vouched = certified.open(&vouchers(), Weight::OneHonest).unwrap();
        let write = Call::Propose(Command::Kv(WriteBatch::new()));
        for call in [
            write,
            Call::Submit(Vec::new()),
            Call::Certified(Box::new(Call::Begin)),
        ] {
            assert_eq!(
                answer(&call, &vouched, ATTESTED, Version::ZERO),
                None,
                "{call:?}"
            );
        }
    }

    #[test]
    fn a_proof_reads_back_only_whole_and_only_for_its_committee() {
        let ledger = ledger(left());
        let certified = certified(&ledger, &Claim::State, ATTESTED);
        let bytes = encoded(&certified);
        assert_eq!(decode(&bytes), Some(certified.clone()), "round trip");
        assert_eq!(decode(&[bytes.clone(), vec![0]].concat()), None, "trailing");
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None, "cut short");
        let others = Vouchers::new(
            oleaph_bft::Epoch::FIRST,
            vouchers().committee().clone(),
            Domain::new([4; 32]),
        );
        assert!(
            certified.open(&others, Weight::OneHonest).is_err(),
            "another domain"
        );
    }

    fn members(ids: &[u64]) -> BTreeSet<NodeId> {
        ids.iter().copied().map(NodeId::new).collect()
    }

    #[test]
    fn a_member_that_proves_nothing_gives_way_to_the_next() {
        let shard = ShardId::new(5);
        let committee = members(&[1, 2, 3]);
        let mut provers = Provers::default();
        assert_eq!(
            provers.member(shard, &committee, None),
            Some(NodeId::new(1)),
            "first"
        );
        provers.pass(shard, &committee, NodeId::new(1));
        assert_eq!(
            provers.member(shard, &committee, None),
            Some(NodeId::new(2)),
            "next"
        );
        assert_eq!(
            provers.member(ShardId::new(6), &committee, None),
            Some(NodeId::new(1)),
            "each shard its own"
        );
        provers.pass(shard, &committee, NodeId::new(3));
        assert_eq!(
            provers.member(shard, &committee, None),
            Some(NodeId::new(1)),
            "round"
        );
        provers.pass(shard, &committee, NodeId::new(1));
        assert_eq!(
            provers.member(shard, &members(&[1, 3]), None),
            Some(NodeId::new(1)),
            "one no longer a member"
        );
        assert_eq!(provers.member(shard, &members(&[]), None), None, "no one");
        provers.pass(shard, &members(&[]), NodeId::new(1));
        assert_eq!(
            provers.member(shard, &committee, None),
            Some(NodeId::new(2)),
            "kept"
        );
    }

    #[test]
    fn the_node_the_client_runs_in_is_asked_first_if_it_sits_there() {
        let shard = ShardId::new(5);
        let committee = members(&[1, 2, 3]);
        let mut provers = Provers::default();
        let asked =
            |asking: &Provers, first| asking.member(shard, &committee, Some(NodeId::new(first)));
        assert_eq!(asked(&provers, 2), Some(NodeId::new(2)));
        assert_eq!(asked(&provers, 9), Some(NodeId::new(1)), "not a member");
        provers.pass(shard, &committee, NodeId::new(2));
        assert_eq!(
            asked(&provers, 2),
            Some(NodeId::new(3)),
            "it proved nothing"
        );
    }

    #[test]
    fn writes_that_applied_and_reads_raise_the_floor() {
        let shard = ShardId::new(5);
        let mut provers = Provers::default();
        assert_eq!(provers.floor(shard), Version::ZERO, "none yet");
        let committed = |at| Reply::Applied(Outcome::Committed(Version::new(at)));
        provers.saw(shard, &committed(5));
        assert_eq!(provers.floor(shard), Version::new(5), "committed");
        provers.saw(shard, &committed(3));
        assert_eq!(provers.floor(shard), Version::new(5), "never lower");
        let stamp = |at| Stamp::new(Version::new(at), Deadline::ZERO);
        provers.saw(
            shard,
            &Reply::Applied(Outcome::Prepared {
                version: Version::new(6),
                moments: Moments::past(Deadline::ZERO),
            }),
        );
        assert_eq!(provers.floor(shard), Version::new(6), "prepared");
        provers.saw(shard, &Reply::Applied(Outcome::Decided(stamp(7))));
        assert_eq!(provers.floor(shard), Version::new(7), "decided");
        let told = Reply::Status(Status::Applied(Outcome::Committed(Version::new(8))));
        provers.saw(shard, &told);
        assert_eq!(provers.floor(shard), Version::new(8), "told");
        let graphed = Outcome::Graphed {
            at: Version::new(9),
            answer: oleaph_graph::Answer::Applied(oleaph_graph::Applied::Linked),
        };
        provers.saw(shard, &Reply::Applied(graphed));
        assert_eq!(provers.floor(shard), Version::new(9), "a graph changed");
        provers.saw(shard, &Reply::Value(None));
        provers.saw(shard, &Reply::Status(Status::Pending));
        assert_eq!(provers.floor(shard), Version::new(9), "of no version");
        provers.saw(shard, &Reply::Values(Version::new(10), vec![None]));
        assert_eq!(provers.floor(shard), Version::new(10), "read");
        let begun = Reply::Begun {
            shard: Shard::first(),
            at: Version::new(11),
        };
        provers.saw(shard, &begun);
        assert_eq!(provers.floor(shard), Version::new(11), "begun");
        assert_eq!(provers.floor(ShardId::new(6)), Version::ZERO, "its shard's");
    }

    #[test]
    fn a_split_holds_when_a_quorum_of_the_committee_signs_it() {
        let heirs = vouchers().committee().clone();
        let division = Division::new(ShardId::new(40), Epoch::ZERO, "m", heirs);
        let division = Reshaping::Split(division);
        let signed = |members: &[u8]| {
            let statement = division.statement(DOMAIN);
            Signatures::new(members.iter().map(|member| {
                let id = NodeId::new(u64::from(*member));
                (id, key(*member).sign(&statement))
            }))
        };
        let told = |each: &[&Signatures]| {
            let mut bytes = u32::try_from(each.len()).unwrap().to_le_bytes().to_vec();
            for signatures in each {
                let consented = Consented::new(division.clone(), (*signatures).clone());
                consented.encode(&mut bytes).unwrap();
            }
            bytes
        };
        let quorum = signed(&[1, 2, 3]);
        let bytes = told(&[&quorum]);
        let read = |given: &[u8], shard| reshaped(given, ShardId::new(shard), &vouchers());
        let one = (division.clone(), quorum.clone());
        assert_eq!(read(&bytes, 40), Some(vec![one.clone()]), "a quorum's");
        assert_eq!(read(&bytes, 41), None, "another shard's");
        let few = signed(&[1, 2]);
        assert_eq!(read(&told(&[&few]), 40), None, "too few");
        assert_eq!(read(&told(&[&quorum, &few]), 40), None, "one too few");
        assert_eq!(read(&told(&[]), 40), Some(Vec::new()), "none known");
        let two = told(&[&quorum, &quorum]);
        assert_eq!(read(&two, 40), Some(vec![one.clone(), one]), "two");
        let most = Annals::most_reshaped(vouchers().committee());
        let read_of = |many| read(&told(&vec![&quorum; many]), 40).map(|read| read.len());
        assert_eq!(read_of(most), Some(most), "as many as they can endorse");
        assert_eq!(read_of(most.saturating_add(1)), None, "more");
        let longer = [bytes.as_slice(), &[0]].concat();
        assert_eq!(read(&longer, 40), None, "more after");
    }
}
