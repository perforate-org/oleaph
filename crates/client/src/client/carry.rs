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
//! A carriage that keeps the span where it came from copies it instead:
//! nothing locks it, and what lands is the span as it was at the version
//! the client read. Copied again later, landing as [`Landing::Patch`], it
//! stages only the parcels that changed since: the client asks the shard
//! it lands in which parcels it holds of the span, and stages the rest.
//! If the shard no longer holds one by the seal, the seal says how many
//! are missing, and the client stages those it skipped, and seals again.
//!
//! The span must lie within one shard on the side it comes from, or the
//! shard that holds its start refuses it: a span across shards is carried
//! a shard at a time.
//!
//! One import holds at most [`STAGED_BYTES`]: a larger span is carried in
//! pieces, one after another, each moved as above, whole or not at all,
//! so that a client that stops halfway leaves the pieces before moved and
//! the rest where it was. Before it carries a piece, the client asks the
//! committee on the other side to split the shard where the rest begins,
//! as [`divide`] does, so that each piece comes to hold a shard of its
//! own rather than one shard taking every piece before it splits; a piece
//! the shard refuses because a split cut its span is carried again into
//! the shards the split made.
//!
//! `specs/move/move.qnt` models it.

use std::time::Duration;

use std::collections::BTreeSet;

use oleaph_bft::{Asking, ImportId, ImportStep, Landing, Opening, STAGED_BYTES, Unimported};
use oleaph_consensus::NodeId;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decision, Draft, End, Outcome, Parcel, ParcelDigest, Prepare,
    Primary, Span, TxnId, Version,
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

/// The most parcels a client carries in one import: four times as many
/// as [`STAGED_BYTES`] holds of parcels the size a cut aims at.
const MOST_PARCELS: usize = 256;

/// What a client carries: a span of keys, from one namespace into
/// another, how it lands there, and how many bytes of keys and values it
/// carries at most in one piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carriage {
    from: NamespaceId,
    into: NamespaceId,
    span: Span,
    landing: Landing,
    piece: u64,
    leaving: Leaving,
}

/// What becomes of a span where it came from, once it is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaving {
    /// It is locked while it moves, and its keys are deleted once the
    /// import is sealed.
    Cleared,
    /// It stays as it is, and may change while it is copied.
    Kept,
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
            piece: STAGED_BYTES,
            leaving: Leaving::Cleared,
        }
    }

    /// The same carriage, as a copy: the span stays where it was, and
    /// lands as it was at the version the client read.
    #[must_use]
    pub const fn keeping(mut self) -> Self {
        self.leaving = Leaving::Kept;
        self
    }

    /// The same carriage, in pieces of at most `bytes` of keys and values
    /// each, or of [`STAGED_BYTES`], what one import holds, if that is
    /// less. A piece holds one parcel at least, however large.
    #[must_use]
    pub fn in_pieces_of(mut self, bytes: u64) -> Self {
        self.piece = bytes.min(STAGED_BYTES);
        self
    }

    /// The same carriage of `span`.
    fn of(&self, span: Span) -> Self {
        Self {
            span,
            ..self.clone()
        }
    }
}

/// A span a client carried: how many pieces, how many parcels it staged,
/// and of the last piece, the import that held it, sealed at a version of
/// the shard it landed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    import: ImportId,
    at: Version,
    read_at: Version,
    cleared: Option<Version>,
    pieces: u32,
    staged: u32,
}

impl Carried {
    /// How many pieces the span was carried in, each its own import.
    #[must_use]
    pub const fn pieces(&self) -> u32 {
        self.pieces
    }

