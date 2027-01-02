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
//!   shard that holds it, with the same primary and outline, before the
//!   moment the coordinator says to commit past.
//! - **Elsewhere**, committing needs a proof that the shard holding the
//!   primary key committed with the same outline, at the moment the
//!   coordinator says. Aborting needs a proof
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
//! committees of the [`Peers`](crate::Peers) its shard's
//! [`Terms`](crate::Terms) name, which are part of its state, so that
//! every replica decides alike. It asks for grounds only when the terms
//! say so: a shard takes the coordinator's word until its committee
//! amends them to prove, and for a transaction whose primary is in a
//! space it is let mix with, which proves nothing.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::Shard;
use oleaph_storage::{
    Ahead, Command, Deadline, Decide, Decision, FieldedState, MAX_PARTS, PartDigest, Prepare,
    Primary, SpaceId, Stage, Standing, TxnId,
};

use crate::committee::Weight;
use crate::order::{Order, SignedIngress};
use crate::replica::certified::{Certified, Vouched};
use crate::replica::terms::{Peers, Taking, Terms};

/// Whether `here`, a shard that holds `prepared` prepared, if anything,
/// may take `decide` on `grounds`, on its `terms`.
pub(crate) fn check(
    here: &Shard,
    terms: &Terms,
    prepared: Option<&Prepare>,
    decide: &Decide,
    grounds: &Grounds,
) -> Result<(), Ungrounded> {
    let Some(prepared) = prepared else {
        return Ok(());
    };
    match terms.taking(prepared.primary().space()) {
        Taking::OnWord => Ok(()),
        Taking::Proven(peers) => prove(here, prepared, decide, grounds, peers),
    }
}

/// Whether `decide` aborts, at its primary, which `here` holds, a transaction
/// across shards whose deadline passed by `now`, or which is decided already in
/// `kv`, the state of `here`: whoever runs into its locks may, so that none
/// holds them for good once its coordinator is gone.
pub(crate) fn frees((here, kv): (&Shard, &FieldedState), decide: &Decide, now: Deadline) -> bool {
    let primary = decide.primary();
    let is_primary = here.space() == primary.space() && here.keys().contains(primary.key());
    let prepared = kv.prepared(decide.id());
    let is_over = prepared.is_some_and(|prepared| prepared.deadline().has_passed(now))
        || kv.decided(decide.id()).is_some();
    decide.decision() == Decision::Abort && is_primary && is_over
}

/// Whether a shard on `terms` can come to know how a transaction ends that
/// another shard decides, one of `space`: it takes that space's
/// word, or a peer that holds keys of it could prove it. A part prepared
/// for any other would hold its locks for good, as no proof of its end is
/// ever believed.
pub(crate) fn hears(terms: &Terms, space: SpaceId) -> bool {
    match terms.taking(space) {
        Taking::OnWord => true,
        Taking::Proven(peers) => peers.keep(space),
    }
}

/// The proof of `certified`, if a quorum of the committee `peers` name for
/// the shard it is from certified it: that committee may have been
/// succeeded, for all the ledger knows.
pub(super) fn open<'certified>(
    peers: &Peers,
    certified: &'certified Certified,
) -> Option<Vouched<'certified>> {
    let vouchers = peers.of(certified.claimed())?;
    certified.open(vouchers, Weight::Quorum).ok()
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

    /// Its proofs, then those of `more`, unless [`Grounds::new`] takes no
    /// such many.
    #[must_use]
    pub fn and(mut self, more: Self) -> Option<Self> {
        self.proofs.extend(more.proofs);
        Self::new(self.proofs)
    }

    /// The proofs, in the order they came.
    pub(crate) fn proofs(&self) -> &[Certified] {
        &self.proofs
    }

    /// The order of `signed`, a decision, or a command a shard's rules take
    /// on proofs, on these grounds.
    ///
    /// # Errors
    ///
    /// When a proof is too large for its prefix.
    pub fn order(&self, signed: SignedIngress) -> io::Result<Order> {
        Ok(Order::Grounded(signed, self.bytes()?))
    }

    /// The order of `signed`, a step of an import, on these grounds: a
    /// settle needs them, any other step none.
    ///
    /// # Errors
    ///
    /// When a proof is too large for its prefix.
    pub fn import(&self, signed: SignedIngress) -> io::Result<Order> {
        Ok(Order::Import(signed, self.bytes()?))
    }

    /// What [`Grounds::encode`] writes.
    fn bytes(&self) -> io::Result<Vec<u8>> {
        let mut grounds = Vec::new();
        self.encode(&mut grounds)?;
        Ok(grounds)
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
                let vouched = open(peers, certified)?;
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
    /// The decision would commit at a moment this part of the outline does
    /// not admit: its shard may have answered a read as of it already, or a
    /// value the part read may have expired by then.
    Untimely(PartDigest),
    /// No proof shows the primary decided so, with the same outline.
    Undecided,
    /// No proof shows that the shard which knows the answer or the message a
    /// handler takes prepared its part of the handler's call.
    Unheard,
    /// The decision names another primary than the part was prepared
    /// with: it is not of this transaction.
    Elsewhere,
}

