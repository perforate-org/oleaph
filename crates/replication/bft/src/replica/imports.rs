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
//! draft   the digest of the part a ready would prepare, of what is staged
//!         as the shard holds it now
//! ready   as a seal, but prepared as this shard's part of a transaction
//!         across shards rather than written: the import joins it
//! settle  decide the transaction a ready import joined, as it was decided
//!         at its primary
//! ```
//!
//! An import that lands in several shards at once lands in all or none,
//! as one transaction across shards: the sender drafts each shard's part,
//! readies each with the outline of them all, and decides the transaction
//! at its primary, one of these shards. The primary's committee records
//! the decision, which the other shards, and the crash fault tolerant
//! shard the keys come from, then take on the proofs the
//! [`grounds`](super::grounds) of any transaction across shards need.
//! The sender commits before the deadline; past it, the primary aborts
//! what it holds ready and undecided itself, so that no ready import
//! holds its span locked for good if the sender is gone. A ready import
//! decided another way than by its settle, as anyone who runs into its
//! lock may resolve it, is closed with it.
//!
//! Each import is its sender's: nobody else stages, seals or abandons it.
//! An import is dropped once the ledger's clock passes its deadline, as
//! receipts are, and the shard does not split while one is open. What is staged is part of the ledger's state, so
//! that every member seals the same values; it is bounded by
//! [`STAGED_BYTES`] across all the imports of the shard.
//!
//! `specs/import/import.qnt` models it.

use crate::rejection::{Faulty as _, Undone};
use oleaph_storage::PagedError;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::Shard;
use oleaph_storage::{
    Command, Cut, Deadline, Decide, Decision, Draft, End, Export, FieldedState, KvOp, MAX_PARTS,
    Outcome, Outline, Parcel, ParcelDigest, Part, PartDigest, Prepare, Primary, Span, Spans, TxnId,
    Version, WriteBatch,
};

use super::terms::Terms;
use crate::view::Time;

/// The most bytes of keys and values the imports of a shard stage at
/// once, as much as a shard holds before it splits by default.
pub const STAGED_BYTES: u64 = oleaph_shard::Ceiling::BFT.bytes().get();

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
/// transaction, where it is decided, the deadline its parts carry, and
/// the outline of its parts in the shards it lands in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joining {
    txn: TxnId,
    primary: Primary,
    deadline: Deadline,
    outline: Outline,
}

impl Joining {
    /// The import joins transaction `txn`, decided at `primary`, whose
    /// sender means to decide it before `deadline`, made of the parts
    /// `outline` names.
    #[must_use]
    pub const fn new(txn: TxnId, primary: Primary, deadline: Deadline, outline: Outline) -> Self {
        Self {
            txn,
            primary,
            deadline,
            outline,
        }
    }

