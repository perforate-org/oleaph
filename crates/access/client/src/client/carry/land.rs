//! How a carriage lands what it read: the transaction on the shard the
//! span comes from, and the imports into the shards it goes to.

use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use oleaph_bft::{
    Addressee, Grounds, ImportId, ImportStep, Joining, Landing, Opening, Unimported, Vouchers,
};
use oleaph_consensus::NodeId;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decision, Draft, Moments, Outcome, Outline, Parcel,
    ParcelDigest, PartDigest, Prepare, Primary, Span, Stamp, TxnId, Version,
};

use super::{Carriage, Leaving, Uncarried};
use crate::across::resolve::gather;
use crate::proved;
use crate::remote::{Call, Progress, Reply, Status, bounds};
use crate::shards::Shards;
use crate::signed::{Signer, moment};

/// How long after it opens an import is dropped, if it was not sealed:
/// long enough to stage every parcel there may be, one by one.
const IMPORT_LIFETIME: Duration = Duration::from_secs(600);

/// How long the primary takes a commit of the transaction that locks the
/// span: past it, anyone may abort it there, and every part follows.
const FREEZE_LIFETIME: Duration = Duration::from_secs(1200);

/// A shard a span is carried into, and the committee that keeps it.
#[derive(Debug, Clone)]
pub(super) struct Target {
    shard: Shard,
    committee: BTreeSet<NodeId>,
    whom: Addressee,
}

impl Target {
    /// `shard`, whose state `vouchers` vouch for.
    pub(super) fn new(shard: Shard, vouchers: &Vouchers) -> Self {
        Self {
            whom: Addressee::new(&shard, vouchers),
            committee: vouchers.committee().members().collect(),
            shard,
        }
    }

    /// Whether it is the shard `other` is.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.shard.id() == other.shard.id()
    }
}

/// An import sealed: which, at what version of the shard it wrote, and
/// how many parcels the client staged for it.
pub(super) struct Sealed {
    import: ImportId,
    at: Version,
    staged: u32,
}

impl Sealed {
    /// The import.
    pub(super) const fn import(&self) -> ImportId {
        self.import
    }

    /// The version its seal wrote at.
    pub(super) const fn at(&self) -> Version {
        self.at
    }

    /// How many parcels the client staged for it.
    pub(super) const fn staged(&self) -> u32 {
        self.staged
    }
}

/// An import drafted, to ready as a part of a transaction across shards:
/// which, the digest of its part, and how many parcels the client staged
/// for it.
pub(super) struct Drafted {
    import: ImportId,
    part: PartDigest,
    staged: u32,
}

impl Drafted {
    /// The import.
    pub(super) const fn import(&self) -> ImportId {
        self.import
    }

    /// The digest of the part it readies.
    pub(super) const fn part(&self) -> PartDigest {
        self.part
    }

    /// How many parcels the client staged for it.
    pub(super) const fn staged(&self) -> u32 {
        self.staged
    }
}

/// How the steps that stage an import end.
#[derive(Debug, Clone, Copy)]
enum Finish {
    /// It is written at once.
    Seal,
    /// The shard tells the part it would ready.
    Draft,
}

impl Finish {
    /// The step that ends `import` so.
    const fn step(self, import: ImportId) -> ImportStep {
        match self {
            Self::Seal => ImportStep::Seal(import),
            Self::Draft => ImportStep::Draft(import),
        }
    }
}

/// What a step that ends something came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Took {
    /// A write at this version.
    At(Version),
    /// A transaction committed then.
    Did(Stamp),
    /// A part of a transaction prepared, which may commit at these moments.
    Readied(Moments),
    /// A draft of a part of this digest.
    Drafted(PartDigest),
}

/// What an import goes through: the shards a client reaches, and how
/// it settles a signed step with the committee of one.
pub(crate) trait Lands: Shards {
    /// Hands `calls`, a signed step and what asks what became of it, to
    /// the shard `shard` that `committee` keeps, until one member proves,
    /// or enough agree, it settled: the reply it stands for.
    fn settle(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        calls: [Call; 2],
    ) -> impl Future<Output = Option<Reply>> + Send;
}