/// `command`, unless it is a part of a transaction that a shard which is
/// `here`, on its `terms`, may not prepare ([`prepares`]).
///
/// # Errors
///
/// As [`prepares`].
pub(crate) fn heard(
    on: (&Shard, &Terms),
    command: Command,
    grounds: &Grounds,
) -> Result<Command, Ungrounded> {
    let Command::Ahead(ahead) = command else {
        return Ok(command);
    };
    prepares(on, *ahead, grounds).map(|ahead| Command::Ahead(Box::new(ahead)))
}

/// `ahead`, if a shard that is `here`, on its `terms`, may prepare its part.
///
/// When it is of a handler that takes an answer another shard awaits, or a
/// message another was brought, that one, which holds the handler's first
/// key, alone knows what the handler takes: `here`
/// prepares a part only once `grounds` show that one's prepared, and only
/// with the same outline. So it is of a call that says what it was answered, and
/// of one that is to take the place of a part prepared before, as the shard that
/// decides never commits that from then on. A shard whose terms take a coordinator's word
/// prepares none: that word is not enough for what an app is told.
///
/// # Errors
///
/// [`Ungrounded::Unheard`] when nothing shows so.
fn prepares(
    (here, terms): (&Shard, &Terms),
    ahead: Ahead,
    grounds: &Grounds,
) -> Result<Ahead, Ungrounded> {
    let call = ahead.call();
    if !call.is_by_shard() && call.answers().is_none() && ahead.turn() == 0 {
        return Ok(ahead);
    }
    let first = Primary::new(here.space(), ahead.call().home());
    if holds(here, &first) {
        return Ok(ahead);
    }
    let Taking::Proven(peers) = terms.taking(here.space()) else {
        return Err(Ungrounded::Unheard);
    };
    let shown = grounds.shown(ahead.id(), peers);
    let prepared = shown.iter().find_map(|(shard, standing)| {
        let outline = match standing.stage() {
            Stage::Prepared { outline, .. } => outline,
            Stage::Decided { .. } | _ => return None,
        };
        holds(shard, &first).then_some((standing.primary(), outline))
    });
    let beside = prepared.and_then(|(primary, outline)| ahead.beside(primary, outline));
    beside.ok_or(Ungrounded::Unheard)
}