    /// Where the transaction is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// When its sender means to have decided it.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// Whether `shard` holds the primary key, and so decides it.
    fn decides_in(&self, shard: &Shard) -> bool {
        shard.namespace() == self.primary.namespace() && shard.keys().contains(self.primary.key())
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

    /// Writes `txn u128 | primary | deadline u64 | parts u32 | part*`,
    /// each part's digest 32 bytes, in digest order.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.txn.get().to_le_bytes());
        self.primary.encode(out)?;
        out.extend_from_slice(&self.deadline.micros().to_le_bytes());
        let parts = self.outline.parts();
        let count = u32::try_from(parts.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for part in parts {
            out.extend_from_slice(part.as_bytes());
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let txn = TxnId::new(reader.read()?);
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::from_micros(reader.read()?);
        let count = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        if count > MAX_PARTS {
            return Err(DecodeError::Invalid);
        }
        let mut parts = Vec::new();
        for _ in 0..count {
            parts.push(PartDigest::new(reader.read()?));
        }
        // An outline names its parts once each, in order.
        let outline = Outline::of(parts.iter().copied())
            .filter(|outline| outline.parts() == parts.as_slice())
            .ok_or(DecodeError::Invalid)?;
        Ok(Self::new(txn, primary, deadline, outline))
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
    /// Tell the digest of the part a ready would prepare, of what is
    /// staged, at the shard's version now, which the ready reads at.
    Draft(ImportId),
    /// Prepare what a seal would write as this shard's part of a
    /// transaction across shards, which the import joins, as drafted.
    Ready(ImportId, Joining),
    /// Decide the transaction a ready import joined, and close it: on the
    /// grounds a decision on it needs, which the order that carries the
    /// step attaches.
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
/// The tag of [`ImportStep::Draft`].
const DRAFT: u8 = 8;
impl ImportStep {
    /// The step's bytes: `1 opening | 2 id u128 parcel | 3 id u128 | 4 id
    /// u128 | 5 asking | 6 id u128 joining | 7 id u128 decision u8 | 8 id
    /// u128`, a commit 1 and an abort 2.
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
                decision.encode(&mut out);
            }
            Self::Draft(id) => {
                out.push(DRAFT);
                out.extend_from_slice(&id.0.to_le_bytes());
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
                Self::Settle(id, Decision::decode(&mut reader)?)
            }
            DRAFT => Self::Draft(ImportId(reader.read()?)),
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
    /// The span is not all the shard's, or the shard is to hand keys over
    /// to another, or take them; the manifest lists no parcel; or the
    /// deadline has passed.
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
    /// The import was not drafted: there is no part to ready.
    Undrafted,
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
const UNDRAFTED: u8 = 14;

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
            Self::Undrafted => UNDRAFTED,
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
            UNDRAFTED => Self::Undrafted,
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
    /// The import drafted the part of this digest.
    Drafted(ImportId, PartDigest),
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
    /// The version its last draft read at, which a ready reads at too.
    drafted: Option<Version>,
    /// The transaction it joined, once ready.
    joined: Option<Joining>,
}

impl Pending {
    /// Writes `owner | opening | staged u32 | place u32* | drafted |
    /// joined`, the places of its staged parcels in order, `drafted` a
    /// flag, `u8`, then the version, `u64`, when there is one, and
    /// `joined` a flag, then the joining when there is one; the parcels go
    /// apart.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        crate::wire::put_principal(out, self.owner)?;
        self.opening.encode(out)?;
        let count = u32::try_from(self.staged.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for place in self.staged.keys() {
            out.extend_from_slice(&place.to_le_bytes());
        }
        match self.drafted {
            None => out.push(0),
            Some(at) => {
                out.push(1);
                out.extend_from_slice(&at.get().to_le_bytes());
            }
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

    /// Reads what [`Pending::encode`] wrote: the import with nothing
    /// staged, and the places of the parcels it staged.
    fn decode(reader: &mut Reader<'_>) -> Result<(Self, Vec<u32>), DecodeError> {
        let owner = crate::wire::read_principal(reader)?;
        let opening = Opening::decode(reader)?;
        let count = reader.read::<u32>()?;
        // Nothing is set aside for the count: a count past the bytes left
        // ends at the first place that is not there.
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
        let drafted = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Version::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let joined = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Joining::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let pending = Self {
            owner,
            opening,
            staged: BTreeMap::new(),
            drafted,
            joined,
        };
        Ok((pending, places))
    }
}

/// The parcels `kv` holds of `span` now, by their digests, cut as a
/// crash fault tolerant shard cuts the span it exports.
fn cut(kv: &FieldedState, span: &Span) -> Result<BTreeMap<ParcelDigest, Parcel>, PagedError> {
    let mut export = Export::new(span.clone(), kv.version(), Cut::DEFAULT);
    let mut held = BTreeMap::new();
    while let Ok(Some(parcel)) = export.next_parcel(kv)? {
        if let Ok(digest) = parcel.digest() {
            drop(held.insert(digest, parcel));
        }
    }
    Ok(held)
}

/// The moment `now` is, as a deadline counts it.
pub(crate) const fn moment(now: Time) -> Deadline {
    Deadline::from_micros(now.get().div_euclid(1_000))
}

/// The part of a transaction across shards that `shard` prepares for an
/// import of `span` that writes `batch`, read at `at`: it reads all of
/// the span, so that nothing lands there while it is prepared, and
/// nothing changed there since `at`.
fn part(shard: &Shard, span: &Span, at: Version, batch: &WriteBatch) -> Result<Part, Unimported> {
    let mut draft = Draft::new(at);
    let (start, end) = span.clip(Bound::Unbounded, Bound::Unbounded);
    draft.note_range(start, end);
    for op in batch.ops() {
        match op {
            KvOp::Put {
                key,
                value,
                lifetime,
            } => draft.put_for(key.clone(), value.clone(), *lifetime),
            KvOp::Delete { key } => draft.delete(key.clone()),
            // A seal writes nothing else.
            _ => return Err(Unimported::Unfit),
        }
    }
    Ok(draft.into_part(shard.namespace()))
}

/// Where `owner` asks a shard that holds the keys `held`, `kv`, on `terms` split, by
/// `asking`.
fn asked(
    owner: Principal,
    asking: Asking,
    (held, kv, terms): (&Spans, &FieldedState, &Terms),
) -> Result<Vec<u8>, Undone<Unimported>> {
    let _source = terms.fed(owner, &asking.span).ok_or(Unimported::Unfed)?;
    if !asking.bounds() || held.split_at(&asking.at).is_none() {
        return Err(Unimported::Unfit.into());
    }
    let (start, end) = asking.span.clip(Bound::Unbounded, Bound::Unbounded);
    let first = kv.range(start, end).next().transpose().faulty()?;
    if first.is_some() {
        return Err(Unimported::Occupied.into());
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
        (shard, kv, terms): (&Shard, &FieldedState, &Terms),
        now: Time,
    ) -> Result<Taken, Undone<Unimported>> {
        let held = shard.keys();
        match step {
            ImportStep::Open(opening) => {
                let id = opening.id;
                // Only an operator a feed lets in opens an import; the
                // later steps are the opener's alone.
                let _source = terms.fed(owner, &opening.span).ok_or(Unimported::Unfed)?;
                if terms.is_conveying() {
                    return Err(Unimported::Unfit.into());
                }
                self.open(owner, opening, held, now)?;
                Ok(Taken::Kept(id))
            }
            ImportStep::Stage(id, parcel) => {
                self.stage(owner, id, parcel)?;
                Ok(Taken::Kept(id))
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
                let at = asked(owner, asking, (held, kv, terms))?;
                self.asked = Some(at.clone());
                Ok(Taken::Asked(at))
            }
            ImportStep::Draft(id) => {
                let batch = self.landing(owner, id, kv)?;
                let pending = self.owned(owner, id)?;
                let at = kv.version();
                let digest = part(shard, &pending.opening.span, at, &batch)?
                    .digest()
                    .map_err(|_| Unimported::Full)?;
                pending.drafted = Some(at);
                Ok(Taken::Drafted(id, digest))
            }
            ImportStep::Ready(id, joining) => {
                let at = self
                    .owned(owner, id)?
                    .drafted
                    .ok_or(Unimported::Undrafted)?;
                let batch = self.landing(owner, id, kv)?;
                let pending = self.owned(owner, id)?;
                let part = part(shard, &pending.opening.span, at, &batch)?;
                let (txn, primary) = (joining.txn, joining.primary.clone());
                let outline = joining.outline.clone();
                let prepare = Prepare::new(txn, primary, joining.deadline, outline, part);
                Ok(Taken::Write(
                    id,
                    Box::new(Command::Prepare(prepare)),
                    Then::Join(joining),
                ))
            }
            ImportStep::Settle(id, decision) => {
                let pending = self.owned(owner, id)?;
                let joining = pending.joined.as_ref().ok_or(Unimported::Unjoined)?;
                // Past the deadline, the primary aborted it as the block
                // began: no commit comes after.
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

    /// Opens `opening` for `owner` in a shard that holds the keys `held`, at
    /// `now`.
    fn open(
        &mut self,
        owner: Principal,
        opening: Opening,
        held: &Spans,
        now: Time,
    ) -> Result<(), Unimported> {
        if self.pending.contains_key(&opening.id) {
            return Err(Unimported::Taken);
        }
        let (start, end) = opening.span.clip(Bound::Unbounded, Bound::Unbounded);
        let inside = held.holds(start, end);
        if !inside || opening.manifest.is_empty() || opening.deadline <= now {
            return Err(Unimported::Unfit);
        }
        let pending = Pending {
            owner,
            opening,
            staged: BTreeMap::new(),
            drafted: None,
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
        kv: &FieldedState,
    ) -> Result<WriteBatch, Undone<Unimported>> {
        let pending = self.unjoined(owner, id)?;
        let opening = &pending.opening;
        let held = match opening.landing {
            Landing::Patch => cut(kv, &opening.span).faulty()?,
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
            return Err(Unimported::Missing(missing).into());
        }
        let mut listed = BTreeSet::new();
        let mut last: Option<&[u8]> = None;
        for parcel in parcels {
            if last.is_some_and(|last| last >= parcel.first()) {
                return Err(Unimported::Unordered.into());
            }
            last = Some(parcel.last());
            listed.extend(parcel.entries().map(|(key, _)| key));
        }
        // What the shard held is not written again.
        let staged = pending.staged.values().flat_map(Parcel::entries);
        let mut batch = staged.fold(WriteBatch::new(), |batch, (key, stored)| {
            batch.put_for(key, stored.value(), stored.lifetime())
        });
        let (start, end) = opening.span.clip(Bound::Unbounded, Bound::Unbounded);
        let mut present = kv.range(start, end);
        match opening.landing {
            Landing::Fresh => {
                if present.next().transpose().faulty()?.is_some() {
                    return Err(Unimported::Occupied.into());
                }
            }
            Landing::Replace | Landing::Patch => {
                let gone = present.filter_map(|record| {
                    let gone = |(key, _): &(Cow<'_, [u8]>, _)| !listed.contains(&**key);
                    record.map(|entry| Some(entry).filter(gone)).transpose()
                });
                for entry in gone {
                    batch = batch.delete(entry.faulty()?.0);
                }
            }
        }
        Ok(batch)
    }

    /// Drops every import whose deadline is before `now`, telling
    /// `dropped` of each, but not one that joined a transaction: that
    /// closes once the transaction is decided, as `kv` of a shard `shard`
    /// holds it, and the decisions this returns, which abort each one
    /// whose deadline passed undecided at its primary here, decide it.
    pub(crate) fn advance(
        &mut self,
        now: Time,
        (shard, kv): (&Shard, &FieldedState),
        mut dropped: impl FnMut(ImportId),
    ) -> Vec<Decide> {
        let mut aborts = Vec::new();
        self.pending.retain(|id, pending| {
            let keep = match &pending.joined {
                None => pending.opening.deadline >= now,
                // Decided another way than by its settle.
                Some(joining) if kv.prepared(joining.txn).is_none() => false,
                Some(joining)
                    if joining.decides_in(shard) && joining.deadline.has_passed(moment(now)) =>
                {
                    aborts.push(joining.decide(Decision::Abort));
                    false
                }
                Some(_) => true,
            };
            if !keep {
                dropped(*id);
            }
            keep
        });
        aborts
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
            let (mut pending, places) = Pending::decode(reader)?;
            for place in places {
                let mut bytes = Reader::new(parcels.next().ok_or(DecodeError::Truncated)?);
                let parcel = Parcel::decode(&mut bytes)?;
                bytes.finish()?;
                let listed = usize::try_from(place)
                    .ok()
                    .and_then(|place| pending.opening.manifest.get(place));
                let digest = parcel.digest().ok();
                let parcel = (digest.as_ref() == listed)
                    .then_some(parcel)
                    .ok_or(DecodeError::Invalid)?;
                drop(pending.staged.insert(place, parcel));
            }
            let id = pending.opening.id;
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
pub(crate) mod tests;