/// What imports into a shard: a client that signs, and the shard.
pub(super) struct Importer<'a, L> {
    client: &'a L,
    signer: &'a Signer,
    target: &'a Target,
}

impl<'a, L: Lands> Importer<'a, L> {
    /// What imports into `target` through `client`, which signs as
    /// `signer`.
    pub(super) const fn new(client: &'a L, signer: &'a Signer, target: &'a Target) -> Self {
        Self {
            client,
            signer,
            target,
        }
    }

    /// The shard it imports into.
    pub(super) const fn shard(&self) -> ShardId {
        self.target.shard.id()
    }

    /// Imports `parcels`, the values of `span`, landing as `landing`, and
    /// seals them.
    pub(super) async fn seal(
        &self,
        landing: (&Span, Landing),
        parcels: Vec<Parcel>,
    ) -> Result<Sealed, Uncarried> {
        match self.stage(landing, parcels, Finish::Seal).await? {
            (import, Took::At(at), staged) => Ok(Sealed { import, at, staged }),
            (_, Took::Drafted(_) | Took::Did(_) | Took::Readied(_), _) => {
                Err(Uncarried::Unanswered)
            }
        }
    }

    /// Imports `parcels`, the values of `span`, landing as `landing`, and
    /// drafts the part a ready of them would prepare.
    pub(super) async fn draft(
        &self,
        landing: (&Span, Landing),
        parcels: Vec<Parcel>,
    ) -> Result<Drafted, Uncarried> {
        match self.stage(landing, parcels, Finish::Draft).await? {
            (import, Took::Drafted(part), staged) => Ok(Drafted {
                import,
                part,
                staged,
            }),
            (_, Took::At(_) | Took::Did(_) | Took::Readied(_), _) => Err(Uncarried::Unanswered),
        }
    }