/// Whether `here`, a shard that holds `prepared` prepared, may take
/// `decide` on `grounds`, believing the committees of `peers`.
fn prove(
    here: &Shard,
    prepared: &Prepare,
    decide: &Decide,
    grounds: &Grounds,
    peers: &Peers,
) -> Result<(), Ungrounded> {
    let primary = prepared.primary();
    if decide.primary() != primary {
        return Err(Ungrounded::Elsewhere);
    }
    let decision = decide.decision();
    let outline = prepared.outline();
    let digest = outline.digest();
    let mine = (digest, prepared.turn());
    let shown = grounds.shown(prepared.id(), peers);
    if holds(here, primary) {
        let moments = match decision {
            Decision::Abort => return Ok(()),
            Decision::Commit(moments) => moments,
            // Only the primary itself says when it committed.
            Decision::Committed(_) | _ => return Err(Ungrounded::Undecided),
        };
        let own = prepared.part().digest().ok();
        let others = outline.parts().iter().filter(|part| Some(**part) != own);
        for part in others {
            let admits = shown
                .iter()
                .find_map(|(_, standing)| standing.moments(primary, digest, *part))
                .ok_or(Ungrounded::Unprepared(*part))?;
            if !moments.lie_in(admits) {
                return Err(Ungrounded::Untimely(*part));
            }
        }
        return Ok(());
    }
    let grounded = shown.iter().any(|(shard, standing)| {
        holds(shard, primary) && standing.decides(primary, mine) == Some(decision)
    });
    if grounded {
        Ok(())
    } else {
        Err(Ungrounded::Undecided)
    }
}

/// Whether `shard` holds the primary key of `primary`.
fn holds(shard: &Shard, primary: &Primary) -> bool {
    primary.elsewhere(shard.space(), shard.keys()).is_none()
}

#[cfg(test)]
mod tests {

    use oleaph_shard::{Applied, Shard, ShardId, ShardState};
    use oleaph_storage::{
        Abort, Ahead, Call, Claim, Command, Deadline, Decide, Decision, Digest, Draft, KvState,
        Lifetime, Moments, Outcome, Outline, Part, Prepare, Primary, Scout, SpaceId, TxnId,
        Version, WriteBatch,
    };

    use super::{Grounds, Ungrounded, hears};
    use crate::fixture::{caller, ingress, kept, vouchers};
    use crate::order::{Order, SignedIngress};
    use crate::replica::certified::Claim as Shown;
    use crate::replica::rules::fixture::{
        apply, awaited_for, controlling, install, proving, shop, side, signed_for, vouched,
    };
    use crate::replica::terms::{Peers, Setting, Terms};
    use crate::replica::{Certified, Ledger, Settled};

    const ID: TxnId = TxnId::new(7);
    const DEADLINE: Deadline = Deadline::from_millis(1_000);

    /// Where shard 2 starts, among the keys of an app.
    const HALF: &[u8] = b"app/shop/m";

    /// Shard 1 holds the primary key `a`; shard 2 the rest.
    fn shard(id: u64) -> Shard {
        side(HALF, id)
    }

    fn ledger(id: u64) -> Ledger {
        let state = ShardState::new(shard(id), KvState::default());
        Ledger::new(state).on(proving())
    }

    fn primary() -> Primary {
        Primary::new(SpaceId::DEFAULT, "a")
    }

    /// The part that writes `key`.
    fn part(key: &str) -> Part {
        let mut draft = Draft::new(Version::new(0));
        draft.put(key, key);
        draft.into_part(SpaceId::DEFAULT)
    }

    /// The outline of the parts that write `a` and `x`.
    fn outline() -> Outline {
        Outline::of([part("a").digest().unwrap(), part("x").digest().unwrap()]).unwrap()
    }

    /// `command` for shard `id`, signed by the tests' client, with nonce
    /// `nonce`, and `grounds`, if any.
    fn ordered(id: u64, command: &Command, nonce: u8, grounds: Option<&Grounds>) -> Vec<u8> {
        let signed = signed_for(&shard(id), command, nonce);
        grounds
            .map_or_else(
                || Order::Command(signed.clone()),
                |grounds| grounds.order(signed.clone()).unwrap(),
            )
            .encode()
    }

    /// Prepares the part that writes `key` on shard `id` with `outline`.
    fn prepare(ledger: &mut Ledger, id: u64, key: &str, outline: Outline) {
        let prepare = Prepare::new(ID, primary(), DEADLINE, outline, part(key));
        let settled = apply(ledger, ordered(id, &Command::Prepare(prepare), 1, None));
        assert!(
            matches!(
                settled,
                Settled::Applied(Applied::Data(Outcome::Prepared { .. }))
            ),
            "prepared: {settled:?}"
        );
    }

