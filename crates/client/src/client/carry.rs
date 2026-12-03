//! How a client carries a span of a crash fault tolerant namespace's keys
//! into a Byzantine fault tolerant shard, as the namespace's operator.
//!
//! It reads the span's values at one version, a parcel at a time, from
//! the shard that holds them, and then imports them into the shard that
//! holds the span on the other side: it opens an import that lists every
//! parcel's digest, stages each parcel, and seals, each step an ingress
//! the client signs. The committee takes the import only from a sender
//! a feed of its terms lets in, so the client signs as the operator.
//!
//! The span stays where it was until the seal: a transaction across
//! shards, prepared on the shard it comes from, reads all of it and
//! deletes every key it holds. Prepared, it locks the span against every
//! write, so nothing changes there while it moves. Once the import is
//! sealed the transaction commits, and the keys are gone from where they
//! came from; if the import is not, it aborts, and they stay. A client
//! that stops halfway leaves the lock to whoever resolves it once its
//! deadline passed, which aborts it: the keys stay, and may be in both
//! places.
//!
//! The span must lie within one shard on each side, or the shard that
//! holds its start refuses it: a span across shards is carried a shard at
//! a time. One import holds at most [`STAGED_BYTES`]: before a larger
//! span is carried, the client asks the committee to split the empty span
//! on the other side where its pieces will land, with [`divide`].
//!
//! `specs/move/move.qnt` models it.

use std::time::Duration;

use std::collections::BTreeSet;

use oleaph_bft::{Asking, ImportId, ImportStep, Landing, Opening, STAGED_BYTES, Unimported};
use oleaph_consensus::NodeId;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decision, Draft, Outcome, Parcel, Prepare, Primary, Span,
    TxnId, Version,
};

use super::{Client, Reach, Time};
use crate::remote::{Call, Reply, Status, bounds};
use crate::shards::Shards as _;
use crate::signed::Signer;
use crate::signed::moment;

/// How long after it opens an import is dropped, if it was not sealed:
/// long enough to stage every parcel there may be, one by one.
const IMPORT_LIFETIME: Duration = Duration::from_secs(600);

/// How long the span stays locked before anyone may resolve the
/// transaction that locks it: long enough for the import to be sealed or
/// dropped first.
const FREEZE_LIFETIME: Duration = Duration::from_secs(1200);

/// The most parcels a client reads for one import: four times as many as
/// [`STAGED_BYTES`] holds of parcels the size a cut aims at, so that a
/// client never reads for ever.
const MOST_PARCELS: usize = 256;

/// What a client carries: a span of keys, from one namespace into
/// another, and how it lands there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carriage {
    from: NamespaceId,
    into: NamespaceId,
    span: Span,
    landing: Landing,
}

impl Carriage {
    /// The values of `span` in the crash fault tolerant namespace `from`,
    /// carried into the same keys of the Byzantine fault tolerant
    /// namespace `into`, landing as `landing`.
    #[must_use]
    pub const fn new(from: NamespaceId, into: NamespaceId, span: Span, landing: Landing) -> Self {
        Self {
            from,
            into,
            span,
            landing,
        }
    }
}

/// A span a client carried: the import that held it, sealed at a version
/// of the shard it landed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    import: ImportId,
    at: Version,
    read_at: Version,
    cleared: Option<Version>,
}

impl Carried {
    /// The import.
    #[must_use]
    pub const fn import(&self) -> ImportId {
        self.import
    }

    /// The version of the shard its values landed at.
    #[must_use]
    pub const fn at(&self) -> Version {
        self.at
    }

    /// The version of the shard they came from that they were read at.
    #[must_use]
    pub const fn read_at(&self) -> Version {
        self.read_at
    }

    /// The version of the shard they came from that deleted them there;
    /// `None` when the client was not told it did, and the lock waits for
    /// whoever resolves it.
    #[must_use]
    pub const fn cleared(&self) -> Option<Version> {
        self.cleared
    }
}

/// Why a client did not carry a span. Whatever it imported is dropped:
/// the shard it imports into writes nothing until the seal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Uncarried {
    /// The client does not sign its writes.
    #[error("the client signs no writes")]
    Unsigned,
    /// The client knows no namespace of this id.
    #[error("no namespace {0} is known")]
    Unknown(NamespaceId),
    /// The namespace carried into is not one whose committee the client
    /// knows.
    #[error("{0} is not a bft namespace the client knows the committee of")]
    Unvouched(NamespaceId),
    /// The namespace carried from is Byzantine fault tolerant: its keys
    /// are not one operator's to move.
    #[error("{0} is byzantine fault tolerant: its keys are its committee's")]
    Unmovable(NamespaceId),
    /// The shard carried from did not lock the span, for the reason given:
    /// a key of it changed since the client read it, or another
    /// transaction holds one.
    #[error("the span did not lock: {0}")]
    Unfrozen(Abort),
    /// The span holds no key: there is nothing to carry.
    #[error("the span holds no key")]
    Empty,
    /// The span holds more than one import stages.
    #[error("the span holds more than one import takes")]
    Full,
    /// No shard answered in time, or not as one of its kind does.
    #[error("no shard answered")]
    Unanswered,
    /// The shard imported into refused a step, for the reason given.
    #[error("the shard refused the import: {0:?}")]
    Refused(Unimported),
    /// The shard imported into answered a step so.
    #[error("the shard answered {0:?}")]
    Answered(Box<Reply>),
}