    /// Opens an import of `parcels`, the values of `span`, landing as
    /// `landing`, stages them, and ends as `finish` says: the import, what
    /// its end came to, and how many parcels it staged. A patch stages
    /// only the parcels the shard does not hold, unless the end finds some
    /// missing. An import the shard refused a step of is abandoned.
    async fn stage(
        &self,
        (span, landing): (&Span, Landing),
        parcels: Vec<Parcel>,
        finish: Finish,
    ) -> Result<(ImportId, Took, u32), Uncarried> {
        let manifest = parcels
            .iter()
            .map(Parcel::digest)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Uncarried::Full)?;
        let import = ImportId::new(self.client.next_txn().get());
        let deadline = moment(self.client.now()).after(IMPORT_LIFETIME);
        let held = match landing {
            Landing::Patch => self.held(span).await,
            Landing::Fresh | Landing::Replace | _ => BTreeSet::new(),
        };
        let mut unheld = Vec::new();
        let mut skipped = Vec::new();
        for (digest, parcel) in manifest.iter().zip(parcels) {
            let stage = ImportStep::Stage(import, parcel);
            if held.contains(digest) {
                skipped.push(stage);
            } else {
                unheld.push(stage);
            }
        }
        let opening = Opening::new(import, span.clone(), landing, manifest, deadline);
        let mut count = unheld.len();
        let steps = std::iter::once(ImportStep::Open(opening))
            .chain(unheld)
            .chain(std::iter::once(finish.step(import)));
        let mut ended = self.take(steps, &Grounds::default()).await;
        if let Err(Uncarried::Refused(Unimported::Missing(_))) = ended {
            count = count.saturating_add(skipped.len());
            // The shard no longer holds some parcel it held: stage what
            // was skipped.
            let again = skipped
                .into_iter()
                .chain(std::iter::once(finish.step(import)));
            ended = self.take(again, &Grounds::default()).await;
        }
        let staged = u32::try_from(count).unwrap_or(u32::MAX);
        match ended {
            Ok(Some(took)) => Ok((import, took, staged)),
            Ok(None) => Err(Uncarried::Unanswered),
            Err(uncarried) => {
                self.abandon(import).await;
                Err(uncarried)
            }
        }
    }

    /// Readies `import`, drafted, as its part of the transaction
    /// `joining` names: when that may commit.
    pub(super) async fn ready(
        &self,
        import: ImportId,
        joining: &Joining,
    ) -> Result<Moments, Uncarried> {
        let ready = ImportStep::Ready(import, joining.clone());
        match self.take([ready], &Grounds::default()).await? {
            Some(Took::Readied(moments)) => Ok(moments),
            Some(Took::Drafted(_) | Took::At(_) | Took::Did(_)) | None => {
                Err(Uncarried::Unanswered)
            }
        }
    }

    /// Settles `import`, which joined a transaction, as `decision` says,
    /// on `grounds`: when it committed, if it did.
    pub(super) async fn settle(
        &self,
        import: ImportId,
        decision: Decision,
        grounds: Grounds,
    ) -> Result<Option<Stamp>, Uncarried> {
        let settle = ImportStep::Settle(import, decision);
        Ok(match self.take([settle], &grounds).await? {
            Some(Took::Did(at)) => Some(at),
            Some(Took::Drafted(_) | Took::At(_) | Took::Readied(_)) | None => None,
        })
    }

    /// The digests of the parcels the shard holds of `span` now, as its
    /// members agree on them: none, if they do not.
    async fn held(&self, span: &Span) -> BTreeSet<ParcelDigest> {
        let call = Call::Digests(span.clone());
        match self.client.call(self.target.shard.id(), call).await {
            Some(Reply::Digests(digests)) => digests.into_iter().collect(),
            _ => BTreeSet::new(),
        }
    }

    /// Takes `steps` one by one, each on `grounds`, as far as the shard
    /// takes them: what the last that ends something came to, if one did.
    async fn take(
        &self,
        steps: impl IntoIterator<Item = ImportStep>,
        grounds: &Grounds,
    ) -> Result<Option<Took>, Uncarried> {
        for step in steps {
            if let Some(took) = self.step(&step, grounds).await? {
                return Ok(Some(took));
            }
        }
        Ok(None)
    }

    /// Has the shard take `step`, on `grounds`: what it came to, if it ends
    /// something.
    pub(super) async fn step(
        &self,
        step: &ImportStep,
        grounds: &Grounds,
    ) -> Result<Option<Took>, Uncarried> {
        let Target {
            shard,
            committee,
            whom,
        } = self.target;
        let calls = self
            .signer
            .sign_import(whom, step, self.client.now(), grounds)
            .ok_or(Uncarried::Full)?;
        let reply = self.client.settle(committee, shard.id(), calls).await;
        took(step, reply)
    }

    /// Drops `import`, as well as the client may: the deadline drops it
    /// if this does not.
    pub(super) async fn abandon(&self, import: ImportId) {
        let _abandoned = self
            .take([ImportStep::Abandon(import)], &Grounds::default())
            .await;
    }
}

/// The proofs, as `client` gathers them, of where transaction `txn`
/// stands on each of `shards`, once it came as far as `progress` there:
/// the grounds a decision on it needs.
pub(super) async fn grounds(
    client: &impl Shards,
    shards: &[ShardId],
    (txn, progress): (TxnId, Progress),
) -> Grounds {
    let proofs = gather(client, shards, (txn, progress)).await;
    let certified = proofs.iter().filter_map(|bytes| proved::decode(bytes));
    Grounds::new(certified.collect()).unwrap_or_default()
}

/// The transaction on the shard a span comes from: it locks the span
/// and deletes its keys, or, for a carriage that keeps them, only
/// records how the carriage came out. It is decided at `primary`, a key
/// of a shard the span goes to.
#[derive(Debug)]
pub(super) struct Frozen {
    source: ShardId,
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
    /// The moments it may commit at, for the source's part.
    moments: Moments,
}

impl Frozen {
    /// The moments it may commit at, for its part on the source.
    pub(super) const fn moments(&self) -> Moments {
        self.moments
    }

    /// The transaction.
    pub(super) const fn id(&self) -> TxnId {
        self.id
    }

