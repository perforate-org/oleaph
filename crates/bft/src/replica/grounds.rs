//! What a shard needs before it decides its part of a transaction across
//! shards: proofs, each certified by another shard's committee, that the
//! decision is the one two-phase commit makes.
//!
//! A coordinator of a transaction across BFT shards cannot be trusted:
//! it might tell the primary to commit before every part is prepared, or
//! tell a shard to commit or abort what the primary did not. So a shard
//! decides a part it holds prepared only on these grounds:
//!
//! - **At the primary**, aborting needs none: the primary's decision is
//!   the commit point, and nothing committed yet. Committing needs a
//!   proof that every other part the outline names is prepared, on the
//!   shard that holds it, with the same primary and outline.
//! - **Elsewhere**, committing needs a proof that the shard holding the
//!   primary key committed with the same outline. Aborting needs a proof
//!   that it aborted, or that it holds the transaction with another
//!   outline: a part prepared with another outline is not a part of the
//!   transaction there, which never commits this one.
//!
//! A part prepared stays prepared until it is decided on such grounds, so
//! a proof stays true once made, however old. A decision on a part the
//! shard does not hold prepared needs no grounds: the shard has decided
//! it already, or the decision only aborts, and a part prepared after it
//! locks nothing.
//!
//! The ledger checks the grounds as it applies a decision, against the
//! committees of [`Peers`], which every replica of the shard takes alike,
//! so that every one decides alike. Until a registry certifies the
//! committees of shards (P5c), the node's configuration names them. A
//! ledger asks for grounds only when its [`Grounding`] says so: until the
//! coordinator gathers them, and a transaction that also touches a CFT
//! shard, which proves nothing, has its own terms, a ledger takes the
//! coordinator's word, as a CFT shard does.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Decide, Decision, MAX_PARTS, PartDigest, Prepare, Primary, Standing, TxnId};

use super::certified::{Certified, Vouched};
use crate::block::{Order, SignedIngress};
use crate::committee::Vouchers;

/// The committees of the other shards whose proofs a shard believes.
///
/// Every replica of the shard must take the same, before it replays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peers {
    committees: BTreeMap<ShardId, Vouchers>,
}

impl Peers {
    /// No other shard's.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            committees: BTreeMap::new(),
        }
    }

    /// The same peers, and `shard`, whose committee and domain are
    /// `vouchers`, in place of whichever it had.
    #[must_use]
    pub fn with(mut self, shard: ShardId, vouchers: Vouchers) -> Self {
        drop(self.committees.insert(shard, vouchers));
        self
    }

    /// The proof of `certified`, if the committee of the shard it is from
    /// certified it.
    fn open<'certified>(&self, certified: &'certified Certified) -> Option<Vouched<'certified>> {
        let vouchers = self.committees.get(&certified.claimed())?;
        certified.open(vouchers).ok()
    }
}

/// What a shard decides a part it holds prepared on. Every replica of the
/// shard must take the same, before it replays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Grounding {
    /// The coordinator's word, as a CFT shard takes it.
    #[default]
    OnWord,
    /// Grounds alone, proofs that the committees of these peers certified.
    Proven(Peers),
}

impl Grounding {
    /// Whether `here`, a shard that holds `prepared` prepared, if
    /// anything, may take `decide` on `grounds`.
    pub(crate) fn check(
        &self,
        here: &Shard,
        prepared: Option<&Prepare>,
        decide: &Decide,
        grounds: &Grounds,
    ) -> Result<(), Ungrounded> {
        match self {
            Self::OnWord => Ok(()),
            Self::Proven(peers) => check(here, prepared, decide, grounds, peers),
        }
    }
}

/// The proofs that go with a decision: as many as its outline has parts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grounds {
    proofs: Vec<Certified>,
}

impl Grounds {
    /// `proofs`, unless there are more than an outline has parts.
    #[must_use]
    pub fn new(proofs: Vec<Certified>) -> Option<Self> {
        (proofs.len() <= MAX_PARTS).then_some(Self { proofs })
    }

    /// The order of `signed`, a decision, on these grounds.
    ///
    /// # Errors
    ///
    /// When a proof is too large for its prefix.
    pub fn order(&self, signed: SignedIngress) -> io::Result<Order> {
        let mut grounds = Vec::new();
        self.encode(&mut grounds)?;
        Ok(Order::Grounded(signed, grounds))
    }