/// Carries `carriage` through `client`, as [`Client::carry`].
pub(super) async fn carry<R: Reach, T: Time>(
    client: &Client<R, T>,
    carriage: &Carriage,
) -> Result<Carried, Uncarried> {
    let signer = client.signer.as_ref().ok_or(Uncarried::Unsigned)?;
    let source = holder(client, carriage.from, &carriage.span)?;
    let target = holder(client, carriage.into, &carriage.span)?;
    let committees = client.known.lock().committees.clone();
    let vouched = committees.contains_key(&source.id());
    let committee = committees.get(&target.id()).cloned();
    if vouched {
        return Err(Uncarried::Unmovable(carriage.from));
    }
    let committee = committee.ok_or(Uncarried::Unvouched(carriage.into))?;
    let Some(Reply::Begun { at: read_at, .. }) = client.call(source.id(), Call::Begin).await else {
        return Err(Uncarried::Unanswered);
    };
    let parcels = parcels(client, source.id(), &carriage.span, read_at).await?;
    let frozen = freeze(client, &source, carriage, read_at, &parcels).await?;
    let sealed = import(client, signer, (&target, &committee), carriage, parcels).await;
    let decision = match sealed {
        Ok(_) => Decision::Commit,
        Err(_) => Decision::Abort,
    };
    let cleared = frozen.decide(client, decision).await;
    let (import, at) = sealed?;
    Ok(Carried {
        import,
        at,
        read_at,
        cleared,
    })
}

/// Asks, through `client`, the committee of the shard that holds
/// `carriage`'s span on the other side to split it at `at`, as
/// [`Client::divide`].
pub(super) async fn divide<R: Reach, T: Time>(
    client: &Client<R, T>,
    carriage: &Carriage,
    at: &[u8],
) -> Result<(), Uncarried> {
    let signer = client.signer.as_ref().ok_or(Uncarried::Unsigned)?;
    let target = holder(client, carriage.into, &carriage.span)?;
    let committee = client.known.lock().committees.get(&target.id()).cloned();
    let committee = committee.ok_or(Uncarried::Unvouched(carriage.into))?;
    let step = ImportStep::Divide(Asking::new(carriage.span.clone(), at));
    let calls = signer
        .sign_import(&target, &step, client.time.now())
        .ok_or(Uncarried::Full)?;
    let reply = client.settle(&committee, target.id(), calls).await;
    took(&step, reply).map(|_taken| ())
}

/// Imports `parcels`, the values of `carriage`'s span, into `target`,
/// which `committee` keeps: the import, and the version its seal wrote at.
async fn import<R: Reach, T: Time>(
    client: &Client<R, T>,
    signer: &Signer,
    (target, committee): (&Shard, &BTreeSet<NodeId>),
    carriage: &Carriage,
    parcels: Vec<Parcel>,
) -> Result<(ImportId, Version), Uncarried> {
    let manifest = parcels
        .iter()
        .map(Parcel::digest)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Uncarried::Full)?;
    let import = ImportId::new(client.next_txn().get());
    let deadline = moment(client.time.now()).after(IMPORT_LIFETIME);
    let opening = Opening::new(
        import,
        carriage.span.clone(),
        carriage.landing,
        manifest,
        deadline,
    );
    let steps = std::iter::once(ImportStep::Open(opening))
        .chain(
            parcels
                .into_iter()
                .map(|parcel| ImportStep::Stage(import, parcel)),
        )
        .chain(std::iter::once(ImportStep::Seal(import)));
    for step in steps {
        let calls = signer
            .sign_import(target, &step, client.time.now())
            .ok_or(Uncarried::Full)?;
        let reply = client.settle(committee, target.id(), calls).await;
        match took(&step, reply) {
            Ok(None) => {}
            Ok(Some(at)) => return Ok((import, at)),
            Err(uncarried) => {
                abandon(client, target, import).await;
                return Err(uncarried);
            }
        }
    }
    Err(Uncarried::Unanswered)
}