    /// How many parcels the client staged, in every piece: fewer than the
    /// span holds when a patch found some held already.
    #[must_use]
    pub const fn staged(&self) -> u32 {
        self.staged
    }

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
    /// A step of the import is too large to sign.
    #[error("a step of the import is too large to sign")]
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

/// Carries `carriage` through `client`, as [`Client::carry`]: a piece at
/// a time, while any of the span is left.
pub(super) async fn carry<R: Reach, T: Time>(
    client: &Client<R, T>,
    carriage: &Carriage,
) -> Result<Carried, Uncarried> {
    let mut rest = Some(carriage.span.clone());
    let mut last: Option<Carried> = None;
    let mut routes = Routes::AsKnown;
    while let Some(span) = rest.take() {
        let outcome = carry_piece(client, &carriage.of(span.clone())).await;
        match next(outcome, routes, last.as_ref()) {
            Next::Carried(carried, after) => {
                last = Some(carried);
                routes = Routes::AsKnown;
                rest = after;
            }
            // A client that learns nothing new finds the piece unfit once
            // more, and stops.
            Next::Relearn => {
                let _learnt: bool = client.learn().await;
                routes = Routes::Relearnt;
                rest = Some(span);
            }
            Next::Done => {}
            Next::Stop(uncarried) => return Err(uncarried),
        }
    }
    last.ok_or(Uncarried::Empty)
}

/// What a carriage does once a piece came to an outcome.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// It carried the span so far, and goes on with the rest, if any.
    Carried(Carried, Option<Span>),
    /// It learns where the shards are, and carries the piece again.
    Relearn,
    /// Nothing is left to carry.
    Done,
    /// It stops, for the reason given.
    Stop(Uncarried),
}

/// Where a carriage takes the shards to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Routes {
    /// As the client knew them when it carried the piece before.
    AsKnown,
    /// As it learnt them again since.
    Relearnt,
}

/// What a carriage does once a piece came to `outcome`, on `routes`,
/// and `before` what it carried so far.
fn next(
    outcome: Result<(Carried, Option<Span>), Uncarried>,
    routes: Routes,
    before: Option<&Carried>,
) -> Next {
    match (outcome, before) {
        (Ok((carried, after)), _) => {
            let (pieces, staged) = before.map_or((0, 0), |before| (before.pieces, before.staged));
            let pieces = pieces.saturating_add(1);
            let staged = staged.saturating_add(carried.staged);
            Next::Carried(
                Carried {
                    pieces,
                    staged,
                    ..carried
                },
                after,
            )
        }
        // A split on the other side cut the piece's span since the client
        // learnt where the shards are: learn again, once.
        (Err(Uncarried::Refused(Unimported::Unfit)), _) if routes == Routes::AsKnown => {
            Next::Relearn
        }
        // What is left once some pieces moved holds no key: done.
        (Err(Uncarried::Empty), Some(_)) => Next::Done,
        (Err(uncarried), _) => Next::Stop(uncarried),
    }
}

/// Carries the first piece of `carriage` through `client`: what came of
/// it, and the span after it, if the piece is not the whole span.
async fn carry_piece<R: Reach, T: Time>(
    client: &Client<R, T>,
    carriage: &Carriage,
) -> Result<(Carried, Option<Span>), Uncarried> {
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
    let (parcels, after) = parcels(client, source.id(), carriage, read_at).await?;
    let piece = match &after {
        Some(after) => {
            // Where the rest begins, so that it lands in a shard of its
            // own: a split refused leaves the rest to land where it may.
            let _asked = divide(client, &carriage.of(after.clone()), after.start()).await;
            let end = End::Before(after.start().to_vec());
            carriage.of(Span::new(carriage.span.start(), end).ok_or(Uncarried::Empty)?)
        }
        None => carriage.clone(),
    };
    let frozen = match piece.leaving {
        Leaving::Cleared => Some(freeze(client, &source, &piece, read_at, &parcels).await?),
        Leaving::Kept => None,
    };
    let importer = Importer {
        client,
        signer,
        target: &target,
        committee: &committee,
    };
    let sealed = importer.import(&piece, parcels).await;
    let decision = match sealed {
        Ok(_) => Decision::Commit,
        Err(_) => Decision::Abort,
    };
    let cleared = match frozen {
        Some(frozen) => frozen.decide(client, decision).await,
        None => None,
    };
    let Sealed { import, at, staged } = sealed?;
    let carried = Carried {
        import,
        at,
        read_at,
        cleared,
        pieces: 1,
        staged,
    };
    Ok((carried, after))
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

/// An import sealed: which, at what version of the shard, and how many
/// parcels the client staged for it.
struct Sealed {
    import: ImportId,
    at: Version,
    staged: u32,
}

/// What imports into a shard: a client that signs, the shard, and the
/// committee that keeps it.
struct Importer<'a, R, T> {
    client: &'a Client<R, T>,
    signer: &'a Signer,
    target: &'a Shard,
    committee: &'a BTreeSet<NodeId>,
}

