//! How a carriage lands what it read: the transaction on the shard the
//! span comes from, and the imports into the shards it goes to.

use std::collections::BTreeSet;
use std::time::Duration;

use oleaph_bft::{ImportId, ImportStep, Joining, Landing, Opening, Unimported};
use oleaph_consensus::NodeId;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{
    Command, Deadline, Decide, Decision, Draft, Outcome, Parcel, ParcelDigest, Prepare, Primary,
    Span, TxnId, Version,
};

use super::{Carriage, Leaving, Uncarried};
use crate::client::{Client, Reach, Time};
use crate::remote::{Call, Reply, Status, bounds};
use crate::shards::Shards as _;
use crate::signed::{Signer, moment};

/// How long after it opens an import is dropped, if it was not sealed:
/// long enough to stage every parcel there may be, one by one.
const IMPORT_LIFETIME: Duration = Duration::from_secs(600);

/// How long the span stays locked before anyone may resolve the
/// transaction that locks it: long enough for the import to be sealed or
/// dropped first.
const FREEZE_LIFETIME: Duration = Duration::from_secs(1200);

/// A shard a span is carried into, and the committee that keeps it.
#[derive(Debug, Clone)]
pub(super) struct Target {
    shard: Shard,
    committee: BTreeSet<NodeId>,
}

impl Target {
    /// `shard`, which `committee` keeps.
    pub(super) const fn new(shard: Shard, committee: BTreeSet<NodeId>) -> Self {
        Self { shard, committee }
    }
}

/// An import landed, as its last step left it: which, at what version of
/// the shard, and how many parcels the client staged for it. A seal's
/// version wrote the import; a ready's prepared it.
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

    /// The version its last step wrote or prepared at.
    pub(super) const fn at(&self) -> Version {
        self.at
    }

    /// How many parcels the client staged for it.
    pub(super) const fn staged(&self) -> u32 {
        self.staged
    }
}

/// How an import ends.
#[derive(Debug, Clone)]
pub(super) enum Finish {
    /// It is written at once.
    Seal,
    /// It is prepared as a part of this transaction, to settle later.
    Ready(Joining),
}

impl Finish {
    /// The step that ends `import` so.
    fn step(&self, import: ImportId) -> ImportStep {
        match self {
            Self::Seal => ImportStep::Seal(import),
            Self::Ready(joining) => ImportStep::Ready(import, joining.clone()),
        }
    }
}

/// What imports into a shard: a client that signs, and the shard.
pub(super) struct Importer<'a, R, T> {
    client: &'a Client<R, T>,
    signer: &'a Signer,
    target: &'a Target,
}

impl<'a, R: Reach, T: Time> Importer<'a, R, T> {
    /// What imports into `target` through `client`, which signs as
    /// `signer`.
    pub(super) const fn new(
        client: &'a Client<R, T>,
        signer: &'a Signer,
        target: &'a Target,
    ) -> Self {
        Self {
            client,
            signer,
            target,
        }
    }