    /// What the primary is told: to commit past the parts, prepared at 0.
    const COMMIT: Decision = Decision::Commit(Moments::since(Deadline::from_millis(1)));

    /// How the primary then committed, as the other shard is told.
    const COMMITTED: Decision = Decision::Committed(Deadline::from_millis(1));

    fn decide(decision: Decision) -> Command {
        Command::Decide(Decide::new(ID, primary(), DEADLINE, decision))
    }

    /// The proof of where the transaction stands on `ledger`, of shard
    /// `id`, which nodes 1 and 2 say they applied.
    fn certified(ledger: &Ledger, id: u64) -> Certified {
        vouched(ledger, id, ledger.prove(&Shown::Txn(ID)).unwrap())
    }

    fn grounds(proofs: Vec<Certified>) -> Grounds {
        Grounds::new(proofs).unwrap()
    }

    fn committed(settled: &Settled) -> bool {
        matches!(
            settled,
            Settled::Applied(Applied::Data(Outcome::Decided(_)))
        )
    }

    #[test]
    fn a_shard_hears_of_transactions_decided_where_it_believes_a_proof() {
        let space = SpaceId::new;
        let on_word = Terms::first().with(Setting::Mix(space(3)));
        assert!(hears(&on_word, space(9)), "on the word of any");
        let alone = on_word.with(Setting::Prove);
        assert!(hears(&alone, space(3)), "mixed");
        assert!(!hears(&alone, space(9)), "of a stranger");
        let peers = Peers::none().with(ShardId::new(41), vouchers());
        assert!(!peers.keep(space(5)), "of no known space");
        let peer = Setting::Peer(ShardId::new(41), space(5), vouchers());
        let acquainted = alone.with(peer);
        assert!(hears(&acquainted, space(5)), "of a peer");
        assert!(!hears(&acquainted, space(9)), "of no peer");
    }

    #[test]
    fn a_shard_that_believes_no_proof_of_the_primary_prepares_nothing() {
        let state = ShardState::new(shard(2), KvState::default());
        let mut stranger = Ledger::new(state).on(Terms::first().with(Setting::Prove));
        let prepare = Prepare::new(ID, primary(), DEADLINE, outline(), part("x"));
        let unheard = Outcome::Aborted(Abort::Unheard(SpaceId::DEFAULT));
        assert_eq!(
            apply(
                &mut stranger,
                ordered(2, &Command::Prepare(prepare), 1, None)
            ),
            Settled::Applied(Applied::Data(unheard)),
        );
        let write = Command::Kv(WriteBatch::new().put("x", "1"));
        assert!(
            matches!(
                apply(&mut stranger, ordered(2, &write, 2, None)),
                Settled::Applied(Applied::Data(Outcome::Committed(_)))
            ),
            "it locked nothing"
        );
    }

    #[test]
    fn the_primary_commits_once_every_part_is_shown_prepared() {
        let (mut here, mut there) = (ledger(1), ledger(2));
        prepare(&mut here, 1, "a", outline());
        let unprepared = Ungrounded::Unprepared(part("x").digest().unwrap());
        assert_eq!(
            apply(&mut here, ordered(1, &decide(COMMIT), 2, None)),
            Settled::Ungrounded(unprepared),
            "on no grounds"
        );
        let before = grounds(vec![certified(&there, 2)]);
        assert_eq!(
            apply(&mut here, ordered(1, &decide(COMMIT), 2, Some(&before))),
            Settled::Ungrounded(unprepared),
            "before the other part is prepared"
        );
        prepare(&mut there, 2, "x", outline());
        let forged = grounds(vec![certified(&there, 1)]);
        assert_eq!(
            apply(&mut here, ordered(1, &decide(COMMIT), 2, Some(&forged))),
            Settled::Ungrounded(unprepared),
            "certified by another shard's committee"
        );
        let shown = grounds(vec![certified(&there, 2)]);
        let early = decide(Decision::Commit(Moments::since(Deadline::ZERO)));
        assert_eq!(
            apply(&mut here, ordered(1, &early, 2, Some(&shown))),
            Settled::Ungrounded(Ungrounded::Untimely(part("x").digest().unwrap())),
            "not past the other part"
        );
        assert_eq!(
            apply(&mut here, ordered(1, &decide(COMMITTED), 2, Some(&shown))),
            Settled::Ungrounded(Ungrounded::Undecided),
            "the primary is not told when it committed"
        );
        assert!(
            committed(&apply(
                &mut here,
                ordered(1, &decide(COMMIT), 2, Some(&shown))
            )),
            "the same ingress, once grounded"
        );
    }

