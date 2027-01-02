//! Deciding transactions across shards that left a lock behind: whoever
//! runs into one asks the primary how the transaction came out, and tells
//! the shard. Past the lock's deadline its coordinator gave up, so the
//! primary is made to abort it when it never decided.

use futures_util::future::join_all;
use oleaph_meta::Assurance;
use oleaph_shard::ShardId;
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decided, Decision, Fate, Lock, Outcome, TxnId,
};

use std::time::Duration;

#[cfg(feature = "bft")]
use oleaph_storage::Stage;

use crate::remote::{Call, Progress, Reply, Status};
use crate::shards::Shards;

/// What became of the transaction that holds `lock`, as its primary tells
/// without deciding it: `None` when it did not tell.
async fn fate(shards: &impl Shards, lock: &Lock) -> Option<Fate> {
    let space = lock.primary().space();
    let primary = shards.locate(space, lock.primary().key())?;
    if shards.assurance(space) != Some(Assurance::Cft) {
        #[cfg(feature = "bft")]
        return proved(shards, primary, lock).await;
        // Without Byzantine fault tolerant shards, none proves anything.
        #[cfg(not(feature = "bft"))]
        return None;
    }
    let reply = shards.call(primary, Call::Fate(lock.clone())).await?;
    if let Reply::Fate(fate) = reply {
        return Some(fate);
    }
    if let Reply::Refused(abort) = reply {
        let _resolved: bool = resolve_expired(shards, primary, &abort).await;
    }
    None
}

/// [`fate`] at the Byzantine fault tolerant shard `primary`, as one of its
/// members proves it: a little behind, at times.
#[cfg(feature = "bft")]
async fn proved(shards: &impl Shards, primary: ShardId, lock: &Lock) -> Option<Fate> {
    let stands = shards.call(primary, Call::Txn(lock.id(), Progress::Any));
    let Reply::Certified(proof) = stands.await? else {
        return None;
    };
    let standing = crate::proved::decode(&proof)?.claimed_txn(lock.id())?;
    if standing.primary() != lock.primary() {
        return None;
    }
    Some(match standing.stage() {
        Stage::Decided { decided, .. } => Fate::Decided(decided),
        Stage::Prepared { .. } | _ => Fate::Open,
    })
}

/// What became of the transaction that holds `lock` on `shard`, which is
/// told if its primary decided it already.
pub(crate) async fn settle(shards: &impl Shards, shard: ShardId, lock: &Lock) -> Option<Fate> {
    let fate = fate(shards, lock).await?;
    if let Fate::Decided(decided) = fate {
        tell(shards, shard, lock, decided).await;
    }
    Some(fate)
}

/// Tells `shard`, which `lock` is on, that the primary `decided` the
/// transaction so.
async fn tell(shards: &impl Shards, shard: ShardId, lock: &Lock, decided: Decided) {
    let space = lock.primary().space();
    let Some(at) = shards.locate(space, lock.primary().key()) else {
        return;
    };
    let outcome = lock.decided(decision(decided));
    let at = [at];
    let witnesses = proving(shards.assurance(space), &at);
    let _decided: Option<Decided> = decide(shards, shard, outcome, witnesses).await;
}

/// Decides the transaction that holds `lock` on `shard` as its primary did,
/// aborted there first if it never was.
///
/// The primary's log orders that abort and its coordinator's commit, so
/// whichever came first stands. When the client knows no shards of the
/// primary's space, the lock is left.
pub async fn resolve(shards: &impl Shards, shard: ShardId, lock: &Lock) {
    // The shard decides as the primary did.
    if let Some(decided) = end(shards, lock).await {
        tell(shards, shard, lock, decided).await;
    }
}

/// How the transaction that holds `lock` came out, which its primary aborts
/// where it was not decided yet: `None` when that did not say.
pub(crate) async fn end(shards: &impl Shards, lock: &Lock) -> Option<Decided> {
    let primary = lock.primary();
    let primary = shards.locate(primary.space(), primary.key())?;
    // The primary aborts on no grounds.
    let abort = lock.decided(Decision::Abort);
    decide(shards, primary, abort, &[]).await
}

/// The lock that `abort` ran into, if it ran into one past its deadline at
/// `now`.
fn expired(abort: &Abort, now: Deadline) -> Option<Lock> {
    Lock::in_the_way(abort).filter(|lock| lock.deadline().has_passed(now))
}