    /// Imports `parcels`, the values of `span`, landing as `landing` and
    /// ending as `finish` says. A patch stages only the parcels the shard
    /// does not hold, unless the end finds some missing.
    pub(super) async fn import(
        &self,
        (span, landing): (&Span, Landing),
        parcels: Vec<Parcel>,
        finish: &Finish,
    ) -> Result<Sealed, Uncarried> {
        let manifest = parcels
            .iter()
            .map(Parcel::digest)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Uncarried::Full)?;
        let import = ImportId::new(self.client.next_txn().get());
        let deadline = moment(self.client.time.now()).after(IMPORT_LIFETIME);
        let held = match landing {
            Landing::Patch => self.held(span).await,
            Landing::Fresh | Landing::Replace | _ => BTreeSet::new(),
        };
        let mut staged = Vec::new();
        let mut skipped = Vec::new();
        for (digest, parcel) in manifest.iter().zip(parcels) {
            let stage = ImportStep::Stage(import, parcel);
            if held.contains(digest) {
                skipped.push(stage);
            } else {
                staged.push(stage);
            }
        }
        let opening = Opening::new(import, span.clone(), landing, manifest, deadline);
        let mut count = staged.len();
        let steps = std::iter::once(ImportStep::Open(opening))
            .chain(staged)
            .chain(std::iter::once(finish.step(import)));
        let mut ended = self.take(steps).await;
        if let Err(Uncarried::Refused(Unimported::Missing(_))) = ended {
            count = count.saturating_add(skipped.len());
            // The shard no longer holds some parcel it held: stage what
            // was skipped.
            let again = skipped
                .into_iter()
                .chain(std::iter::once(finish.step(import)));
            ended = self.take(again).await;
        }
        match ended {
            Ok(Some(at)) => Ok(Sealed {
                import,
                at,
                staged: u32::try_from(count).unwrap_or(u32::MAX),
            }),
            Ok(None) => Err(Uncarried::Unanswered),
            Err(uncarried) => {
                self.abandon(import).await;
                Err(uncarried)
            }
        }
    }

    /// Settles `import`, which joined a transaction, as `decision` says:
    /// the version a commit wrote at.
    pub(super) async fn settle(
        &self,
        import: ImportId,
        decision: Decision,
    ) -> Result<Option<Version>, Uncarried> {
        self.take([ImportStep::Settle(import, decision)]).await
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

    /// Takes `steps` one by one, as far as the shard takes them: the
    /// version the last wrote or prepared at, if it did.
    async fn take(
        &self,
        steps: impl IntoIterator<Item = ImportStep>,
    ) -> Result<Option<Version>, Uncarried> {
        let shard = &self.target.shard;
        for step in steps {
            let calls = self
                .signer
                .sign_import(shard, &step, self.client.time.now())
                .ok_or(Uncarried::Full)?;
            let reply = self
                .client
                .settle(&self.target.committee, shard.id(), calls)
                .await;
            if let Some(at) = took(&step, reply)? {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// Drops `import`, as well as the client may: the deadline drops it
    /// if this does not.
    async fn abandon(&self, import: ImportId) {
        let _abandoned = self.take([ImportStep::Abandon(import)]).await;
    }
}

/// The transaction on the shard a span comes from: it locks the span
/// and deletes its keys, or, for a carriage that keeps them, only
/// records how the carriage came out.
#[derive(Debug)]
pub(super) struct Frozen {
    source: ShardId,
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
}

impl Frozen {
    /// What joins an import to the transaction.
    pub(super) fn joining(&self) -> Joining {
        Joining::new(self.id, self.primary.clone(), self.deadline)
    }

    /// Decides the transaction as `decision` says: the version it
    /// committed at, if it committed and the client was told.
    pub(super) async fn decide<R: Reach, T: Time>(
        &self,
        client: &Client<R, T>,
        decision: Decision,
    ) -> Option<Version> {
        let decide = Decide::new(self.id, self.primary.clone(), self.deadline, decision);
        let call = Call::Propose(Command::Decide(decide));
        match client.call(self.source, call).await {
            Some(Reply::Applied(Outcome::Committed(at))) => Some(at),
            _ => None,
        }
    }
}

/// Prepares the transaction on `source`, the shard `carriage`'s span
/// comes from, at `read_at`: one that reads all of the span and deletes
/// every key `parcels` hold, so that nothing changes there while it
/// moves; or, for a carriage that keeps the span, one that reads and
/// writes nothing.
pub(super) async fn freeze<'p, R: Reach, T: Time>(
    client: &Client<R, T>,
    (source, read_at): (&Shard, Version),
    carriage: &Carriage,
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
    let lifetime = u64::try_from(FREEZE_LIFETIME.as_millis()).unwrap_or(u64::MAX);
    let deadline = Deadline::new(client.time.now().millis().saturating_add(lifetime));
    let primary = Primary::new(carriage.from, carriage.span.start());
    let id = client.next_txn();
    let part = draft.into_part(carriage.from);
    let prepare =
        Prepare::alone(id, primary.clone(), deadline, part).map_err(|_| Uncarried::Full)?;
    let call = Call::Propose(Command::Prepare(prepare));
    match client.call(source.id(), call).await {
        Some(Reply::Applied(Outcome::Prepared(_))) => Ok(Frozen {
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
/// settle wrote at or a ready prepared at, nothing more for a step it
/// took, or why it did not take it.
pub(super) fn took(step: &ImportStep, reply: Option<Reply>) -> Result<Option<Version>, Uncarried> {
    match (step, reply) {
        (
            ImportStep::Seal(_) | ImportStep::Settle(..),
            Some(Reply::Applied(Outcome::Committed(at))),
        )
        | (ImportStep::Ready(..), Some(Reply::Applied(Outcome::Prepared(at)))) => Ok(Some(at)),
        (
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
    use oleaph_bft::{ImportId, ImportStep, Joining, Unimported};
    use oleaph_shard::NamespaceId;
    use oleaph_storage::{Abort, Deadline, Decision, Outcome, Primary, TxnId, Version};

    use super::{Uncarried, took};
    use crate::remote::{Reply, Status};

    fn joining() -> Joining {
        Joining::new(
            TxnId::new(3),
            Primary::new(NamespaceId::DEFAULT, "a"),
            Deadline::new(9),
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
        assert_eq!(took(&seal, committed.clone()), Ok(Some(at)), "sealed");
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
            Err(Uncarried::Answered(Box::new(locked))),
            "aborted"
        );
        let ready = ImportStep::Ready(id, joining());
        let prepared = Some(Reply::Applied(Outcome::Prepared(at)));
        assert_eq!(took(&ready, prepared.clone()), Ok(Some(at)), "prepared");
        assert_eq!(
            took(&seal, prepared),
            Err(Uncarried::Answered(Box::new(Reply::Applied(
                Outcome::Prepared(at)
            )))),
            "a seal that only prepared"
        );
        let settle = ImportStep::Settle(id, Decision::Commit);
        let written = Some(Reply::Applied(Outcome::Committed(at)));
        assert_eq!(took(&settle, written.clone()), Ok(Some(at)), "settled");
        assert_eq!(
            took(&ready, written),
            Err(Uncarried::Answered(Box::new(Reply::Applied(
                Outcome::Committed(at)
            )))),
            "a ready that wrote"
        );
        let unfed = Some(Reply::Status(Status::Unimported(Unimported::Unfed)));
        assert_eq!(
            took(&seal, unfed),
            Err(Uncarried::Refused(Unimported::Unfed)),
            "refused"
        );
    }
}