    #[test]
    fn the_primary_commits_no_later_than_another_part_admits() {
        let (mut here, mut there) = (ledger(1), ledger(2));
        let expires = Deadline::from_millis(5);
        let session = WriteBatch::new().put_for("s", "1", Lifetime::Until(expires));
        let opened = apply(&mut there, ordered(2, &Command::Kv(session), 2, None));
        let Settled::Applied(Applied::Data(Outcome::Committed(version))) = opened else {
            panic!("{opened:?}");
        };
        let mut draft = Draft::new(version);
        draft.note_read(b"s");
        draft.put("x", "x");
        let reading = draft.into_part(SpaceId::DEFAULT);
        let digest = reading.digest().unwrap();
        let outline = Outline::of([part("a").digest().unwrap(), digest]).unwrap();
        prepare(&mut here, 1, "a", outline.clone());
        let prepare = Prepare::new(ID, primary(), DEADLINE, outline, reading);
        let _prepared = apply(&mut there, ordered(2, &Command::Prepare(prepare), 1, None));
        let shown = grounds(vec![certified(&there, 2)]);
        let any = Moments::since(Deadline::from_millis(1));
        assert_eq!(
            apply(
                &mut here,
                ordered(1, &decide(Decision::Commit(any)), 2, Some(&shown))
            ),
            Settled::Ungrounded(Ungrounded::Untimely(digest)),
            "its coordinator does not say that s expires"
        );
        let told = decide(Decision::Commit(any.until(expires)));
        assert!(committed(&apply(
            &mut here,
            ordered(1, &told, 2, Some(&shown))
        )));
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
        for decision in [COMMITTED, Decision::Abort] {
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
        let made = apply(&mut primary, ordered(1, &decide(COMMIT), 2, Some(&shown)));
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
        for other in [Decision::Committed(Deadline::from_millis(2)), COMMIT] {
            assert_eq!(
                apply(&mut there, ordered(2, &decide(other), 3, Some(&decided))),
                Settled::Ungrounded(Ungrounded::Undecided),
                "{other:?}, not as the primary committed"
            );
        }
        assert!(
            committed(&apply(
                &mut there,
                ordered(2, &decide(COMMITTED), 4, Some(&decided))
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
                ordered(2, &decide(COMMITTED), 3, Some(&elsewhere))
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
        let other = Primary::new(SpaceId::DEFAULT, "b");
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
        let settled = apply(&mut there, ordered(2, &decide(COMMITTED), 3, None));
        assert!(committed(&settled), "committed: {settled:?}");
    }

    #[test]
    fn a_space_let_mix_is_taken_on_word() {
        let state = ShardState::new(shard(2), KvState::default());
        let mixed = proving().with(Setting::Mix(SpaceId::DEFAULT));
        let mut there = Ledger::new(state).on(mixed);
        prepare(&mut there, 2, "x", outline());
        let settled = apply(&mut there, ordered(2, &decide(COMMITTED), 3, None));
        assert!(committed(&settled), "committed: {settled:?}");
    }

    #[test]
    fn a_part_not_held_needs_no_grounds() {
        let mut there = ledger(2);
        let settled = apply(&mut there, ordered(2, &decide(COMMITTED), 3, None));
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
        SignedIngress::sign(&caller(), &kept(&shard(2)), ingress(100, 1, Vec::new()))
    }

    /// Shard `id`, on which the tests' client installed the app.
    fn with_app(id: u64) -> Ledger {
        let state = ShardState::new(shard(id), KvState::default());
        let mut ledger = Ledger::new(state).on(controlling(proving()));
        let installed = apply(&mut ledger, ordered(id, &install(), 1, None));
        assert!(matches!(installed, Settled::Applied(_)), "{installed:?}");
        ledger
    }

    /// The first phase, on shard `id`, of a call that writes `said` on each
    /// shard: it adds to `count` on shard 1, which its coordinator claims
    /// held `count`, and writes `said` on shard 2.
    fn ahead(id: u64, count: Option<&str>) -> Command {
        let args = vec![b"hi".to_vec()];
        let call = Call::app(shop(), b"note".to_vec(), Vec::new(), args);
        let mut read = Scout::default();
        read.read(COUNT.to_vec(), count.map(Into::into));
        let release = Digest::component(b"asks").into();
        let ran = (release, Deadline::from_millis(1));
        let spans = [1, 2].map(|each| (shard(each).keys().clone(), Version::new(1)));
        let made = (SpaceId::DEFAULT, call);
        let claim = Claim::new(made, ran, read, spans.to_vec()).unwrap();
        let place = usize::try_from(id).unwrap().checked_sub(1).unwrap();
        let ahead = Ahead::new((ID, counted(), DEADLINE), claim, place);
        Command::Ahead(Box::new(ahead.unwrap()))
    }

    const COUNT: &[u8] = b"app/shop/count";

    fn counted() -> Primary {
        Primary::new(SpaceId::DEFAULT, COUNT)
    }

    /// Whether shard `id` prepares what [`ahead`] asks of it.
    fn prepares(ledger: &mut Ledger, id: u64, count: Option<&str>) -> bool {
        let settled = apply(ledger, ordered(id, &ahead(id, count), 2, None));
        matches!(
            settled,
            Settled::Applied(Applied::Data(Outcome::Prepared { .. }))
        )
    }

    #[test]
    fn a_call_commits_on_the_shards_that_ran_it_on_one_claim() {
        let decided = |decision| Command::Decide(Decide::new(ID, counted(), DEADLINE, decision));
        for (told, commits) in [(None, true), (Some(".."), false)] {
            let (mut here, mut there) = (with_app(1), with_app(2));
            assert!(prepares(&mut here, 1, None));
            // Shard 2 cannot tell what the count of shard 1 is.
            assert!(prepares(&mut there, 2, told));
            let shown = grounds(vec![certified(&there, 2)]);
            let commit = ordered(1, &decided(COMMIT), 3, Some(&shown));
            let settled = apply(&mut here, commit);
            assert_eq!(committed(&settled), commits, "{settled:?}");
            assert_eq!(matches!(settled, Settled::Ungrounded(_)), !commits);
            let primary = grounds(vec![certified(&here, 1)]);
            let follow = ordered(2, &decided(COMMITTED), 3, Some(&primary));
            assert_eq!(committed(&apply(&mut there, follow)), commits);
            let value = |ledger: &Ledger, key: &[u8]| ledger.kv().get(key).unwrap().is_some();
            assert_eq!(value(&here, COUNT), commits);
            assert_eq!(value(&there, b"app/shop/said"), commits);
        }
        assert!(!prepares(&mut with_app(1), 1, Some("..")), "its own count");
    }

    #[test]
    fn a_call_across_shards_waits_for_one_that_awaits_an_answer() {
        let awaiting = |steps: &str| {
            let mut ledger = with_app(1);
            let args = vec![steps.as_bytes().to_vec()];
            let keys = vec![b"count".to_vec()];
            let call = Command::Call(Call::app(shop(), b"steps".to_vec(), keys, args));
            let signed = awaited_for(&shard(1), &call, 5);
            let settled = apply(&mut ledger, Order::Command(signed).encode());
            assert_eq!(settled, Settled::Awaiting);
            ledger
        };
        let mut ledger = awaiting("write count, pay");
        let settled = apply(&mut ledger, ordered(1, &ahead(1, None), 2, None));
        let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
        assert_eq!(settled, crowded);
        assert!(prepares(&mut awaiting("write count, look"), 1, None));
    }
}