/// Resolves the transaction whose lock `abort` ran into on `shard`, when
/// its deadline passed; whether it did.
pub async fn resolve_expired(shards: &impl Shards, shard: ShardId, abort: &Abort) -> bool {
    let Some(lock) = expired(abort, shards.now()) else {
        return false;
    };
    resolve(shards, shard, &lock).await;
    true
}

/// Clears the lock that `abort` ran into on `shard`, if it ran into one that
/// can be: its transaction was decided and the shard not told, or its
/// deadline passed.
pub(crate) async fn clear(shards: &impl Shards, shard: ShardId, abort: &Abort) {
    if resolve_expired(shards, shard, abort).await {
        return;
    }
    if let Some(lock) = Lock::in_the_way(abort) {
        let _fate: Option<Fate> = settle(shards, shard, &lock).await;
    }
}

/// How many times a coordinator offers a decision with proofs, once a
/// shard asks for them, before it gives up: the members it asks may lag
/// behind the step a proof must show, by a block or two.
const GROUNDING_ROUNDS: u32 = 8;

/// How long a coordinator waits before it gathers proofs again.
const GROUNDING_PAUSE: Duration = Duration::from_millis(500);

/// Those of `witnesses` that prove where a transaction stands, decided in
/// a space kept as `assurance` says: all, or none for one that is not
/// Byzantine fault tolerant, whose decision every shard takes on the
/// coordinator's word. A Byzantine fault tolerant primary has no part of
/// another assurance beside it.
pub(crate) const fn proving(assurance: Option<Assurance>, witnesses: &[ShardId]) -> &[ShardId] {
    match assurance {
        Some(Assurance::Bft) => witnesses,
        Some(Assurance::Cft | _) | None => &[],
    }
}

/// Tells `shard`'s leader `decide`: how the shard decided, or `None` when
/// it did not say. With it go the proofs of where the transaction stands
/// on each of `witnesses`, which a Byzantine fault tolerant shard may ask
/// for: the other parts' shards, for the primary to commit; the primary's,
/// for another shard to decide as it did.
pub(crate) async fn decide(
    shards: &impl Shards,
    shard: ShardId,
    decide: Decide,
    witnesses: &[ShardId],
) -> Option<Decided> {
    told(shards, (shard, decide, witnesses), Progress::Prepared).await
}

/// [`decide`], where each of `witnesses` proves that the transaction came as far
/// as `prepared` there, if it is to commit.
pub(super) async fn told(
    shards: &impl Shards,
    (shard, decide, witnesses): (ShardId, Decide, &[ShardId]),
    prepared: Progress,
) -> Option<Decided> {
    let progress = match decide.decision() {
        Decision::Commit(_) => prepared,
        Decision::Committed(_) | Decision::Abort | _ => Progress::Decided,
    };
    let sought = (decide.id(), progress);
    let told = (shard, Command::Decide(decide), witnesses);
    decided(grounded(shards, told, sought).await?)
}

/// What `shard`'s leader replies to `command`, told with proofs that a
/// transaction came as far as `sought` on each of `witnesses`: `None` when it
/// did not say, or asked for proofs it was not given in time. They are
/// gathered first: a committee orders a command it then refuses, which takes
/// as long as one it takes.
pub(crate) async fn grounded(
    shards: &impl Shards,
    (shard, command, witnesses): (ShardId, Command, &[ShardId]),
    sought: (TxnId, Progress),
) -> Option<Reply> {
    for _ in 0..GROUNDING_ROUNDS {
        let proofs = gather(shards, witnesses, sought).await;
        let call = if proofs.is_empty() {
            Call::Propose(command.clone())
        } else {
            Call::Grounded(Box::new(command.clone()), proofs)
        };
        let reply = shards.call(shard, call).await?;
        if reply != Reply::Status(Status::Ungrounded) {
            return Some(reply);
        }
        shards.pause(GROUNDING_PAUSE).await;
    }
    None
}

/// The proofs of where a transaction stands on each of `witnesses`, once
/// it came as far as `sought` there, that a member proves.
pub(crate) async fn gather(
    shards: &impl Shards,
    witnesses: &[ShardId],
    (id, progress): (TxnId, Progress),
) -> Vec<Vec<u8>> {
    let asked = witnesses
        .iter()
        .map(|witness| shards.call(*witness, Call::Txn(id, progress)));
    let replies = join_all(asked).await.into_iter().flatten();
    replies
        .filter_map(|reply| {
            if let Reply::Certified(proof) = reply {
                Some(proof)
            } else {
                None
            }
        })
        .collect()
}