    /// Writes the count of proofs, `u32`, then each.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let count = u32::try_from(self.proofs.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.proofs
            .iter()
            .try_for_each(|certified| certified.encode(out))
    }

    /// Reads what [`Grounds::encode`] wrote, all of `bytes`.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let count = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        if count > MAX_PARTS {
            return Err(DecodeError::Invalid);
        }
        let mut proofs = Vec::new();
        for _ in 0..count {
            proofs.push(Certified::decode(&mut reader)?);
        }
        reader.finish()?;
        Ok(Self { proofs })
    }

    /// Where `id` stands on each shard a proof is from, of the proofs the
    /// committees of `peers` certified.
    fn shown(&self, id: TxnId, peers: &Peers) -> Vec<(Shard, Standing)> {
        self.proofs
            .iter()
            .filter_map(|certified| {
                let vouched = peers.open(certified)?;
                let shard = vouched.state().ok()?.shard().clone();
                let standing = vouched.txn(id).ok()??;
                Some((shard, standing))
            })
            .collect()
    }
}

/// Why a shard does not decide a transaction as it was told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ungrounded {
    /// No proof shows this part of the outline prepared, with the same
    /// primary and outline: the primary does not commit.
    Unprepared(PartDigest),
    /// No proof shows the primary decided so, with the same outline.
    Undecided,
    /// The decision names another primary than the part was prepared
    /// with: it is not of this transaction.
    Elsewhere,
}

/// Whether `here`, a shard that holds `prepared` prepared, if anything,
/// may take `decide` on `grounds`, believing the committees of `peers`.
fn check(
    here: &Shard,
    prepared: Option<&Prepare>,
    decide: &Decide,
    grounds: &Grounds,
    peers: &Peers,
) -> Result<(), Ungrounded> {
    let Some(prepared) = prepared else {
        return Ok(());
    };
    let primary = prepared.primary();
    if decide.primary() != primary {
        return Err(Ungrounded::Elsewhere);
    }
    let decision = decide.decision();
    let outline = prepared.outline();
    let digest = outline.digest();
    let shown = grounds.shown(prepared.id(), peers);
    if holds(here, primary) {
        if decision == Decision::Abort {
            return Ok(());
        }
        let own = prepared.part().digest().ok();
        let missing = outline.parts().iter().find(|part| {
            Some(**part) != own
                && !shown
                    .iter()
                    .any(|(_, standing)| standing.shows_prepared(primary, digest, **part))
        });
        return missing.map_or(Ok(()), |part| Err(Ungrounded::Unprepared(*part)));
    }
    let grounded = shown.iter().any(|(shard, standing)| {
        holds(shard, primary) && standing.decides(primary, digest) == Some(decision)
    });
    if grounded {
        Ok(())
    } else {
        Err(Ungrounded::Undecided)
    }
}