    /// What joins an import to the transaction, made of the parts
    /// `outline` names in the shards the span goes to.
    pub(super) fn joining(&self, outline: Outline) -> Joining {
        Joining::new(self.id, self.primary.clone(), self.deadline, outline)
    }

    /// Decides the transaction on the shard the span comes from as
    /// `decision` says, as its primary decided it: the version it
    /// committed at, if it committed and the client was told.
    pub(super) async fn decide(&self, client: &impl Shards, decision: Decision) -> Option<Version> {
        let decide = Decide::new(self.id, self.primary.clone(), self.deadline, decision);
        let call = Call::Propose(Command::Decide(decide));
        match client.call(self.source, call).await {
            Some(Reply::Applied(Outcome::Decided(at))) => Some(at.version()),
            _ => None,
        }
    }
}

/// Prepares the transaction on `source`, the shard `carriage`'s span
/// comes from, at `read_at`, decided at `primary`: one that reads all of
/// the span and deletes every key `parcels` hold, so that nothing changes
/// there while it moves; or, for a carriage that keeps the span, one
/// that reads and writes nothing.
pub(super) async fn freeze<'p>(
    client: &impl Shards,
    (source, read_at): (&Shard, Version),
    (carriage, primary): (&Carriage, Primary),
    parcels: impl IntoIterator<Item = &'p Parcel>,
) -> Result<Frozen, Uncarried> {
    let mut draft = Draft::new(read_at);
    match carriage.leaving {
        Leaving::Cleared => {
            let (start, end) = bounds(&carriage.span);
            draft.note_range(start, end);
            for (key, _) in parcels.into_iter().flat_map(Parcel::entries) {
                draft.delete(key);
            }
        }
        Leaving::Kept => {}
    }
    let deadline = client.now().after(FREEZE_LIFETIME);
    let id = client.next_txn();
    let part = draft.into_part(carriage.from);
    let prepare =
        Prepare::alone(id, primary.clone(), deadline, part).map_err(|_| Uncarried::Full)?;
    let call = Call::Propose(Command::Prepare(prepare));
    match client.call(source.id(), call).await {
        Some(Reply::Applied(Outcome::Prepared { moments, .. })) => Ok(Frozen {
            moments,
            source: source.id(),
            id,
            primary,
            deadline,
        }),
        Some(Reply::Applied(Outcome::Aborted(abort)) | Reply::Refused(abort)) => {
            Err(Uncarried::Unfrozen(abort))
        }
        _ => Err(Uncarried::Unanswered),
    }
}

