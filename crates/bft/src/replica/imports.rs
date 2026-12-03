//! Imports: the values of a span of keys that a crash fault tolerant
//! namespace's operator carries into the shard, staged a parcel at a time
//! and sealed in one step, as the Internet Computer installs chunked
//! code.
//!
//! The committee cannot check what the other namespace held: an import
//! weighs as much as its sender's word, as any write does. What the
//! ledger does make sure of is that the import lands whole or not at all,
//! at one version, and holds exactly the parcels its opening listed.
//!
//! ```text
//! open    the span, how it lands, the digest of each parcel in key order,
//!         and a deadline
//! stage   one parcel, which must be the next unstaged one its digest names,
//!         with every key in the span
//! seal    once every parcel is staged: one write of them all, at one version
//! abandon drop what is staged
//! divide  ask the committee to split the shard at a key of an empty span
//!         the sender feeds, before it imports there
//! ready   as a seal, but prepared as this shard's part of a transaction
//!         across shards rather than written: the import joins it
//! settle  decide the transaction a ready import joined, as its sender
//!         decided it where it is decided
//! ```
//!
//! An import that lands in several shards at once lands in all or none:
//! each shard readies its own, and the sender then settles each as the
//! transaction came out where it is decided, which is commonly the crash
//! fault tolerant shard the keys come from, whose part deletes them
//! there. A ready import is the sender's to settle alone, on its word,
//! as its whole import is: it holds its span locked until then, past its
//! deadline, since nobody else may decide it.
//!
//! Each import is its sender's: nobody else stages, seals or abandons it.
//! An import is dropped once the ledger's clock passes its deadline, as
//! receipts are, and the shard does not split while one is open. What is staged is part of the ledger's state, so
//! that every member seals the same values; it is bounded by
//! [`STAGED_BYTES`] across all the imports of the shard.
//!
//! `specs/import/import.qnt` models it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::Shard;
use oleaph_storage::{
    Command, Cut, Deadline, Decide, Decision, Draft, End, Export, KvOp, KvState, Outcome, Parcel,
    ParcelDigest, Prepare, Primary, Span, TxnId, WriteBatch,
};

use super::terms::Terms;
use crate::view::Time;

/// The most bytes of keys and values the imports of a shard stage at
/// once, as much as a shard holds before it splits.
pub const STAGED_BYTES: u64 = 64 << 20;

/// Which import a step is of: its sender names it, once per shard while
/// it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImportId(u128);

impl ImportId {
    /// Import `id`.
    #[must_use]
    pub const fn new(id: u128) -> Self {
        Self(id)
    }

    /// The id as a number.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }
}

/// How an import's values land in its span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Landing {
    /// Only into an empty span: the seal is refused while the span holds
    /// a key.
    Fresh,
    /// In place of whatever the span holds: its keys that the import does
    /// not hold are removed, at the same version.
    Replace,
    /// In place of whatever the span holds, as [`Landing::Replace`]; but a
    /// parcel the span holds already, as the shard cuts it now, need not
    /// be staged: an import that carries the span again stages only the
    /// parcels that changed.
    Patch,
}

/// The tag of [`Landing::Fresh`].
const FRESH: u8 = 0;
/// The tag of [`Landing::Replace`].
const REPLACE: u8 = 1;
/// The tag of [`Landing::Patch`].
const PATCH: u8 = 2;

impl Landing {
    const fn tag(self) -> u8 {
        match self {
            Self::Fresh => FRESH,
            Self::Replace => REPLACE,
            Self::Patch => PATCH,
        }
    }

    const fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            FRESH => Ok(Self::Fresh),
            REPLACE => Ok(Self::Replace),
            PATCH => Ok(Self::Patch),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What opens an import: its span, how it lands, the digest of each of
/// its parcels in key order, and the time after which it is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    id: ImportId,
    span: Span,
    landing: Landing,
    manifest: Vec<ParcelDigest>,
    deadline: Time,
}

impl Opening {
    /// Import `id` of the values of `span`, landing as `landing`, in the
    /// parcels whose digests `manifest` lists in key order, dropped once
    /// the blocks' time passes `deadline`.
    #[must_use]
    pub const fn new(
        id: ImportId,
        span: Span,
        landing: Landing,
        manifest: Vec<ParcelDigest>,
        deadline: Time,
    ) -> Self {
        Self {
            id,
            span,
            landing,
            manifest,
            deadline,
        }
    }

    /// Writes `id u128 | span | landing u8 | deadline u64 | count u32 |
    /// digest*`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.id.0.to_le_bytes());
        self.span.encode(out)?;
        out.push(self.landing.tag());
        out.extend_from_slice(&self.deadline.get().to_le_bytes());
        let count = u32::try_from(self.manifest.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for digest in &self.manifest {
            out.extend_from_slice(digest.as_bytes());
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = ImportId(reader.read()?);
        let span = Span::decode(reader)?;
        let landing = Landing::from_tag(reader.read()?)?;
        let deadline = Time::new(reader.read()?);
        let count = reader.read::<u32>()?;
        // Each digest takes 32 bytes: a count past what is left is a lie.
        let bytes = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(32));
        if bytes.is_none_or(|bytes| bytes > reader.remaining()) {
            return Err(DecodeError::Truncated);
        }
        let mut manifest = Vec::new();
        for _ in 0..count {
            manifest.push(ParcelDigest::new(reader.read()?));
        }
        Ok(Self::new(id, span, landing, manifest, deadline))
    }
}

/// What joins an import to a transaction across shards: the
/// transaction, where it is decided, and the deadline its parts carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joining {
    txn: TxnId,
    primary: Primary,
    deadline: Deadline,
}

impl Joining {
    /// The import joins transaction `txn`, decided at `primary`, whose
    /// coordinator means to decide it before `deadline`.
    #[must_use]
    pub const fn new(txn: TxnId, primary: Primary, deadline: Deadline) -> Self {
        Self {
            txn,
            primary,
            deadline,
        }
    }

    /// The transaction.
    #[must_use]
    pub const fn txn(&self) -> TxnId {
        self.txn
    }

    /// The decision on the transaction, as `decision` says.
    fn decide(&self, decision: Decision) -> Decide {
        Decide::new(self.txn, self.primary.clone(), self.deadline, decision)
    }

    /// Writes `txn u128 | primary | deadline u64`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.txn.get().to_le_bytes());
        self.primary.encode(out)?;
        out.extend_from_slice(&self.deadline.millis().to_le_bytes());
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let txn = TxnId::new(reader.read()?);
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::new(reader.read()?);
        Ok(Self::new(txn, primary, deadline))
    }
}

/// One step of an import, as its sender signs it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImportStep {
    /// Open an import.
    Open(Opening),
    /// Stage one of its parcels.
    Stage(ImportId, Parcel),
    /// Write what it staged, all at once.
    Seal(ImportId),
    /// Drop what it staged.
    Abandon(ImportId),
    /// Ask the committee to split the shard at a key, before an import:
    /// so that a span too large for one shard lands in several, each its
    /// own import. The sender must feed the span, which must hold no key
    /// of the shard, and the key must be in it or at its end.
    Divide(Asking),
    /// Prepare what a seal would write as this shard's part of a
    /// transaction across shards, which the import joins.
    Ready(ImportId, Joining),
    /// Decide the transaction a ready import joined, and close it.
    Settle(ImportId, Decision),
}

/// What [`ImportStep::Divide`] asks: a split of the shard at `at`, a key
/// of `span`, which the sender feeds, or its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asking {
    span: Span,
    at: Vec<u8>,
}

impl Asking {
    /// A split at `at`, in or at the end of `span`.
    #[must_use]
    pub fn new(span: Span, at: impl Into<Vec<u8>>) -> Self {
        Self {
            span,
            at: at.into(),
        }
    }

    /// Writes `span | at`, with its length.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.span.encode(out)?;
        oleaph_codec::put_bytes(out, &self.at)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let span = Span::decode(reader)?;
        Ok(Self::new(span, reader.bytes()?))
    }

    /// Whether `at` is in the span or at its end.
    fn bounds(&self) -> bool {
        self.span.contains(&self.at)
            || matches!(self.span.end(), End::Before(end) if *end == self.at)
    }
}