impl<R: Reach, T: Time> Importer<'_, R, T> {
    /// Imports `parcels`, the values of `carriage`'s span: the import, and
    /// the version its seal wrote at. A patch stages only the parcels the
    /// shard does not hold, unless the seal finds some missing.
    async fn import(&self, carriage: &Carriage, parcels: Vec<Parcel>) -> Result<Sealed, Uncarried> {
        let manifest = parcels
            .iter()
            .map(Parcel::digest)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Uncarried::Full)?;
        let import = ImportId::new(self.client.next_txn().get());
        let deadline = moment(self.client.time.now()).after(IMPORT_LIFETIME);
        let held = match carriage.landing {
            Landing::Patch => self.held(&carriage.span).await,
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
        let opening = Opening::new(
            import,
            carriage.span.clone(),
            carriage.landing,
            manifest,
            deadline,
        );
        let mut count = staged.len();
        let steps = std::iter::once(ImportStep::Open(opening))
            .chain(staged)
            .chain(std::iter::once(ImportStep::Seal(import)));
        let mut sealed = self.take(steps).await;
        if let Err(Uncarried::Refused(Unimported::Missing(_))) = sealed {
            count = count.saturating_add(skipped.len());
            // The shard no longer holds some parcel it held: stage what
            // was skipped.
            let again = skipped
                .into_iter()
                .chain(std::iter::once(ImportStep::Seal(import)));
            sealed = self.take(again).await;
        }
        match sealed {
            Ok(Some(at)) => Ok(Sealed {
                import,
                at,
                staged: u32::try_from(count).unwrap_or(u32::MAX),
            }),
            Ok(None) => Err(Uncarried::Unanswered),
            Err(uncarried) => {
                abandon(self.client, self.target, import).await;
                Err(uncarried)
            }
        }
    }

    /// The digests of the parcels the shard holds of `span` now, as its
    /// members agree on them: none, if they do not.
    async fn held(&self, span: &Span) -> BTreeSet<ParcelDigest> {
        let call = Call::Digests(span.clone());
        match self.client.call(self.target.id(), call).await {
            Some(Reply::Digests(digests)) => digests.into_iter().collect(),
            _ => BTreeSet::new(),
        }
    }

    /// Takes `steps` one by one, as far as the shard takes them: the
    /// version a seal wrote at, if one did.
    async fn take(
        &self,
        steps: impl IntoIterator<Item = ImportStep>,
    ) -> Result<Option<Version>, Uncarried> {
        for step in steps {
            let calls = self
                .signer
                .sign_import(self.target, &step, self.client.time.now())
                .ok_or(Uncarried::Full)?;
            let reply = self
                .client
                .settle(self.committee, self.target.id(), calls)
                .await;
            if let Some(at) = took(&step, reply)? {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }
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

/// The parcels of the first piece of `carriage`'s span, as the crash
/// fault tolerant shard `shard` held them at `at`, in key order, and the
/// span after the piece, if it is not the whole span: the keys from the
/// first parcel that did not fit on.
async fn parcels<R: Reach, T: Time>(
    client: &Client<R, T>,
    shard: ShardId,
    carriage: &Carriage,
    at: Version,
) -> Result<(Vec<Parcel>, Option<Span>), Uncarried> {
    let mut parcels: Vec<Parcel> = Vec::new();
    let mut weight = 0_u64;
    let mut rest = Some(carriage.span.clone());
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
        let count = parcels.len().saturating_add(1);
        if !parcels.is_empty() && !fits(weight, count, carriage.piece) {
            let after = Span::new(parcel.first(), carriage.span.end().clone());
            return Ok((parcels, after));
        }
        // The keys after the parcel's last: the last key, then a zero.
        rest = Span::new([parcel.last(), &[0]].concat(), unread.end().clone());
        parcels.push(parcel);
    }
    if parcels.is_empty() {
        return Err(Uncarried::Empty);
    }
    Ok((parcels, None))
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

/// Whether `count` parcels of `weight` bytes in all fit one piece of at
/// most `piece` bytes, and one import.
const fn fits(weight: u64, count: usize, piece: u64) -> bool {
    weight <= piece && weight <= STAGED_BYTES && count <= MOST_PARCELS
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

    use oleaph_storage::{End, Span};

    use super::{Carried, MOST_PARCELS, Next, Routes, Uncarried, fits, next, took};
    use crate::remote::{Reply, Status};

    #[test]
    fn an_import_holds_as_many_bytes_and_parcels_as_the_shard_stages() {
        let piece = STAGED_BYTES;
        assert!(
            fits(STAGED_BYTES, MOST_PARCELS, piece),
            "as many as there may be"
        );
        assert!(!fits(STAGED_BYTES + 1, 1, u64::MAX), "a byte too many");
        assert!(!fits(1, MOST_PARCELS + 1, piece), "a parcel too many");
        assert!(fits(5, 1, 5), "a piece's worth");
        assert!(!fits(6, 1, 5), "a byte past the piece");
    }

    #[test]
    fn a_carriage_counts_its_pieces_and_learns_again_once_a_split_cut_one() {
        let piece = |at| Carried {
            import: ImportId::new(1),
            at: Version::new(at),
            read_at: Version::new(1),
            cleared: None,
            pieces: 1,
            staged: 3,
        };
        let rest = Span::new("m", End::Unbounded);
        let first = next(Ok((piece(5), rest.clone())), Routes::AsKnown, None);
        assert_eq!(first, Next::Carried(piece(5), rest), "the first");
        let second = next(Ok((piece(9), None)), Routes::Relearnt, Some(&piece(5)));
        let two = Carried {
            pieces: 2,
            staged: 6,
            ..piece(9)
        };
        assert_eq!(second, Next::Carried(two, None), "and the second");
        let three = next(Ok((piece(9), None)), Routes::AsKnown, Some(&two));
        assert!(
            matches!(
                three,
                Next::Carried(carried, None) if carried.pieces() == 3 && carried.staged() == 9
            ),
            "counted on"
        );
        let unfit = || Err(Uncarried::Refused(Unimported::Unfit));
        assert_eq!(
            next(unfit(), Routes::AsKnown, None),
            Next::Relearn,
            "learns"
        );
        assert_eq!(
            next(unfit(), Routes::Relearnt, None),
            Next::Stop(Uncarried::Refused(Unimported::Unfit)),
            "once"
        );
        assert_eq!(
            next(Err(Uncarried::Empty), Routes::AsKnown, Some(&two)),
            Next::Done
        );
        assert_eq!(
            next(Err(Uncarried::Empty), Routes::AsKnown, None),
            Next::Stop(Uncarried::Empty),
            "nothing to carry at all"
        );
        assert_eq!(
            next(Err(Uncarried::Unanswered), Routes::AsKnown, Some(&two)),
            Next::Stop(Uncarried::Unanswered)
        );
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