/// What the shard's `reply` to `step` comes to: the version a seal or a
/// settle wrote at or a ready prepared at, the part a draft drafted,
/// nothing more for a step it took, or why it did not take it.
pub(super) fn took(step: &ImportStep, reply: Option<Reply>) -> Result<Option<Took>, Uncarried> {
    match (step, reply) {
        (ImportStep::Seal(_), Some(Reply::Applied(Outcome::Committed(at)))) => {
            Ok(Some(Took::At(at)))
        }
        (ImportStep::Settle(..), Some(Reply::Applied(Outcome::Decided(at)))) => {
            Ok(Some(Took::Did(at)))
        }
        (ImportStep::Ready(..), Some(Reply::Applied(Outcome::Prepared { moments, .. }))) => {
            Ok(Some(Took::Readied(moments)))
        }
        (ImportStep::Draft(_), Some(Reply::Status(Status::Drafted(part)))) => {
            Ok(Some(Took::Drafted(part)))
        }
        // An abort settled closes the import, and writes nothing.
        (
            ImportStep::Settle(_, Decision::Abort),
            Some(Reply::Applied(Outcome::Aborted(Abort::RolledBack(_)))),
        )
        | (
            ImportStep::Open(_) | ImportStep::Stage(..) | ImportStep::Divide(_),
            Some(Reply::Status(Status::Imported)),
        ) => Ok(None),
        (_, None) => Err(Uncarried::Unanswered),
        (_, Some(Reply::Status(Status::Unimported(unimported)))) => {
            Err(Uncarried::Refused(unimported))
        }
        (_, Some(other)) => Err(Uncarried::Answered(Box::new(other))),
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::{ImportId, ImportStep, Joining, Landing, Unimported};
    use oleaph_shard::SpaceId;
    use oleaph_storage::{
        Abort, Deadline, Decision, Moments, Outcome, Outline, PartDigest, Primary, Stamp, TxnId,
        Version,
    };

    use futures_util::FutureExt as _;
    use oleaph_bft::{Claim, Grounds};
    use oleaph_meta::Assurance;
    use oleaph_shard::{Epoch, Shard, ShardId};
    use oleaph_storage::{End, Span};

    use super::{Took, Uncarried, freeze, grounds, took};
    use crate::client::carry::Carriage;
    use crate::proved::fixture::{ATTESTED, certified, encoded, ledger};
    use crate::remote::{Call, Progress, Reply, Status};
    use crate::shards::Shards;

    /// Shards whose members prove what shard 1 holds, and of which shard
    /// 2 answers garbled proofs.
    struct Proving;

    impl Shards for Proving {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            Some(Assurance::Bft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            match (shard.get(), call) {
                (1, Call::Txn(..)) => {
                    let span = Span::new("a", End::Before(b"a\0".to_vec())).unwrap();
                    let kept = ledger(Shard::first());
                    let proof = certified(&kept, &Claim::Keys(span.into()), ATTESTED);
                    Some(Reply::Certified(encoded(&proof)))
                }
                (2, Call::Txn(..)) => Some(Reply::Certified(vec![7])),
                _ => None,
            }
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(1)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn the_grounds_are_the_proofs_the_shards_give() {
        let txn = (TxnId::new(3), Progress::Prepared);
        let none = grounds(&Proving, &[ShardId::new(2)], txn).now_or_never();
        assert_eq!(
            none,
            Some(Grounds::default()),
            "a garbled proof grounds nothing"
        );
        let some = grounds(&Proving, &[ShardId::new(1), ShardId::new(2)], txn).now_or_never();
        assert_ne!(
            some,
            Some(Grounds::default()),
            "a proof grounds the decision"
        );
    }

    /// Shards that answer whatever they are asked with one reply.
    struct Answering(Option<Reply>);

    impl Shards for Answering {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            None
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            self.0.clone()
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(1)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_span_is_frozen_and_decided_as_its_shard_answers() {
        let span = Span::new("a", End::Unbounded).unwrap();
        let into = SpaceId::new(1);
        let from = SpaceId::DEFAULT;
        let shard = Shard::new(from, ShardId::new(9), span.clone(), Epoch::ZERO);
        let carriage = Carriage::new(from, into, span, Landing::Fresh);
        let frozen = |reply: Option<Reply>| {
            let source = (&shard, Version::new(4));
            let decided = (&carriage, Primary::new(into, "a"));
            let answered = Answering(reply);
            freeze(&answered, source, decided, [])
                .now_or_never()
                .unwrap()
        };
        let stamp = Stamp::new(Version::new(5), Deadline::from_millis(8));
        let version = Version::new(5);
        let moments = Moments::past(Deadline::from_millis(8));
        let prepared =
            frozen(Some(Reply::Applied(Outcome::Prepared { version, moments }))).unwrap();
        assert_eq!(prepared.moments(), moments, "when it may commit");
        let abort = Abort::RolledBack(TxnId::new(2));
        for refused in [
            Reply::Applied(Outcome::Aborted(abort.clone())),
            Reply::Refused(abort.clone()),
        ] {
            let why = frozen(Some(refused)).err();
            assert_eq!(why, Some(Uncarried::Unfrozen(abort.clone())), "not locked");
        }
        assert_eq!(frozen(None).err(), Some(Uncarried::Unanswered), "no answer");

        let decided = |reply: Option<Reply>| {
            let commit = Decision::Commit(Moments::since(Deadline::from_millis(8)));
            let answered = Answering(reply);
            prepared.decide(&answered, commit).now_or_never().unwrap()
        };
        let written = Some(Reply::Applied(Outcome::Decided(stamp)));
        assert_eq!(decided(written), Some(Version::new(5)), "when it committed");
        assert_eq!(decided(None), None, "the client was not told");
    }

    fn joining() -> Joining {
        Joining::new(
            TxnId::new(3),
            Primary::new(SpaceId::DEFAULT, "a"),
            Deadline::from_millis(9),
            Outline::of([PartDigest::new([1; 32])]).unwrap(),
        )
    }

    #[test]
    fn each_step_comes_to_what_the_shard_answered() {
        let id = ImportId::new(1);
        let at = Version::new(5);
        let committed = Some(Reply::Applied(Outcome::Committed(at)));
        let imported = Some(Reply::Status(Status::Imported));
        let seal = ImportStep::Seal(id);
        let abandon = ImportStep::Abandon(id);
        let wrote = Ok(Some(Took::At(at)));
        let stamp = Stamp::new(at, Deadline::from_millis(8));
        let did = Ok(Some(Took::Did(stamp)));
        assert_eq!(took(&seal, committed.clone()), wrote, "sealed");
        assert_eq!(
            took(&abandon, imported.clone()),
            Err(Uncarried::Answered(Box::new(Reply::Status(
                Status::Imported
            )))),
            "only an open or a stage is taken alone"
        );
        assert_eq!(
            took(&abandon, committed),
            Err(Uncarried::Answered(Box::new(Reply::Applied(
                Outcome::Committed(at)
            )))),
            "only a seal writes"
        );
        assert_eq!(
            took(&seal, imported),
            Err(Uncarried::Answered(Box::new(Reply::Status(
                Status::Imported
            )))),
            "a seal that did not write"
        );
        assert_eq!(took(&seal, None), Err(Uncarried::Unanswered), "no answer");
        let locked = Reply::Applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(2))));
        assert_eq!(
            took(&seal, Some(locked.clone())),
            Err(Uncarried::Answered(Box::new(locked.clone()))),
            "aborted"
        );
        let ready = ImportStep::Ready(id, joining());
        let moments = Moments::past(Deadline::from_millis(8));
        let readied = Outcome::Prepared {
            version: at,
            moments,
        };
        let prepared = Some(Reply::Applied(readied.clone()));
        assert_eq!(
            took(&ready, prepared.clone()),
            Ok(Some(Took::Readied(moments))),
            "prepared"
        );
        assert_eq!(
            took(&seal, prepared),
            Err(Uncarried::Answered(Box::new(Reply::Applied(readied)))),
            "a seal that only prepared"
        );
        let settle = ImportStep::Settle(
            id,
            Decision::Commit(Moments::since(Deadline::from_millis(8))),
        );
        let written = Some(Reply::Applied(Outcome::Decided(stamp)));
        assert_eq!(took(&settle, written.clone()), did, "settled");
        assert_eq!(
            took(&settle, Some(locked.clone())),
            Err(Uncarried::Answered(Box::new(locked.clone()))),
            "a commit that aborted"
        );
        let abort = ImportStep::Settle(id, Decision::Abort);
        assert_eq!(took(&abort, Some(locked)), Ok(None), "an abort settled");
        assert_eq!(
            took(&ready, written),
            Err(Uncarried::Answered(Box::new(Reply::Applied(
                Outcome::Decided(stamp)
            )))),
            "a ready that wrote"
        );
        let part = PartDigest::new([2; 32]);
        let drafted = Some(Reply::Status(Status::Drafted(part)));
        let draft = ImportStep::Draft(id);
        assert_eq!(
            took(&draft, drafted.clone()),
            Ok(Some(Took::Drafted(part))),
            "drafted"
        );
        assert_eq!(
            took(&seal, drafted),
            Err(Uncarried::Answered(Box::new(Reply::Status(
                Status::Drafted(part)
            )))),
            "only a draft drafts"
        );
        let unfed = Some(Reply::Status(Status::Unimported(Unimported::Unfed)));
        assert_eq!(
            took(&seal, unfed),
            Err(Uncarried::Refused(Unimported::Unfed)),
            "refused"
        );
    }
}