/// The tag of [`ImportStep::Open`].
const OPEN: u8 = 1;
/// The tag of [`ImportStep::Stage`].
const STAGE: u8 = 2;
/// The tag of [`ImportStep::Seal`].
const SEAL: u8 = 3;
/// The tag of [`ImportStep::Abandon`].
const ABANDON: u8 = 4;
/// The tag of [`ImportStep::Divide`].
const DIVIDE: u8 = 5;
/// The tag of [`ImportStep::Ready`].
const READY: u8 = 6;
/// The tag of [`ImportStep::Settle`].
const SETTLE: u8 = 7;
/// The tags of the decisions an [`ImportStep::Settle`] carries.
const COMMIT: u8 = 1;
const ABORT: u8 = 2;

impl ImportStep {
    /// The step's bytes: `1 opening | 2 id u128 parcel | 3 id u128 | 4 id
    /// u128 | 5 asking | 6 id u128 joining | 7 id u128 decision u8`, a
    /// commit 1 and an abort 2.
    ///
    /// # Errors
    ///
    /// When a key or the manifest is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Open(opening) => {
                out.push(OPEN);
                opening.encode(&mut out)?;
            }
            Self::Stage(id, parcel) => {
                out.push(STAGE);
                out.extend_from_slice(&id.0.to_le_bytes());
                parcel.encode(&mut out)?;
            }
            Self::Seal(id) => {
                out.push(SEAL);
                out.extend_from_slice(&id.0.to_le_bytes());
            }
            Self::Abandon(id) => {
                out.push(ABANDON);
                out.extend_from_slice(&id.0.to_le_bytes());
            }
            Self::Divide(asking) => {
                out.push(DIVIDE);
                asking.encode(&mut out)?;
            }
            Self::Ready(id, joining) => {
                out.push(READY);
                out.extend_from_slice(&id.0.to_le_bytes());
                joining.encode(&mut out)?;
            }
            Self::Settle(id, decision) => {
                out.push(SETTLE);
                out.extend_from_slice(&id.0.to_le_bytes());
                out.push(match decision {
                    Decision::Commit => COMMIT,
                    Decision::Abort | _ => ABORT,
                });
            }
        }
        Ok(out)
    }

    /// Decodes what [`ImportStep::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole step.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let step = match reader.read::<u8>()? {
            OPEN => Self::Open(Opening::decode(&mut reader)?),
            STAGE => Self::Stage(ImportId(reader.read()?), Parcel::decode(&mut reader)?),
            SEAL => Self::Seal(ImportId(reader.read()?)),
            ABANDON => Self::Abandon(ImportId(reader.read()?)),
            DIVIDE => Self::Divide(Asking::decode(&mut reader)?),
            READY => Self::Ready(ImportId(reader.read()?), Joining::decode(&mut reader)?),
            SETTLE => {
                let id = ImportId(reader.read()?);
                let decision = match reader.read::<u8>()? {
                    COMMIT => Decision::Commit,
                    ABORT => Decision::Abort,
                    other => return Err(DecodeError::Tag(other)),
                };
                Self::Settle(id, decision)
            }
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(step)
    }
}

/// Why the ledger did not take a step of an import. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unimported {
    /// An import of this id is open already.
    Taken,
    /// The span is not all the shard's, the manifest lists no parcel, or
    /// the deadline has passed.
    Unfit,
    /// No import of this id is open, or it is another sender's.
    Unknown,
    /// The parcel's digest is none the manifest lists unstaged.
    Unlisted,
    /// The parcel holds a key outside the import's span.
    Stray,
    /// Staging it would hold more than [`STAGED_BYTES`].
    Full,
    /// This many parcels are not staged yet.
    Missing(u64),
    /// The parcels' keys do not ascend from one to the next.
    Unordered,
    /// The span holds keys, and the import lands only in an empty one.
    Occupied,
    /// The shard's own rules read what its senders sign: it takes no
    /// import, which would write around them.
    Ruled,
    /// No feed of the shard's terms lets the sender import into all of
    /// the span.
    Unfed,
    /// The import joined a transaction: it is settled, and takes no other
    /// step.
    Joined,
    /// The import joined no transaction: there is nothing to settle.
    Unjoined,
}

/// The tags of [`Unimported`]'s variants, in order.
const TAKEN: u8 = 1;
const UNFIT: u8 = 2;
const UNKNOWN: u8 = 3;
const UNLISTED: u8 = 4;
const STRAY: u8 = 5;
const FULL: u8 = 6;
const MISSING: u8 = 7;
const UNORDERED: u8 = 8;
const OCCUPIED: u8 = 9;
const RULED: u8 = 10;
const UNFED: u8 = 11;
const JOINED: u8 = 12;
const UNJOINED: u8 = 13;

impl Unimported {
    /// Writes its tag, and for [`Unimported::Missing`] the count, `u64`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let tag = match self {
            Self::Taken => TAKEN,
            Self::Unfit => UNFIT,
            Self::Unknown => UNKNOWN,
            Self::Unlisted => UNLISTED,
            Self::Stray => STRAY,
            Self::Full => FULL,
            Self::Missing(missing) => {
                out.push(MISSING);
                out.extend_from_slice(&missing.to_le_bytes());
                return;
            }
            Self::Unordered => UNORDERED,
            Self::Occupied => OCCUPIED,
            Self::Ruled => RULED,
            Self::Unfed => UNFED,
            Self::Joined => JOINED,
            Self::Unjoined => UNJOINED,
        };
        out.push(tag);
    }

    /// Reads what [`Unimported::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When `reader` does not start with one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            TAKEN => Self::Taken,
            UNFIT => Self::Unfit,
            UNKNOWN => Self::Unknown,
            UNLISTED => Self::Unlisted,
            STRAY => Self::Stray,
            FULL => Self::Full,
            MISSING => Self::Missing(reader.read()?),
            UNORDERED => Self::Unordered,
            OCCUPIED => Self::Occupied,
            RULED => Self::Ruled,
            UNFED => Self::Unfed,
            JOINED => Self::Joined,
            UNJOINED => Self::Unjoined,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// What the ledger does once the imports took a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Taken {
    /// Nothing more: the step opened, staged into or abandoned this
    /// import.
    Kept(ImportId),
    /// It applies this command, at one version, and then tells the
    /// imports what came of it: [`Imports::wrote`].
    Write(ImportId, Box<Command>, Then),
    /// The sender asks the committee to split the shard at this key.
    Asked(Vec<u8>),
}

/// What becomes of an import once the command a step made of it applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Then {
    /// It closes, once its write committed: a seal.
    Close,
    /// It joins the transaction, once its part prepared: a ready.
    Join(Joining),
    /// It closes, the transaction it joined decided: a settle.
    Settled,
}

/// An open import: whose it is, what it lists and what it staged.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pending {
    owner: Principal,
    opening: Opening,
    /// The staged parcels, by their place in the manifest: none once it
    /// joined a transaction, which holds what it writes.
    staged: BTreeMap<u32, Parcel>,
    /// The transaction it joined, once ready.
    joined: Option<Joining>,
}