/// The transaction that locks a span on the shard it comes from.
#[derive(Debug)]
struct Frozen {
    source: ShardId,
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
}

impl Frozen {
    /// Decides the transaction as `decision` says: the version that
    /// deleted the span's keys, if it committed and the client was told.
    async fn decide<R: Reach, T: Time>(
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

/// Locks `carriage`'s span on `source`, the shard it comes from, with a
/// transaction prepared there that read all of it at `read_at`, and
/// deletes every key `parcels` hold.
async fn freeze<R: Reach, T: Time>(
    client: &Client<R, T>,
    source: &Shard,
    carriage: &Carriage,
    read_at: Version,
    parcels: &[Parcel],
) -> Result<Frozen, Uncarried> {
    let mut draft = Draft::new(read_at);
    let (start, end) = bounds(&carriage.span);
    draft.note_range(start, end);
    for (key, _) in parcels.iter().flat_map(Parcel::entries) {
        draft.delete(key);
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

/// The shard of `namespace` that holds the start of `span`, as the
/// client knows it: the shard refuses a span it does not hold all of.
fn holder<R: Reach, T: Time>(
    client: &Client<R, T>,
    namespace: NamespaceId,
    span: &Span,
) -> Result<Shard, Uncarried> {
    client
        .known
        .lock()
        .maps
        .get(&namespace)
        .map(|map| map.locate(span.start()).clone())
        .ok_or(Uncarried::Unknown(namespace))
}

/// Every parcel of `span` as the crash fault tolerant shard `shard`
/// held it at `at`, in key order.
async fn parcels<R: Reach, T: Time>(
    client: &Client<R, T>,
    shard: ShardId,
    span: &Span,
    at: Version,
) -> Result<Vec<Parcel>, Uncarried> {
    let mut parcels = Vec::new();
    let mut weight = 0_u64;
    let mut rest = Some(span.clone());
    while let Some(unread) = rest.take() {
        let call = Call::Parcel {
            at,
            span: unread.clone(),
        };
        let parcel = match client.call(shard, call).await {
            Some(Reply::Parcel(Some(parcel))) => parcel,
            Some(Reply::Parcel(None)) => break,
            _ => return Err(Uncarried::Unanswered),
        };
        weight = weight.saturating_add(parcel.weight());
        if !fits(weight, parcels.len().saturating_add(1)) {
            return Err(Uncarried::Full);
        }
        // The keys after the parcel's last: the last key, then a zero.
        rest = Span::new([parcel.last(), &[0]].concat(), unread.end().clone());
        parcels.push(parcel);
    }
    if parcels.is_empty() {
        return Err(Uncarried::Empty);
    }
    Ok(parcels)
}

/// Drops `import` from `target`, as well as the client may: the
/// deadline drops it if this does not.
async fn abandon<R: Reach, T: Time>(client: &Client<R, T>, target: &Shard, import: ImportId) {
    let Some(signer) = client.signer.as_ref() else {
        return;
    };
    let committee = client.known.lock().committees.get(&target.id()).cloned();
    let calls = signer.sign_import(target, &ImportStep::Abandon(import), client.time.now());
    if let (Some(committee), Some(calls)) = (committee, calls) {
        let _abandoned: Option<Reply> = client.settle(&committee, target.id(), calls).await;
    }
}

/// Whether `count` parcels of `weight` bytes in all fit one import.
const fn fits(weight: u64, count: usize) -> bool {
    weight <= STAGED_BYTES && count <= MOST_PARCELS
}

/// What the shard's `reply` to `step` comes to: the version a seal wrote
/// at, nothing more for a step it took, or why it did not take it.
fn took(step: &ImportStep, reply: Option<Reply>) -> Result<Option<Version>, Uncarried> {
    match (step, reply) {
        (ImportStep::Seal(_), Some(Reply::Applied(Outcome::Committed(at)))) => Ok(Some(at)),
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
    use oleaph_bft::{ImportId, ImportStep, STAGED_BYTES, Unimported};
    use oleaph_storage::{Abort, Outcome, TxnId, Version};

    use super::{MOST_PARCELS, Uncarried, fits, took};
    use crate::remote::{Reply, Status};

    #[test]
    fn an_import_holds_as_many_bytes_and_parcels_as_the_shard_stages() {
        assert!(fits(STAGED_BYTES, MOST_PARCELS), "as many as there may be");
        assert!(!fits(STAGED_BYTES + 1, 1), "a byte too many");
        assert!(!fits(1, MOST_PARCELS + 1), "a parcel too many");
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
        let unfed = Some(Reply::Status(Status::Unimported(Unimported::Unfed)));
        assert_eq!(
            took(&seal, unfed),
            Err(Uncarried::Refused(Unimported::Unfed)),
            "refused"
        );
    }
}