/// How a shard decided, as `reply` says, if it says.
pub(super) fn decided(reply: Reply) -> Option<Decided> {
    let Reply::Applied(outcome) = reply else {
        return None;
    };
    match outcome {
        Outcome::Aborted(Abort::RolledBack(_)) => Some(Decided::Aborted),
        Outcome::Decided(at) => Some(Decided::Committed(at)),
        Outcome::Aborted(_) | _ => None,
    }
}

/// The decision the primary's answer stands for, for the other shards.
pub(crate) const fn decision(decided: Decided) -> Decision {
    match decided {
        Decided::Committed(at) => Decision::Committed(at.moment()),
        Decided::Aborted | _ => Decision::Abort,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::FutureExt as _;
    use oleaph_meta::Assurance;
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{
        Abort, Command, Deadline, Decision, Lock, Outcome, Primary, Stamp, TxnId, Version,
    };
    use parking_lot::Mutex;

    use super::{expired, proving, resolve_expired};
    use crate::remote::{Call, Reply, Status};
    use crate::shards::Shards;

    /// Keys before `m` on the first shard, where every transaction was
    /// committed already; the rest on shard 2. The clock reads 100.
    #[derive(Default)]
    struct Decided {
        told: Mutex<Vec<(ShardId, Decision)>>,
    }

    /// Shard 2, which holds the keys from `m` on.
    const SECOND: ShardId = ShardId::new(2);

    impl Shards for Decided {
        fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
            if space != SpaceId::DEFAULT {
                return None;
            }
            Some(if key < b"m".as_slice() {
                ShardId::FIRST
            } else {
                ShardId::new(2)
            })
        }

        fn assurance(&self, space: SpaceId) -> Option<Assurance> {
            (space == SpaceId::DEFAULT).then_some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            let Call::Propose(Command::Decide(decide)) = call else {
                return None;
            };
            self.told.lock().push((shard, decide.decision()));
            Some(Reply::Applied(Outcome::Decided(Stamp::new(
                Version::new(5),
                Deadline::from_millis(7),
            ))))
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(100)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    /// `a` of the default space, as a primary.
    fn primary() -> Primary {
        Primary::new(SpaceId::DEFAULT, "a")
    }

    /// The lock of a transaction decided at `primary`, until `deadline`.
    fn locked_at(primary: Primary, deadline: u64) -> Abort {
        Abort::Locked {
            key: b"z".to_vec(),
            by: TxnId::new(3),
            primary,
            deadline: Deadline::from_millis(deadline),
        }
    }

    fn locked(deadline: u64) -> Abort {
        locked_at(primary(), deadline)
    }

    #[test]
    fn only_a_lock_past_its_deadline_is_expired() {
        let now = Deadline::from_millis(100);
        let lock = Lock::new(TxnId::new(3), primary(), Deadline::from_millis(99));
        assert_eq!(expired(&locked(99), now), Some(lock), "past");
        assert_eq!(expired(&locked(100), now), None, "not yet");
        let other = Abort::RolledBack(TxnId::new(3));
        assert_eq!(expired(&other, now), None, "no lock");
    }

    #[test]
    fn a_lock_is_decided_as_its_primary_decided() {
        let shards = Decided::default();
        let abort = locked(99);
        let resolved = resolve_expired(&shards, SECOND, &abort);
        assert!(resolved.now_or_never().unwrap(), "resolved");
        let told = shards.told.lock().clone();
        let expected = [
            (ShardId::FIRST, Decision::Abort),
            (
                ShardId::new(2),
                Decision::Committed(Deadline::from_millis(7)),
            ),
        ];
        assert_eq!(
            told, expected,
            "abort asked at the primary, its commit told"
        );
    }

    #[test]
    fn a_lock_before_its_deadline_is_left() {
        let shards = Decided::default();
        let abort = locked(100);
        let resolved = resolve_expired(&shards, SECOND, &abort);
        assert!(!resolved.now_or_never().unwrap(), "left");
        assert!(shards.told.lock().is_empty(), "nothing told");
    }

    #[test]
    fn a_lock_is_decided_in_its_primary_s_space() {
        let shards = Decided::default();
        let abort = locked(99);
        let resolved = resolve_expired(&shards, ShardId::new(9), &abort);
        assert!(resolved.now_or_never().unwrap(), "expired");
        let told = shards.told.lock().clone();
        let expected = [
            (ShardId::FIRST, Decision::Abort),
            (
                ShardId::new(9),
                Decision::Committed(Deadline::from_millis(7)),
            ),
        ];
        assert_eq!(told, expected, "asked in the default space");
    }

    #[test]
    fn a_lock_whose_primary_space_is_unknown_is_left() {
        let shards = Decided::default();
        let abort = locked_at(Primary::new(SpaceId::new(4), "a"), 99);
        let resolved = resolve_expired(&shards, SECOND, &abort);
        assert!(resolved.now_or_never().unwrap(), "expired");
        assert!(shards.told.lock().is_empty(), "nothing told");
    }

    /// As [`Decided`], but shard 2 decides only with a proof from the
    /// first shard, which its members give from the `proving`th time it
    /// is asked on.
    struct Grounding {
        proving: usize,
        asked: Mutex<usize>,
        offered: Mutex<Vec<Vec<Vec<u8>>>>,
        pauses: Mutex<usize>,
    }

    impl Grounding {
        fn after(proving: usize) -> Self {
            Self {
                proving,
                asked: Mutex::new(0),
                offered: Mutex::new(Vec::new()),
                pauses: Mutex::new(0),
            }
        }

        /// What the second shard's member answers when offered `proofs`:
        /// `decided` once there are any.
        fn offer(&self, proofs: Vec<Vec<u8>>, decided: Reply) -> Reply {
            let reply = if proofs.is_empty() {
                Reply::Status(Status::Ungrounded)
            } else {
                decided
            };
            self.offered.lock().push(proofs);
            reply
        }

        /// What the first shard's member answers when asked for `id`'s proof.
        fn prove(&self, id: TxnId) -> Reply {
            let mut asked = self.asked.lock();
            *asked = asked.saturating_add(1);
            if *asked < self.proving {
                Reply::Uncertified
            } else {
                Reply::Certified(id.get().to_le_bytes().to_vec())
            }
        }
    }

    impl Shards for Grounding {
        fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
            Decided::default().locate(space, key)
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            Some(Assurance::Bft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            let rolled_back = Reply::Applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(3))));
            Some(match (shard.get(), call) {
                (1, Call::Propose(Command::Decide(_))) => rolled_back,
                (1, Call::Txn(id, _)) => self.prove(id),
                (2, Call::Propose(Command::Decide(_))) => self.offer(Vec::new(), rolled_back),
                (2, Call::Grounded(_, proofs)) => self.offer(proofs, rolled_back),
                _ => return None,
            })
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(100)
        }

        async fn pause(&self, _length: Duration) {
            let mut pauses = self.pauses.lock();
            *pauses = pauses.saturating_add(1);
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_shard_that_asks_for_grounds_is_given_the_primary_s_proof() {
        let shards = Grounding::after(2);
        let abort = locked(99);
        let resolved = resolve_expired(&shards, SECOND, &abort);
        assert!(resolved.now_or_never().unwrap(), "resolved");
        let proof = TxnId::new(3).get().to_le_bytes().to_vec();
        assert_eq!(
            *shards.offered.lock(),
            [Vec::new(), vec![proof]],
            "offered again once the primary's member proved it"
        );
        assert_eq!(*shards.pauses.lock(), 1, "a pause while unproved");
    }

    #[test]
    fn a_proof_goes_with_the_first_offer() {
        let shards = Grounding::after(1);
        let abort = locked(99);
        let resolved = resolve_expired(&shards, SECOND, &abort);
        assert!(resolved.now_or_never().unwrap(), "resolved");
        let proof = TxnId::new(3).get().to_le_bytes().to_vec();
        assert_eq!(*shards.offered.lock(), [vec![proof]], "offered once");
        assert_eq!(*shards.pauses.lock(), 0, "without a pause");
    }

    #[test]
    fn only_a_byzantine_fault_tolerant_primary_is_proved() {
        let shards = [ShardId::new(2)];
        assert_eq!(proving(Some(Assurance::Bft), &shards), shards);
        for unproved in [Some(Assurance::Cft), None] {
            assert!(proving(unproved, &shards).is_empty(), "{unproved:?}");
        }
    }

    #[test]
    fn a_coordinator_offers_grounds_a_bounded_number_of_times() {
        let shards = Grounding::after(usize::MAX);
        let abort = locked(99);
        let resolved = resolve_expired(&shards, SECOND, &abort);
        assert!(resolved.now_or_never().unwrap(), "expired");
        let offered = shards.offered.lock().len();
        assert_eq!(
            offered,
            usize::try_from(super::GROUNDING_ROUNDS).unwrap(),
            "then it gives up"
        );
        assert_eq!(offered, *shards.pauses.lock(), "a pause after each");
    }
}