impl Pending {
    /// Writes `owner | opening | staged u32 | place u32* | joined`, the
    /// places of its staged parcels in order, and `joined` a flag, `u8`,
    /// then the joining when there is one; the parcels go apart.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        oleaph_codec::put_bytes(out, self.owner.as_bytes())?;
        self.opening.encode(out)?;
        let count = u32::try_from(self.staged.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for place in self.staged.keys() {
            out.extend_from_slice(&place.to_le_bytes());
        }
        match &self.joined {
            None => out.push(0),
            Some(joining) => {
                out.push(1);
                joining.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Pending::encode`] wrote: its owner, opening and
    /// joining, and the places of the parcels it staged.
    fn decode(
        reader: &mut Reader<'_>,
    ) -> Result<(Principal, Opening, Vec<u32>, Option<Joining>), DecodeError> {
        let owner = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        let opening = Opening::decode(reader)?;
        let count = reader.read::<u32>()?;
        let bytes = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(4));
        if bytes.is_none_or(|bytes| bytes > reader.remaining()) {
            return Err(DecodeError::Truncated);
        }
        let mut places = Vec::new();
        for _ in 0..count {
            let place = reader.read::<u32>()?;
            // A place the manifest does not list fails its digest, in
            // `Imports::decode`.
            if places.last().is_some_and(|last| *last >= place) {
                return Err(DecodeError::Invalid);
            }
            places.push(place);
        }
        let joined = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Joining::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok((owner, opening, places, joined))
    }
}

/// The parcels `kv` holds of `span` now, by their digests, cut as a
/// crash fault tolerant shard cuts the span it exports.
fn cut(kv: &KvState, span: &Span) -> BTreeMap<ParcelDigest, Parcel> {
    let mut export = Export::new(span.clone(), kv.version(), Cut::DEFAULT);
    let mut held = BTreeMap::new();
    while let Ok(Some(parcel)) = export.next_parcel(kv) {
        if let Ok(digest) = parcel.digest() {
            drop(held.insert(digest, parcel));
        }
    }
    held
}

/// The part of the transaction `joining` names that `shard`, holding
/// `kv`, prepares for an import of `span` that writes `batch`: it reads
/// all of the span, so that nothing lands there while it is prepared.
fn part(
    shard: &Shard,
    span: &Span,
    kv: &KvState,
    batch: &WriteBatch,
    joining: &Joining,
) -> Result<Prepare, Unimported> {
    let mut draft = Draft::new(kv.version());
    let (start, end) = span.clip(Bound::Unbounded, Bound::Unbounded);
    draft.note_range(start, end);
    for op in batch.ops() {
        match op {
            KvOp::Put { key, value } => draft.put(key.clone(), value.clone()),
            KvOp::Delete { key } => draft.delete(key.clone()),
            // A seal writes nothing else.
            _ => return Err(Unimported::Unfit),
        }
    }
    let part = draft.into_part(shard.namespace());
    let (txn, primary) = (joining.txn, joining.primary.clone());
    Prepare::alone(txn, primary, joining.deadline, part).map_err(|_| Unimported::Full)
}

/// Where `owner` asks a shard of `span` holding `kv` on `terms` split, by
/// `asking`.
fn asked(
    owner: Principal,
    asking: Asking,
    (span, kv, terms): (&Span, &KvState, &Terms),
) -> Result<Vec<u8>, Unimported> {
    let _source = terms.fed(owner, &asking.span).ok_or(Unimported::Unfed)?;
    if !asking.bounds() || span.split_at(&asking.at).is_none() {
        return Err(Unimported::Unfit);
    }
    let (start, end) = asking.span.clip(Bound::Unbounded, Bound::Unbounded);
    let (start, end) = span.clip(start, end);
    if kv.range(start, end).next().is_some() {
        return Err(Unimported::Occupied);
    }
    Ok(asking.at)
}

/// The open imports of a shard, and the parcels they staged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Imports {
    pending: BTreeMap<ImportId, Pending>,
    /// The key the last sender asked the shard split at, if any.
    asked: Option<Vec<u8>>,
}

impl Imports {
    /// Takes `step`, which `owner` signed, in a shard of `span` holding
    /// `kv` on `terms`, at `now`.
    pub(crate) fn take(
        &mut self,
        owner: Principal,
        step: ImportStep,
        (shard, kv, terms): (&Shard, &KvState, &Terms),
        now: Time,
    ) -> Result<Taken, Unimported> {
        let span = shard.span();
        match step {
            ImportStep::Open(opening) => {
                let id = opening.id;
                // Only an operator a feed lets in opens an import; the
                // later steps are the opener's alone.
                let _source = terms.fed(owner, &opening.span).ok_or(Unimported::Unfed)?;
                self.open(owner, opening, span, now)
                    .map(|()| Taken::Kept(id))
            }
            ImportStep::Stage(id, parcel) => {
                self.stage(owner, id, parcel).map(|()| Taken::Kept(id))
            }
            ImportStep::Seal(id) => {
                let batch = self.landing(owner, id, kv)?;
                Ok(Taken::Write(id, Box::new(Command::Kv(batch)), Then::Close))
            }
            ImportStep::Abandon(id) => {
                let _pending: &mut Pending = self.unjoined(owner, id)?;
                drop(self.pending.remove(&id));
                Ok(Taken::Kept(id))
            }
            ImportStep::Divide(asking) => {
                let at = asked(owner, asking, (span, kv, terms))?;
                self.asked = Some(at.clone());
                Ok(Taken::Asked(at))
            }
            ImportStep::Ready(id, joining) => {
                let batch = self.landing(owner, id, kv)?;
                let landed = self.owned(owner, id)?.opening.span.clone();
                let prepare = part(shard, &landed, kv, &batch, &joining)?;
                Ok(Taken::Write(
                    id,
                    Box::new(Command::Prepare(prepare)),
                    Then::Join(joining),
                ))
            }
            ImportStep::Settle(id, decision) => {
                let pending = self.owned(owner, id)?;
                let joining = pending.joined.as_ref().ok_or(Unimported::Unjoined)?;
                let decide = joining.decide(decision);
                Ok(Taken::Write(
                    id,
                    Box::new(Command::Decide(decide)),
                    Then::Settled,
                ))
            }
        }
    }

    /// What came of the command a step of `owner`'s import `id` made, to
    /// do `then`: `outcome`, if it applied as data.
    pub(crate) fn wrote(
        &mut self,
        owner: Principal,
        id: ImportId,
        then: Then,
        outcome: Option<&Outcome>,
    ) {
        let Ok(pending) = self.owned(owner, id) else {
            return;
        };
        match (then, outcome) {
            // Whatever the decision came to, the transaction is decided.
            (Then::Close, Some(Outcome::Committed(_))) | (Then::Settled, Some(_)) => {
                drop(self.pending.remove(&id));
            }
            (Then::Join(joining), Some(Outcome::Prepared(_))) => {
                pending.joined = Some(joining);
                pending.staged.clear();
            }
            // A write a prepared transaction's locks stopped leaves the
            // import open, to seal or ready again once that is decided.
            _ => {}
        }
    }

    /// Opens `opening` for `owner` in a shard of `span`, at `now`.
    fn open(
        &mut self,
        owner: Principal,
        opening: Opening,
        span: &Span,
        now: Time,
    ) -> Result<(), Unimported> {
        if self.pending.contains_key(&opening.id) {
            return Err(Unimported::Taken);
        }
        let (start, end) = opening.span.clip(Bound::Unbounded, Bound::Unbounded);
        let inside = span.holds(start, end);
        if !inside || opening.manifest.is_empty() || opening.deadline <= now {
            return Err(Unimported::Unfit);
        }
        let pending = Pending {
            owner,
            opening,
            staged: BTreeMap::new(),
            joined: None,
        };
        drop(self.pending.insert(pending.opening.id, pending));
        Ok(())
    }

    /// Stages `parcel` in `owner`'s import `id`, as the first unstaged
    /// parcel of the manifest with its digest.
    fn stage(&mut self, owner: Principal, id: ImportId, parcel: Parcel) -> Result<(), Unimported> {
        let staged = self.bytes();
        let pending = self.unjoined(owner, id)?;
        let digest = parcel.digest().map_err(|_| Unimported::Unlisted)?;
        let place = (0_u32..)
            .zip(&pending.opening.manifest)
            .find(|(place, listed)| **listed == digest && !pending.staged.contains_key(place))
            .map(|(place, _)| place)
            .ok_or(Unimported::Unlisted)?;
        let span = &pending.opening.span;
        if !span.contains(parcel.first()) || !span.contains(parcel.last()) {
            return Err(Unimported::Stray);
        }
        let total = staged
            .checked_add(parcel.weight())
            .ok_or(Unimported::Full)?;
        if total > STAGED_BYTES {
            return Err(Unimported::Full);
        }
        drop(pending.staged.insert(place, parcel));
        Ok(())
    }

    /// The write that lands `owner`'s import `id` in `kv`: every staged
    /// value, and as it lands, the removal of the span's other keys. The
    /// import stays open until [`Imports::wrote`] hears it applied.
    fn landing(
        &mut self,
        owner: Principal,
        id: ImportId,
        kv: &KvState,
    ) -> Result<WriteBatch, Unimported> {
        let pending = self.unjoined(owner, id)?;
        let opening = &pending.opening;
        let held = match opening.landing {
            Landing::Patch => cut(kv, &opening.span),
            Landing::Fresh | Landing::Replace => BTreeMap::new(),
        };
        // Each parcel the manifest lists, staged or held.
        let mut parcels = Vec::new();
        let mut missing = 0_u64;
        for (place, digest) in (0_u32..).zip(&opening.manifest) {
            match pending.staged.get(&place).or_else(|| held.get(digest)) {
                Some(parcel) => parcels.push(parcel),
                None => missing = missing.saturating_add(1),
            }
        }
        if missing > 0 {
            return Err(Unimported::Missing(missing));
        }
        let mut listed = BTreeSet::new();
        let mut last: Option<&[u8]> = None;
        for parcel in parcels {
            if last.is_some_and(|last| last >= parcel.first()) {
                return Err(Unimported::Unordered);
            }
            last = Some(parcel.last());
            listed.extend(parcel.entries().map(|(key, _)| key));
        }
        // What the shard held is not written again.
        let staged = pending.staged.values().flat_map(Parcel::entries);
        let mut batch = staged.fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(key, value)
        });
        let (start, end) = opening.span.clip(Bound::Unbounded, Bound::Unbounded);
        let mut present = kv.range(start, end);
        match opening.landing {
            Landing::Fresh => {
                if present.next().is_some() {
                    return Err(Unimported::Occupied);
                }
            }
            Landing::Replace | Landing::Patch => {
                let gone = present.filter(|(key, _)| !listed.contains(key));
                for (key, _) in gone {
                    batch = batch.delete(key);
                }
            }
        }
        Ok(batch)
    }

    /// Drops every import whose deadline is before `now`, telling
    /// `dropped` of each; but not one that joined a transaction, which
    /// waits for its sender to settle it.
    pub(crate) fn advance(&mut self, now: Time, mut dropped: impl FnMut(ImportId)) {
        self.pending.retain(|id, pending| {
            let keep = pending.joined.is_some() || pending.opening.deadline >= now;
            if !keep {
                dropped(*id);
            }
            keep
        });
    }

    /// The key a sender last asked the shard split at, if any: it may no
    /// longer be inside the shard's span.
    pub(crate) fn asked(&self) -> Option<&[u8]> {
        self.asked.as_deref()
    }

    /// Whether no import is open: a shard splits only then.
    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// What the state tree holds of import `id`: its record, without the
    /// parcels, which the manifest names by their digests. `None` when it
    /// is not open.
    pub(crate) fn content(&self, id: ImportId) -> Option<Vec<u8>> {
        let pending = self.pending.get(&id)?;
        let mut bytes = Vec::new();
        // Writing to a vector does not fail, and a record that decoded or
        // opened fits its prefixes.
        let _written = pending.encode(&mut bytes);
        Some(bytes)
    }

    /// Every open import's id.
    pub(crate) fn ids(&self) -> impl Iterator<Item = ImportId> + '_ {
        self.pending.keys().copied()
    }

    /// Writes `count u32 | pending* | asked`, `asked` a flag, `u8`, then
    /// the key with its length when there is one, and returns the staged
    /// parcels in the same order, each to go in a chunk of its own.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<Vec<Vec<u8>>> {
        let count = u32::try_from(self.pending.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        let mut parcels = Vec::new();
        for pending in self.pending.values() {
            pending.encode(out)?;
            for parcel in pending.staged.values() {
                let mut bytes = Vec::new();
                parcel.encode(&mut bytes)?;
                parcels.push(bytes);
            }
        }
        match &self.asked {
            None => out.push(0),
            Some(at) => {
                out.push(1);
                oleaph_codec::put_bytes(out, at)?;
            }
        }
        Ok(parcels)
    }

    /// Reads what [`Imports::encode`] wrote off `reader`, taking each
    /// staged parcel from `parcels` in turn, and checking it against its
    /// digest.
    pub(crate) fn decode<'p>(
        reader: &mut Reader<'_>,
        parcels: &mut impl Iterator<Item = &'p [u8]>,
    ) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let mut imports = Self::default();
        for _ in 0..count {
            let (owner, opening, places, joined) = Pending::decode(reader)?;
            let mut staged = BTreeMap::new();
            for place in places {
                let mut bytes = Reader::new(parcels.next().ok_or(DecodeError::Truncated)?);
                let parcel = Parcel::decode(&mut bytes)?;
                bytes.finish()?;
                let listed = usize::try_from(place)
                    .ok()
                    .and_then(|place| opening.manifest.get(place));
                let digest = parcel.digest().ok();
                let parcel = (digest.as_ref() == listed)
                    .then_some(parcel)
                    .ok_or(DecodeError::Invalid)?;
                drop(staged.insert(place, parcel));
            }
            let id = opening.id;
            let pending = Pending {
                owner,
                opening,
                staged,
                joined,
            };
            if imports.pending.insert(id, pending).is_some() {
                return Err(DecodeError::Invalid);
            }
        }
        imports.asked = match reader.read::<u8>()? {
            0 => None,
            1 => Some(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(imports)
    }

    /// The bytes of keys and values staged.
    fn bytes(&self) -> u64 {
        self.pending
            .values()
            .flat_map(|pending| pending.staged.values())
            .map(Parcel::weight)
            .fold(0, u64::saturating_add)
    }

    /// `owner`'s import `id`.
    fn owned(&mut self, owner: Principal, id: ImportId) -> Result<&mut Pending, Unimported> {
        self.pending
            .get_mut(&id)
            .filter(|pending| pending.owner == owner)
            .ok_or(Unimported::Unknown)
    }

    /// `owner`'s import `id`, which joined no transaction yet.
    fn unjoined(&mut self, owner: Principal, id: ImportId) -> Result<&mut Pending, Unimported> {
        let pending = self.owned(owner, id)?;
        match pending.joined {
            None => Ok(pending),
            Some(_) => Err(Unimported::Joined),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::num::NonZeroU64;

    use oleaph_codec::Reader;
    use oleaph_crypto::Principal;
    use oleaph_shard::{Applied, Shard, ShardState};
    use oleaph_storage::{
        Command, Cut, End, Export, KvState, NamespaceId, Outcome, Parcel, Span, Version, WriteBatch,
    };
    use proptest::prelude::*;

    use super::{Asking, ImportId, ImportStep, Imports, Joining, Landing, Opening, Unimported};
    use crate::block::{Block, Ingress, Nonce, Order, SignedIngress};
    use crate::checkpoint::CheckpointCertificate;
    use crate::core::Annals;
    use crate::fixture::{caller, key, vouchers};
    use crate::replica::feeds::Feed;
    use crate::replica::receipts::{Lookup, Receipt};
    use crate::replica::terms::{Setting, Terms};
    use crate::replica::{Ledger, Settled, Writers};
    use crate::view::{Time, View};
    use crate::vote::Justify;

    /// The deadline of the tests' imports.
    const DEADLINE: Time = Time::new(1_000);
    /// The expiry of the tests' ingress: past the deadline.
    const EXPIRY: Time = Time::new(10_000);

    /// The parcels of `pairs`, cut after about `target` bytes each.
    pub(crate) fn parcels(pairs: &[(&str, &str)], target: u64) -> Vec<Parcel> {
        let mut kv = KvState::default();
        let batch = pairs.iter().fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(*key, *value)
        });
        let _outcome = kv.apply(Version::new(1), Command::Kv(batch));
        let cut = Cut::new(NonZeroU64::new(target).unwrap(), NonZeroU64::MAX);
        let mut export = Export::new(Span::FULL, Version::new(1), cut);
        std::iter::from_fn(|| export.next_parcel(&kv).unwrap()).collect()
    }

    /// `pairs` in one parcel.
    fn parcels_of(pairs: &[(&str, &str)]) -> Vec<Parcel> {
        let one = parcels(pairs, u64::MAX >> 1);
        assert_eq!(one.len(), 1, "one parcel");
        one
    }

    /// The setting that lets the tests' client feed a shard every key.
    pub(crate) fn feeding() -> Setting {
        let client = Principal::of(&caller().verifying_key());
        Setting::Feed(Feed::new(client, NamespaceId::DEFAULT, Span::FULL))
    }

    /// A ledger of `state` whose terms let the tests' client feed it
    /// every key.
    pub(crate) fn fed(state: ShardState) -> Ledger {
        Ledger::new(state).on(Terms::first().with(feeding()))
    }

    /// Import `id` of `span`, landing as `landing`, listing `parcels`.
    pub(crate) fn opening(id: u128, span: Span, landing: Landing, parcels: &[Parcel]) -> Opening {
        let manifest = parcels.iter().map(|parcel| parcel.digest().unwrap());
        Opening::new(
            ImportId::new(id),
            span,
            landing,
            manifest.collect(),
            DEADLINE,
        )
    }

    /// `step`, which the key seeded `signer` signed for `shard` with
    /// `nonce`, as a block holds it.
    pub(crate) fn signed(shard: &Shard, signer: u64, nonce: u8, step: &ImportStep) -> Vec<u8> {
        signed_bytes(shard, signer, nonce, step.encode().unwrap())
    }

    /// An import of `command` for `shard`, as [`signed`] signs it: the
    /// tests' client's when `signer` is 0.
    fn signed_bytes(shard: &Shard, signer: u64, nonce: u8, command: Vec<u8>) -> Vec<u8> {
        let by = if signer == 0 { caller() } else { key(signer) };
        let sender = Principal::of(&by.verifying_key());
        let ingress = Ingress::new(EXPIRY, Nonce::new([nonce; 16]), sender, command);
        Order::Import(SignedIngress::sign(&by, shard, ingress)).encode()
    }

    /// The tests' client's `steps`, one block, at `time`.
    fn steps(ledger: &mut Ledger, view: u64, time: u64, steps: &[ImportStep]) -> Vec<Settled> {
        let shard = ledger.shard().clone();
        let orders = steps
            .iter()
            .zip(u8::try_from(view.checked_mul(16).unwrap()).unwrap()..)
            .map(|(step, nonce)| signed(&shard, 0, nonce, step))
            .collect();
        let block = Block::new(View::new(view), Justify::Genesis, Time::new(time), orders);
        ledger.apply(&block, &vouchers())
    }

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
    }

    fn put(pairs: &[(&str, &str)]) -> ShardState {
        let mut state = ShardState::default();
        let batch = pairs.iter().fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(*key, *value)
        });
        let _applied = state.apply(Version::new(1), Command::Kv(batch));
        state
    }

    const PAIRS: [(&str, &str); 4] = [("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")];

    #[test]
    fn an_import_lands_whole_at_one_version() {
        let parcels = parcels(&PAIRS, 1);
        assert!(parcels.len() > 1, "{} parcels", parcels.len());
        let mut ledger = fed(put(&[("x", "kept")]));
        let id = ImportId::new(7);
        let open = ImportStep::Open(opening(7, span("a", "m"), Landing::Fresh, &parcels));
        let mut taken = vec![open];
        // In any order: each finds its place by its digest.
        taken.extend(
            parcels
                .iter()
                .rev()
                .map(|parcel| ImportStep::Stage(id, parcel.clone())),
        );
        let settled = steps(&mut ledger, 1, 0, &taken);
        assert!(
            settled
                .iter()
                .all(|settled| *settled == Settled::Imported(id)),
            "{settled:?}"
        );
        assert_eq!(ledger.kv().get(b"a"), None, "not before the seal");
        assert_eq!(ledger.attested(), ledger.afresh(), "staged in the tree");
        assert_eq!(
            steps(&mut ledger, 2, 0, &[ImportStep::Seal(id)]),
            [Settled::Applied(Applied::Data(Outcome::Committed(
                Version::new(2)
            )))],
            "one version"
        );
        for (key, value) in PAIRS {
            assert_eq!(ledger.kv().get(key.as_bytes()), Some(value.as_bytes()));
        }
        assert_eq!(ledger.kv().get(b"x"), Some(b"kept".as_slice()), "outside");
        assert_eq!(ledger.attested(), ledger.afresh(), "closed in the tree");
        assert_eq!(
            steps(&mut ledger, 3, 0, &[ImportStep::Seal(id)]),
            [Settled::Unimported(Unimported::Unknown)],
            "sealed once"
        );
        let first = signed(ledger.shard(), 0, 16, &taken[0]);
        let _again = ledger.apply(
            &Block::untimed(View::new(4), Justify::Genesis, vec![first]),
            &vouchers(),
        );
        let ingress = Ingress::new(
            EXPIRY,
            Nonce::new([16; 16]),
            Principal::of(&caller().verifying_key()),
            taken[0].encode().unwrap(),
        );
        assert_eq!(
            ledger.lookup(&ingress),
            Lookup::Settled(Receipt::Imported),
            "its receipt"
        );
    }

    #[test]
    fn a_replacing_import_removes_what_it_does_not_hold() {
        let parcels = parcels(&PAIRS[..2], 64);
        let mut ledger = fed(put(&[("a", "old"), ("c", "gone"), ("x", "kept")]));
        let id = ImportId::new(1);
        let fresh = opening(1, span("a", "m"), Landing::Fresh, &parcels);
        let replace = opening(1, span("a", "m"), Landing::Replace, &parcels);
        let stage = ImportStep::Stage(id, parcels[0].clone());
        let refused = steps(
            &mut ledger,
            1,
            0,
            &[ImportStep::Open(fresh), stage.clone(), ImportStep::Seal(id)],
        );
        assert_eq!(
            refused[2],
            Settled::Unimported(Unimported::Occupied),
            "fresh"
        );
        let settled = steps(
            &mut ledger,
            2,
            0,
            &[
                ImportStep::Abandon(id),
                ImportStep::Open(replace),
                stage,
                ImportStep::Seal(id),
            ],
        );
        assert!(
            matches!(
                settled[3],
                Settled::Applied(Applied::Data(Outcome::Committed(_)))
            ),
            "{settled:?}"
        );
        assert_eq!(ledger.kv().get(b"a"), Some(b"1".as_slice()), "replaced");
        assert_eq!(ledger.kv().get(b"b"), Some(b"2".as_slice()), "added");
        assert_eq!(ledger.kv().get(b"c"), None, "removed");
        assert_eq!(ledger.kv().get(b"x"), Some(b"kept".as_slice()), "outside");
        assert_eq!(ledger.attested(), ledger.afresh());
    }

    #[test]
    fn only_an_operator_a_feed_lets_in_opens_an_import_and_only_inside_it() {
        let parcels = parcels(&PAIRS, 64);
        let client = Principal::of(&caller().verifying_key());
        let feed = Feed::new(client, NamespaceId::new(3), span("a", "m"));
        // Writers that leave the client out: an import needs none.
        let writers = Writers::Only(BTreeSet::from([Principal::of(&key(1).verifying_key())]));
        let mut ledger = Ledger::new(ShardState::default())
            .writers(writers)
            .on(Terms::first().with(Setting::Feed(feed)));
        let open = |id, span| ImportStep::Open(opening(id, span, Landing::Fresh, &parcels));
        assert_eq!(
            steps(
                &mut ledger,
                1,
                0,
                &[
                    open(1, span("a", "n")),
                    open(2, span("0", "b")),
                    open(3, span("b", "m"))
                ],
            ),
            [
                Settled::Unimported(Unimported::Unfed),
                Settled::Unimported(Unimported::Unfed),
                Settled::Imported(ImportId::new(3)),
            ],
            "past its end, before its start, within"
        );
        let shard = ledger.shard().clone();
        let theirs = signed(&shard, 1, 1, &open(4, span("b", "c")));
        let block = Block::untimed(View::new(2), Justify::Genesis, vec![theirs]);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            [Settled::Unimported(Unimported::Unfed)],
            "a writer it does not feed"
        );
        let mut unfed = Ledger::new(ShardState::default());
        assert_eq!(
            steps(&mut unfed, 1, 0, &[open(5, Span::FULL)]),
            [Settled::Unimported(Unimported::Unfed)],
            "no feed at all"
        );
    }

    #[test]
    fn steps_out_of_turn_are_refused() {
        let parcels = parcels(&PAIRS, 1);
        let id = ImportId::new(3);
        let open =
            |span, listed: &[Parcel]| ImportStep::Open(opening(3, span, Landing::Fresh, listed));
        let mut ledger = fed(ShardState::default());
        let refused = |unimported| Settled::Unimported(unimported);
        assert_eq!(
            steps(
                &mut ledger,
                1,
                0,
                &[
                    open(span("a", "m"), &[]),
                    open(span("a", "m"), &parcels),
                    open(span("a", "m"), &parcels),
                    ImportStep::Stage(id, parcels[0].clone()),
                    ImportStep::Stage(id, parcels[0].clone()),
                    ImportStep::Seal(id),
                    ImportStep::Stage(ImportId::new(4), parcels[1].clone()),
                ],
            ),
            [
                refused(Unimported::Unfit),
                Settled::Imported(id),
                refused(Unimported::Taken),
                Settled::Imported(id),
                refused(Unimported::Unlisted),
                refused(Unimported::Missing(3)),
                refused(Unimported::Unknown),
            ],
            "no manifest, taken, staged twice, early, unknown"
        );
        let shard = ledger.shard().clone();
        let theirs = signed(&shard, 2, 1, &ImportStep::Abandon(id));
        let block = Block::untimed(View::new(2), Justify::Genesis, vec![theirs]);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            [refused(Unimported::Unknown)],
            "another's"
        );
        let stray = opening(5, span("a", "b"), Landing::Fresh, &parcels);
        let late = Opening::new(
            ImportId::new(6),
            span("a", "b"),
            Landing::Fresh,
            Vec::new(),
            Time::ZERO,
        );
        let backwards: Vec<_> = parcels.iter().rev().cloned().collect();
        let unordered = opening(8, span("a", "m"), Landing::Fresh, &backwards);
        let mut taken = vec![
            ImportStep::Open(stray),
            ImportStep::Stage(ImportId::new(5), parcels[2].clone()),
            ImportStep::Open(late),
            ImportStep::Open(unordered),
        ];
        taken.extend(
            parcels
                .iter()
                .map(|parcel| ImportStep::Stage(ImportId::new(8), parcel.clone())),
        );
        taken.push(ImportStep::Seal(ImportId::new(8)));
        let settled = steps(&mut ledger, 3, 0, &taken);
        assert_eq!(settled[1], refused(Unimported::Stray), "outside the span");
        let straddling = parcels_of(&[("a", "1"), ("b", "2")]);
        let partly = opening(9, span("a", "b"), Landing::Fresh, &straddling);
        let straddler = ImportId::new(9);
        assert_eq!(
            steps(
                &mut ledger,
                4,
                0,
                &[
                    ImportStep::Open(partly),
                    ImportStep::Stage(straddler, straddling[0].clone())
                ],
            )[1],
            refused(Unimported::Stray),
            "its last key outside"
        );
        assert_eq!(settled[2], refused(Unimported::Unfit), "past its deadline");
        assert_eq!(
            settled.last(),
            Some(&refused(Unimported::Unordered)),
            "listed backwards"
        );
        assert_eq!(ledger.attested(), ledger.afresh());
    }

    #[test]
    fn an_import_past_its_deadline_is_dropped() {
        let parcels = parcels(&PAIRS, 64);
        let id = ImportId::new(1);
        let mut ledger = fed(ShardState::default());
        let open = ImportStep::Open(opening(1, span("a", "m"), Landing::Fresh, &parcels));
        let _opened = steps(&mut ledger, 1, 0, &[open]);
        assert_ne!(ledger.attested(), ledger.afresh_without_imports(), "open");
        let _on = steps(&mut ledger, 2, DEADLINE.get(), &[]);
        assert_ne!(
            ledger.attested(),
            ledger.afresh_without_imports(),
            "open at it"
        );
        let past = DEADLINE.get() + 1;
        assert_eq!(
            steps(&mut ledger, 3, past, &[ImportStep::Abandon(id)]),
            [Settled::Unimported(Unimported::Unknown)],
            "dropped past it"
        );
        assert_eq!(ledger.attested(), ledger.afresh(), "and from the tree");
        assert_eq!(ledger.attested(), ledger.afresh_without_imports());
    }

    #[test]
    fn a_ruled_shard_takes_no_import() {
        #[derive(Debug)]
        struct Nothing;
        impl crate::replica::Rules for Nothing {
            fn read(
                &self,
                _kv: &KvState,
                _sender: Principal,
                _command: &[u8],
            ) -> Result<Command, crate::replica::Disallowed> {
                Err(crate::replica::Disallowed::new("nothing"))
            }
        }
        let mut ledger = Ledger::new(ShardState::default()).ruled(std::sync::Arc::new(Nothing));
        let open = ImportStep::Open(opening(
            1,
            span("a", "m"),
            Landing::Fresh,
            &parcels(&PAIRS, 64),
        ));
        assert_eq!(
            steps(&mut ledger, 1, 0, &[open]),
            [Settled::Unimported(Unimported::Ruled)]
        );
        let garbled = signed_bytes(ledger.shard(), 0, 99, b"garbage".to_vec());
        let block = Block::untimed(View::new(2), Justify::Genesis, vec![garbled]);
        assert_eq!(ledger.apply(&block, &vouchers()), [Settled::Garbled]);
    }

    #[test]
    fn a_seal_waits_for_a_prepared_transaction() {
        use oleaph_storage::{Deadline, Draft, NamespaceId, Prepare, Primary, TxnId};

        let mut state = ShardState::default();
        let mut draft = Draft::new(state.kv().version());
        draft.put("b", "v");
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "b"),
            Deadline::new(0),
            draft.into_part(NamespaceId::DEFAULT),
        );
        let _prepared = state.apply(Version::new(1), Command::Prepare(prepare.unwrap()));
        let mut ledger = fed(state);
        let parcels = parcels(&PAIRS, 64);
        let id = ImportId::new(1);
        let mut taken = vec![ImportStep::Open(opening(
            1,
            span("a", "m"),
            Landing::Replace,
            &parcels,
        ))];
        taken.extend(
            parcels
                .iter()
                .map(|parcel| ImportStep::Stage(id, parcel.clone())),
        );
        taken.push(ImportStep::Seal(id));
        let settled = steps(&mut ledger, 1, 0, &taken);
        assert!(
            matches!(
                settled.last(),
                Some(Settled::Applied(Applied::Data(Outcome::Aborted(_))))
            ),
            "{settled:?}"
        );
        assert_eq!(
            steps(&mut ledger, 2, 0, &[ImportStep::Abandon(id)]),
            [Settled::Imported(id)],
            "still open"
        );
    }

    /// Joining transaction `txn`, decided in the default namespace.
    fn joining(txn: u128) -> Joining {
        use oleaph_storage::{Deadline, NamespaceId, Primary, TxnId};
        Joining::new(
            TxnId::new(txn),
            Primary::new(NamespaceId::DEFAULT, "a"),
            Deadline::new(5_000),
        )
    }

    /// `ledger` with import `id` of `parcels` of `a..m` opened in view
    /// `view`, landing in place of what is there, staged, and readied to
    /// join transaction `txn`: what came of the ready.
    fn readied(
        ledger: &mut Ledger,
        (view, id, txn): (u64, u128, u128),
        parcels: &[Parcel],
    ) -> Settled {
        let import = ImportId::new(id);
        let mut taken = vec![ImportStep::Open(opening(
            id,
            span("a", "m"),
            Landing::Replace,
            parcels,
        ))];
        taken.extend(
            parcels
                .iter()
                .map(|parcel| ImportStep::Stage(import, parcel.clone())),
        );
        taken.push(ImportStep::Ready(import, joining(txn)));
        let settled = steps(ledger, view, 0, &taken);
        settled.last().cloned().unwrap()
    }

    #[test]
    fn a_ready_import_holds_its_span_until_its_sender_settles_it() {
        use oleaph_storage::{Decision, TxnId};

        let parcels = parcels(&PAIRS[..2], 64);
        let mut ledger = fed(put(&[("c", "old"), ("x", "kept")]));
        let id = ImportId::new(1);
        assert!(
            matches!(
                readied(&mut ledger, (1, 1, 5), &parcels),
                Settled::Applied(Applied::Data(Outcome::Prepared(_)))
            ),
            "prepared"
        );
        assert_eq!(ledger.kv().get(b"a"), None, "held back");
        assert!(ledger.kv().prepared(TxnId::new(5)).is_some());
        assert_eq!(ledger.attested(), ledger.afresh(), "joined in the tree");
        let others = [
            ImportStep::Stage(id, parcels[0].clone()),
            ImportStep::Seal(id),
            ImportStep::Abandon(id),
            ImportStep::Ready(id, joining(6)),
        ];
        assert_eq!(
            steps(&mut ledger, 2, 0, &others),
            vec![Settled::Unimported(Unimported::Joined); 4],
            "settled, nothing else"
        );
        // Another import into the span waits for the lock.
        let other = ImportId::new(2);
        let mut landing = vec![ImportStep::Open(opening(
            2,
            span("a", "m"),
            Landing::Replace,
            &parcels,
        ))];
        landing.extend(
            parcels
                .iter()
                .map(|parcel| ImportStep::Stage(other, parcel.clone())),
        );
        landing.push(ImportStep::Seal(other));
        let locked = steps(&mut ledger, 3, 0, &landing);
        assert!(
            matches!(
                locked.last(),
                Some(Settled::Applied(Applied::Data(Outcome::Aborted(_))))
            ),
            "{locked:?}"
        );
        // Past its deadline, it waits still: only its sender settles it.
        let late = DEADLINE.get() + 1;
        let _dropped = steps(&mut ledger, 4, late, &[]);
        let commit = ImportStep::Settle(id, Decision::Commit);
        let shard = ledger.shard().clone();
        let foreign = signed(&shard, 3, 200, &commit);
        let block = Block::new(
            View::new(5),
            Justify::Genesis,
            Time::new(late),
            vec![foreign],
        );
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            [Settled::Unimported(Unimported::Unknown)],
            "another's"
        );
        let settled = steps(&mut ledger, 6, late, std::slice::from_ref(&commit));
        assert!(
            matches!(
                settled[..],
                [Settled::Applied(Applied::Data(Outcome::Committed(_)))]
            ),
            "{settled:?}"
        );
        assert_eq!(ledger.kv().get(b"a"), Some(b"1".as_slice()), "landed");
        assert_eq!(ledger.kv().get(b"c"), None, "replaced");
        assert_eq!(ledger.kv().get(b"x"), Some(b"kept".as_slice()));
        assert_eq!(
            steps(&mut ledger, 7, late, &[commit]),
            [Settled::Unimported(Unimported::Unknown)],
            "closed"
        );
        assert_eq!(ledger.attested(), ledger.afresh(), "closed in the tree");
    }

    #[test]
    fn a_ready_import_settled_as_aborted_lands_nothing() {
        use oleaph_storage::Decision;

        let parcels = parcels(&PAIRS[..2], 64);
        let mut ledger = fed(put(&[("c", "old")]));
        let id = ImportId::new(1);
        let unjoined = [
            ImportStep::Open(opening(1, span("a", "m"), Landing::Replace, &parcels)),
            ImportStep::Settle(id, Decision::Commit),
            ImportStep::Abandon(id),
        ];
        assert_eq!(
            steps(&mut ledger, 1, 0, &unjoined)[1],
            Settled::Unimported(Unimported::Unjoined),
            "nothing to settle"
        );
        let _readied = readied(&mut ledger, (2, 1, 5), &parcels);
        let settled = steps(
            &mut ledger,
            3,
            0,
            &[ImportStep::Settle(id, Decision::Abort)],
        );
        assert!(
            matches!(
                settled[..],
                [Settled::Applied(Applied::Data(Outcome::Aborted(_)))]
            ),
            "{settled:?}"
        );
        assert_eq!(ledger.kv().get(b"a"), None, "nothing landed");
        assert_eq!(
            ledger.kv().get(b"c"),
            Some(b"old".as_slice()),
            "nothing left"
        );
        assert_eq!(
            steps(&mut ledger, 4, 0, &[ImportStep::Abandon(id)]),
            [Settled::Unimported(Unimported::Unknown)],
            "closed"
        );
    }

    #[test]
    fn staged_parcels_survive_a_checkpoint() {
        let parcels = parcels(&PAIRS, 1);
        let id = ImportId::new(9);
        let mut ledger = fed(ShardState::default());
        let open = opening(9, span("a", "m"), Landing::Fresh, &parcels);
        let mut taken = vec![ImportStep::Open(open)];
        taken.extend(
            parcels
                .iter()
                .skip(1)
                .map(|parcel| ImportStep::Stage(id, parcel.clone())),
        );
        let _staged = steps(&mut ledger, 1, 0, &taken);
        let snapshot = ledger.snapshot(&Annals::default()).unwrap();
        let certificate = CheckpointCertificate::new(*snapshot.checkpoint(), BTreeMap::new());
        let mut fresh = fed(ShardState::default());
        let _restarted = fresh.restart(&certificate, &ledger.encoded()).unwrap();
        assert_eq!(fresh, ledger, "as staged");
        assert_eq!(fresh.attested(), ledger.attested(), "the same root");
        let mut recovered = crate::core::Recovered::default();
        recovered.note(crate::core::Record::Checkpoint(certificate));
        recovered.rest_on(ledger.encoded(), Annals::default());
        let replayed = fed(ShardState::default())
            .replay(&recovered, vouchers())
            .unwrap();
        assert_eq!(replayed, ledger, "replayed from the kept state");
        let last = [
            ImportStep::Stage(id, parcels[0].clone()),
            ImportStep::Seal(id),
        ];
        let settled = steps(&mut fresh, 2, 0, &last);
        assert!(
            matches!(
                settled[1],
                Settled::Applied(Applied::Data(Outcome::Committed(_)))
            ),
            "{settled:?}"
        );
        assert_eq!(fresh.kv().get(b"d"), Some(b"4".as_slice()));
    }

    #[test]
    fn each_open_import_has_a_leaf_of_its_own() {
        let parcels = parcels(&PAIRS, 64);
        let mut ledger = fed(ShardState::default());
        let open = |id| ImportStep::Open(opening(id, span("a", "m"), Landing::Fresh, &parcels));
        let _opened = steps(&mut ledger, 1, 0, &[open(1), open(2)]);
        let _abandoned = steps(&mut ledger, 2, 0, &[ImportStep::Abandon(ImportId::new(1))]);
        assert_eq!(ledger.attested(), ledger.afresh(), "the other's stays");
        assert_ne!(ledger.attested(), ledger.afresh_without_imports());
    }

    #[test]
    fn staged_bytes_add_up_and_a_place_is_staged_once() {
        let cut = parcels(&PAIRS, 1);
        let owner = Principal::of(&caller().verifying_key());
        let mut imports = Imports::default();
        let opened = opening(1, Span::FULL, Landing::Fresh, &cut);
        imports
            .open(owner, opened, &Span::FULL, Time::ZERO)
            .unwrap();
        for parcel in cut.iter().take(2) {
            imports
                .stage(owner, ImportId::new(1), parcel.clone())
                .unwrap();
        }
        let staged: u64 = cut.iter().take(2).map(Parcel::weight).sum();
        assert_eq!(imports.bytes(), staged);
        let mut bytes = Vec::new();
        let chunks = imports.encode(&mut bytes).unwrap();
        // The places close the record, before the flags of no joining and
        // of no key asked: stage the first place twice.
        let places = bytes.len() - 14;
        bytes.truncate(places);
        bytes.extend_from_slice(&2_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
        let twice = [chunks[0].as_slice(), chunks[0].as_slice()];
        assert_eq!(
            Imports::decode(&mut Reader::new(&bytes), &mut twice.into_iter()),
            Err(oleaph_codec::DecodeError::Invalid)
        );
    }

    #[test]
    fn staging_past_the_bound_is_refused() {
        // Each key and its value weigh half the bound: two fill it.
        let half = usize::try_from(super::STAGED_BYTES >> 1).unwrap();
        let value = "v".repeat(half.checked_sub(1).unwrap());
        let pairs = [("a", value.as_str()), ("b", value.as_str()), ("c", "")];
        let cut = parcels(&pairs, 1);
        assert_eq!(cut.len(), 3, "a parcel each");
        let owner = Principal::of(&caller().verifying_key());
        let mut imports = Imports::default();
        let opened = opening(1, Span::FULL, Landing::Fresh, &cut);
        imports
            .open(owner, opened, &Span::FULL, Time::ZERO)
            .unwrap();
        let id = ImportId::new(1);
        assert_eq!(imports.stage(owner, id, cut[0].clone()), Ok(()));
        assert_eq!(
            imports.stage(owner, id, cut[1].clone()),
            Ok(()),
            "up to the bound"
        );
        assert_eq!(
            imports.stage(owner, id, cut[2].clone()),
            Err(Unimported::Full),
            "a key past it"
        );
    }

    #[test]
    fn a_parcel_weighs_its_keys_and_values() {
        let cut = parcels(&[("ab", "cde"), ("f", "")], 64);
        let weights: u64 = cut.iter().map(Parcel::weight).sum();
        assert_eq!(weights, 6);
    }

    /// `pairs` cut as a crash fault tolerant shard exports them.
    fn exported(pairs: &[(&str, &[u8])]) -> Vec<Parcel> {
        let mut kv = KvState::default();
        let batch = pairs.iter().fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(*key, *value)
        });
        let _outcome = kv.apply(Version::new(1), Command::Kv(batch));
        let mut export = Export::new(Span::FULL, Version::new(1), Cut::DEFAULT);
        std::iter::from_fn(|| export.next_parcel(&kv).unwrap()).collect()
    }

    #[test]
    fn a_patch_stages_only_the_parcels_the_shard_does_not_hold() {
        // A value as large as a parcel aims at cuts a parcel of its own.
        let large = |byte: u8| vec![byte; 1 << 20];
        let (one, two, three) = (large(1), large(2), large(3));
        let before = exported(&[("a", &one), ("b", &two), ("c", &three)]);
        assert_eq!(before.len(), 3, "a parcel each");
        let mut ledger = fed(put(&[("z", "outside")]));
        let mut taken = vec![ImportStep::Open(opening(
            1,
            span("a", "m"),
            Landing::Replace,
            &before,
        ))];
        let replaced = ImportId::new(1);
        taken.extend(
            before
                .iter()
                .map(|parcel| ImportStep::Stage(replaced, parcel.clone())),
        );
        taken.push(ImportStep::Seal(replaced));
        let settled = steps(&mut ledger, 1, 0, &taken);
        assert!(
            matches!(settled.last(), Some(Settled::Applied(_))),
            "{settled:?}"
        );
        let changed = large(4);
        let after = exported(&[("a", &one), ("b", &changed)]);
        let id = ImportId::new(2);
        let patch = ImportStep::Open(opening(2, span("a", "m"), Landing::Patch, &after));
        assert_eq!(
            steps(&mut ledger, 2, 0, &[patch, ImportStep::Seal(id)]),
            [
                Settled::Imported(id),
                Settled::Unimported(Unimported::Missing(1))
            ],
            "the changed parcel is not held"
        );
        assert_eq!(
            steps(
                &mut ledger,
                3,
                0,
                &[
                    ImportStep::Stage(id, after[1].clone()),
                    ImportStep::Seal(id)
                ]
            )
            .last(),
            Some(&Settled::Applied(Applied::Data(Outcome::Committed(
                Version::new(3)
            )))),
            "staged, it seals"
        );
        assert_eq!(ledger.kv().get(b"a"), Some(one.as_slice()), "held");
        assert_eq!(ledger.kv().get(b"b"), Some(changed.as_slice()), "staged");
        assert_eq!(ledger.kv().get(b"c"), None, "no longer listed");
        assert_eq!(ledger.kv().get(b"z"), Some(b"outside".as_slice()));
        assert_eq!(
            ledger
                .kv()
                .versions(b"a")
                .map(oleaph_storage::Versions::newest),
            Some(Version::new(2)),
            "what it held is not written again"
        );
        let drifted = exported(&[("a", &two)]);
        let drift = ImportId::new(3);
        let reopen = ImportStep::Open(opening(3, span("a", "m"), Landing::Patch, &drifted));
        assert_eq!(
            steps(&mut ledger, 4, 0, &[reopen, ImportStep::Seal(drift)]),
            [
                Settled::Imported(drift),
                Settled::Unimported(Unimported::Missing(1))
            ],
            "a parcel the span does not hold as listed"
        );
    }

    #[test]
    fn a_sender_asks_the_shard_split_only_in_an_empty_span_it_feeds() {
        let terms = Terms::first().with(Setting::Feed(Feed::new(
            Principal::of(&caller().verifying_key()),
            NamespaceId::DEFAULT,
            span("k", "t"),
        )));
        let mut ledger = Ledger::new(put(&[("b", "1"), ("x", "2")])).on(terms.clone());
        let ask = |span: Span, at: &str| ImportStep::Divide(Asking::new(span, at));
        assert_eq!(
            steps(&mut ledger, 1, 0, &[ask(span("a", "t"), "k")]),
            [Settled::Unimported(Unimported::Unfed)],
            "a span it does not feed"
        );
        assert_eq!(
            steps(
                &mut ledger,
                2,
                0,
                &[ask(span("k", "m"), "p"), ask(span("k", "m"), "j")]
            ),
            [
                Settled::Unimported(Unimported::Unfit),
                Settled::Unimported(Unimported::Unfit)
            ],
            "a key outside the span"
        );
        assert_eq!(ledger.asked(), None, "none asked");
        assert_eq!(
            steps(&mut ledger, 3, 0, &[ask(span("k", "m"), "m")]),
            [Settled::Asked(b"m".to_vec())],
            "at the span's end"
        );
        assert_eq!(ledger.asked(), Some(b"m".as_slice()));
        assert_eq!(
            steps(&mut ledger, 4, 0, &[ask(span("k", "t"), "k")]),
            [Settled::Asked(b"k".to_vec())],
            "at its start, in place of the one before"
        );
        assert_eq!(ledger.asked(), Some(b"k".as_slice()));
        assert_eq!(ledger.attested(), ledger.afresh(), "no version taken");
        let mut occupied = Ledger::new(put(&[("m", "3")])).on(terms);
        assert_eq!(
            steps(&mut occupied, 1, 0, &[ask(span("k", "t"), "n")]),
            [Settled::Unimported(Unimported::Occupied)],
            "not where the span holds a key"
        );
        assert_eq!(occupied.asked(), None);
    }

    fn unimported() -> impl Strategy<Value = Unimported> {
        prop_oneof![
            Just(Unimported::Taken),
            Just(Unimported::Unfit),
            Just(Unimported::Unknown),
            Just(Unimported::Unlisted),
            Just(Unimported::Stray),
            Just(Unimported::Full),
            any::<u64>().prop_map(Unimported::Missing),
            Just(Unimported::Unordered),
            Just(Unimported::Occupied),
            Just(Unimported::Ruled),
            Just(Unimported::Unfed),
            Just(Unimported::Joined),
            Just(Unimported::Unjoined),
        ]
    }

    fn pairs() -> impl Strategy<Value = Vec<(String, String)>> {
        proptest::collection::btree_map("[a-f]{1,3}", "[a-z]{0,6}", 1..12)
            .prop_map(|pairs| pairs.into_iter().collect())
    }

    fn cut(pairs: &[(String, String)], target: u64) -> Vec<Parcel> {
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        parcels(&pairs, target)
    }

    proptest! {
        #[test]
        fn steps_round_trip(
            pairs in pairs(),
            target in 1_u64..64,
            id in any::<u128>(),
            which in 0_u8..8,
        ) {
            let parcels = cut(&pairs, target);
            let step = match which {
                0 => ImportStep::Open(opening(id, Span::FULL, Landing::Replace, &parcels)),
                1 => ImportStep::Stage(ImportId::new(id), parcels[0].clone()),
                2 => ImportStep::Seal(ImportId::new(id)),
                3 => ImportStep::Abandon(ImportId::new(id)),
                4 => ImportStep::Ready(ImportId::new(id), joining(id)),
                5 => ImportStep::Settle(ImportId::new(id), oleaph_storage::Decision::Commit),
                6 => ImportStep::Settle(ImportId::new(id), oleaph_storage::Decision::Abort),
                _ => ImportStep::Divide(Asking::new(span("a", "m"), pairs[0].0.clone())),
            };
            prop_assert_eq!(ImportStep::decode(&step.encode().unwrap()), Ok(step));
        }

        #[test]
        fn refusals_round_trip(unimported in unimported()) {
            let mut bytes = Vec::new();
            unimported.encode(&mut bytes);
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Unimported::decode(&mut reader), Ok(unimported));
            prop_assert!(reader.finish().is_ok());
        }

        #[test]
        fn imports_round_trip(
            pairs in pairs(),
            target in 1_u64..64,
            staged in 0_usize..12,
            asked in proptest::option::of("[a-f]{1,3}"),
            joined in proptest::option::of(any::<u128>()),
        ) {
            let parcels = cut(&pairs, target);
            let mut imports = Imports::default();
            let owner = Principal::of(&caller().verifying_key());
            let opened = opening(1, Span::FULL, Landing::Fresh, &parcels);
            imports.open(owner, opened, &Span::FULL, Time::ZERO).unwrap();
            for parcel in parcels.iter().take(staged) {
                imports.stage(owner, ImportId::new(1), parcel.clone()).unwrap();
            }
            imports.asked = asked.map(String::into_bytes);
            if let Some(txn) = joined {
                let pending = imports.pending.get_mut(&ImportId::new(1)).unwrap();
                pending.joined = Some(joining(txn));
                pending.staged.clear();
            }
            let mut bytes = Vec::new();
            let chunks = imports.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            let mut rest = chunks.iter().map(Vec::as_slice);
            prop_assert_eq!(Imports::decode(&mut reader, &mut rest), Ok(imports));
            prop_assert!(reader.finish().is_ok());
            prop_assert!(rest.next().is_none());
        }

        #[test]
        fn arbitrary_steps_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..160)) {
            drop(ImportStep::decode(&bytes));
            let mut parcels = std::iter::once(bytes.as_slice());
            drop(Imports::decode(&mut Reader::new(&bytes), &mut parcels));
        }
    }
}