/// Whether `shard` holds the primary key of `primary`.
fn holds(shard: &Shard, primary: &Primary) -> bool {
    shard.namespace() == primary.namespace() && shard.span().contains(primary.key())
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_shard::{Applied, Epoch, Shard, ShardId, ShardState};
    use oleaph_storage::{
        Command, Deadline, Decide, Decision, Draft, End, KvState, NamespaceId, Outcome, Outline,
        Part, Prepare, Primary, Span, TxnId, Version,
    };

    use super::{Grounding, Grounds, Peers, Ungrounded};
    use crate::attest::{Attestation, StateCertificate};
    use crate::block::{Block, Order, SignedIngress};
    use crate::committee::{Domain, Vouchers};
    use crate::fixture::{caller, committee, ingress, key};
    use crate::replica::{Certified, Ledger, Settled};
    use crate::view::{Time, View};
    use crate::vote::Justify;

    const ID: TxnId = TxnId::new(7);
    const DEADLINE: Deadline = Deadline::new(1_000);

    /// Shard 1 holds the keys before `m`, the primary key `a` among them;
    /// shard 2 the rest.
    fn shard(id: u64) -> Shard {
        let span = if id == 1 {
            Span::new("", End::Before(b"m".to_vec()))
        } else {
            Span::new("m", End::Unbounded)
        };
        Shard::new(
            NamespaceId::DEFAULT,
            ShardId::new(id),
            span.unwrap(),
            Epoch::ZERO,
        )
    }

    fn domain(id: u64) -> Domain {
        Domain::new([u8::try_from(id).unwrap(); 32])
    }

    /// The committees of both shards.
    fn peers() -> Peers {
        [1, 2].into_iter().fold(Peers::none(), |peers, id| {
            peers.with(ShardId::new(id), Vouchers::new(committee(), domain(id)))
        })
    }

    fn ledger(id: u64) -> Ledger {
        let state = ShardState::new(shard(id), KvState::default());
        Ledger::new(state).grounding(Grounding::Proven(peers()))
    }

    fn primary() -> Primary {
        Primary::new(NamespaceId::DEFAULT, "a")
    }

    /// The part that writes `key`.
    fn part(key: &str) -> Part {
        let mut draft = Draft::new(Version::new(0));
        draft.put(key, key);
        draft.into_part(NamespaceId::DEFAULT)
    }

    /// The outline of the parts that write `a` and `x`.
    fn outline() -> Outline {
        Outline::of([part("a").digest().unwrap(), part("x").digest().unwrap()]).unwrap()
    }

    /// `command` for shard `id`, signed by the tests' client, with nonce
    /// `nonce`, and `grounds`, if any.
    fn ordered(id: u64, command: &Command, nonce: u8, grounds: Option<&Grounds>) -> Vec<u8> {
        let payload = command.clone().encode().unwrap().payload().to_vec();
        let signed = SignedIngress::sign(&caller(), &shard(id), ingress(100, nonce, payload));
        grounds
            .map_or_else(
                || Order::Command(signed.clone()),
                |grounds| grounds.order(signed.clone()).unwrap(),
            )
            .encode()
    }

    /// What became of `command` alone in the next block of `ledger`.
    fn apply(ledger: &mut Ledger, command: Vec<u8>) -> Settled {
        let view = ledger.height().get().checked_add(1).unwrap();
        let block = Block::new(
            View::new(view),
            Justify::Genesis,
            Time::new(view),
            vec![command],
        );
        ledger.apply(&block).remove(0)
    }

    /// Prepares the part that writes `key` on shard `id` with `outline`.
    fn prepare(ledger: &mut Ledger, id: u64, key: &str, outline: Outline) {
        let prepare = Prepare::new(ID, primary(), DEADLINE, outline, part(key));
        let settled = apply(ledger, ordered(id, &Command::Prepare(prepare), 1, None));
        assert!(
            matches!(
                settled,
                Settled::Applied(Applied::Data(Outcome::Prepared(_)))
            ),
            "prepared: {settled:?}"
        );
    }

    fn decide(decision: Decision) -> Command {
        Command::Decide(Decide::new(ID, primary(), DEADLINE, decision))
    }

    /// The proof of where the transaction stands on `ledger`, of shard
    /// `id`, which nodes 1 and 2 attest.
    fn certified(ledger: &Ledger, id: u64) -> Certified {
        let attested = (ledger.height(), ledger.attested());
        let attestations = [1, 2].map(|node| {
            Attestation::sign(
                &key(node),
                domain(id),
                NodeId::new(node),
                attested,
                Time::new(1),
            )
        });
        let certificate = StateCertificate::of(attestations).unwrap();
        Certified::new(ledger.prove_txn(ID), certificate)
    }

    fn grounds(proofs: Vec<Certified>) -> Grounds {
        Grounds::new(proofs).unwrap()
    }

    fn committed(settled: &Settled) -> bool {
        matches!(
            settled,
            Settled::Applied(Applied::Data(Outcome::Committed(_)))
        )
    }

    #[test]
    fn the_primary_commits_once_every_part_is_shown_prepared() {
        let (mut here, mut there) = (ledger(1), ledger(2));
        prepare(&mut here, 1, "a", outline());
        let unprepared = Ungrounded::Unprepared(part("x").digest().unwrap());
        assert_eq!(
            apply(&mut here, ordered(1, &decide(Decision::Commit), 2, None)),
            Settled::Ungrounded(unprepared),
            "on no grounds"
        );
        let before = grounds(vec![certified(&there, 2)]);
        assert_eq!(
            apply(
                &mut here,
                ordered(1, &decide(Decision::Commit), 2, Some(&before))
            ),
            Settled::Ungrounded(unprepared),
            "before the other part is prepared"
        );
        prepare(&mut there, 2, "x", outline());
        let forged = grounds(vec![certified(&there, 1)]);
        assert_eq!(
            apply(
                &mut here,
                ordered(1, &decide(Decision::Commit), 2, Some(&forged))
            ),
            Settled::Ungrounded(unprepared),
            "certified by another shard's committee"
        );
        let shown = grounds(vec![certified(&there, 2)]);
        assert!(
            committed(&apply(
                &mut here,
                ordered(1, &decide(Decision::Commit), 2, Some(&shown))
            )),
            "the same ingress, once grounded"
        );
    }

    #[test]
    fn the_primary_aborts_on_no_grounds() {
        let mut here = ledger(1);
        prepare(&mut here, 1, "a", outline());
        let settled = apply(&mut here, ordered(1, &decide(Decision::Abort), 2, None));
        assert!(
            matches!(
                settled,
                Settled::Applied(Applied::Data(Outcome::Aborted(_)))
            ),
            "aborted: {settled:?}"
        );
    }

    #[test]
    fn another_shard_decides_as_the_primary_did() {
        let (mut primary, mut there) = (ledger(1), ledger(2));
        prepare(&mut primary, 1, "a", outline());
        prepare(&mut there, 2, "x", outline());
        for decision in [Decision::Commit, Decision::Abort] {
            assert_eq!(
                apply(&mut there, ordered(2, &decide(decision), 3, None)),
                Settled::Ungrounded(Ungrounded::Undecided),
                "{decision:?} before the primary decides"
            );
        }
        let prepared = grounds(vec![certified(&primary, 1)]);
        assert_eq!(
            apply(
                &mut there,
                ordered(2, &decide(Decision::Abort), 3, Some(&prepared))
            ),
            Settled::Ungrounded(Ungrounded::Undecided),
            "aborted while the primary holds it prepared alike"
        );
        let shown = grounds(vec![certified(&there, 2)]);
        let made = apply(
            &mut primary,
            ordered(1, &decide(Decision::Commit), 2, Some(&shown)),
        );
        assert!(committed(&made), "the primary commits");
        let decided = grounds(vec![certified(&primary, 1)]);
        assert_eq!(
            apply(
                &mut there,
                ordered(2, &decide(Decision::Abort), 3, Some(&decided))
            ),
            Settled::Ungrounded(Ungrounded::Undecided),
            "aborted once the primary committed"
        );
        assert!(
            committed(&apply(
                &mut there,
                ordered(2, &decide(Decision::Commit), 4, Some(&decided))
            )),
            "committed as the primary did"
        );
    }

    #[test]
    fn a_part_with_another_outline_aborts() {
        let (mut primary, mut there) = (ledger(1), ledger(2));
        prepare(&mut primary, 1, "a", Outline::alone(&part("a")).unwrap());
        prepare(&mut there, 2, "x", outline());
        let elsewhere = grounds(vec![certified(&primary, 1)]);
        assert_eq!(
            apply(
                &mut there,
                ordered(2, &decide(Decision::Commit), 3, Some(&elsewhere))
            ),
            Settled::Ungrounded(Ungrounded::Undecided),
            "not committed"
        );
        let settled = apply(
            &mut there,
            ordered(2, &decide(Decision::Abort), 3, Some(&elsewhere)),
        );
        assert!(
            matches!(
                settled,
                Settled::Applied(Applied::Data(Outcome::Aborted(_)))
            ),
            "aborted: {settled:?}"
        );
    }

    #[test]
    fn a_decision_names_the_primary_of_its_part() {
        let mut there = ledger(2);
        prepare(&mut there, 2, "x", outline());
        let other = Primary::new(NamespaceId::DEFAULT, "b");
        let decide = Command::Decide(Decide::new(ID, other, DEADLINE, Decision::Abort));
        assert_eq!(
            apply(&mut there, ordered(2, &decide, 3, None)),
            Settled::Ungrounded(Ungrounded::Elsewhere)
        );
    }

    #[test]
    fn a_ledger_may_take_the_coordinators_word() {
        let mut there = Ledger::new(ShardState::new(shard(2), KvState::default()));
        prepare(&mut there, 2, "x", outline());
        let settled = apply(&mut there, ordered(2, &decide(Decision::Commit), 3, None));
        assert!(committed(&settled), "committed: {settled:?}");
    }

    #[test]
    fn a_part_not_held_needs_no_grounds() {
        let mut there = ledger(2);
        let settled = apply(&mut there, ordered(2, &decide(Decision::Commit), 3, None));
        assert!(
            matches!(
                settled,
                Settled::Applied(Applied::Data(Outcome::Aborted(_)))
            ),
            "aborted, as nothing was prepared: {settled:?}"
        );
    }

    #[test]
    fn grounds_roundtrip_and_stay_bounded() {
        let ledger = ledger(2);
        let grounds = grounds(vec![certified(&ledger, 2), certified(&ledger, 2)]);
        let Order::Grounded(_, bytes) = grounds.order(signed()).unwrap() else {
            panic!("grounded");
        };
        assert_eq!(Grounds::decode(&bytes), Ok(grounds), "round trip");
        let mut more = bytes;
        more.push(0);
        assert!(Grounds::decode(&more).is_err(), "bytes after");
        let proof = certified(&ledger, 2);
        let counted = |count: usize| {
            let mut encoded = u32::try_from(count).unwrap().to_le_bytes().to_vec();
            for _ in 0..count {
                proof.encode(&mut encoded).unwrap();
            }
            Grounds::decode(&encoded)
        };
        assert!(counted(super::MAX_PARTS).is_ok(), "as many as parts");
        assert!(counted(super::MAX_PARTS + 1).is_err(), "too many");
        let all = super::MAX_PARTS;
        assert!(
            Grounds::new(vec![certified(&ledger, 2); all]).is_some(),
            "as many as parts"
        );
        assert!(
            Grounds::new(vec![certified(&ledger, 2); all + 1]).is_none(),
            "more"
        );
    }

    fn signed() -> SignedIngress {
        SignedIngress::sign(&caller(), &shard(2), ingress(100, 1, Vec::new()))
    }
}
