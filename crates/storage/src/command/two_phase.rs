//! Transactions across shards: two-phase commit, as Percolator runs it.
//!
//! A transaction that touches several shards cannot commit in one log
//! entry, since each shard has a log of its own. It commits in two phases
//! instead, each phase a command in the log of every shard it touched:
//!
//! 1. **Prepare.** Each shard checks the part of the transaction it holds,
//!    as it checks a [`Transaction`]: nothing it read changed since its
//!    read version, and no other prepared transaction holds a key it
//!    touches. If so, the shard *prepares* it: it holds the writes back
//!    and locks every key the transaction read or writes, so that nothing
//!    can change them, and nothing can read what it writes, until the
//!    transaction is decided.
//! 2. **Decide.** Once every shard prepared, the *primary*, the shard that
//!    holds the primary key, is told to commit. That entry is the commit
//!    point: the transaction committed exactly when the primary applied
//!    it. The other shards are then told the same, and apply the writes
//!    they held back. When a shard refuses to prepare, every shard is told
//!    to abort.
//!
//! Each prepare also carries the transaction's [`Outline`], the digest of
//! every part, and a shard prepares only a part the outline names: what
//! the outline names is the transaction, so a coordinator that cannot be
//! trusted cannot pass off part of it as the whole.
//!
//! A part may change edges of the shard's graph too
//! ([`Part::changing`]), an edge between two shards at one end on each.
//! What it takes at an end is only that the vertex stays, so any number of
//! transactions add edges at one vertex at once; the shard checks that,
//! and the edge itself when one is removed, as it prepares the part, and
//! changes its graph as it is told to commit
//! (`specs/edges/edges.qnt`). It may change the labels and the properties of
//! the shard's vertices as well: two parts that change the same, or that
//! give one property values of two types, wait for each other.
//!
//! Every shard records each decision it applies, so a decision told twice
//! is told once, a prepare that arrives after its transaction was decided
//! locks nothing, and a commit can never be undone by a late abort: the
//! abort answers that the transaction committed. Whoever finds a lock left
//! behind past its [`Deadline`](crate::Deadline), its coordinator gone,
//! asks the primary how it was decided, and aborts it there when it was
//! not: the primary's log orders that abort and the coordinator's commit,
//! so they agree.
//!
//! A transaction whose parts are all one, on one shard, has nobody to agree
//! with: it commits in one command, [`Whole`](crate::Whole), whose copies
//! are told what became of the first by the same record of decisions.
//!
//! A commit has a moment, the same on every shard, so that a read as of a
//! moment sees all of a transaction or none of it
//! ([`KvState::as_of`](crate::KvState::as_of),
//! `specs/snapshot/snapshot.qnt`). A shard answers a prepare with the
//! moment it prepared at; the primary commits past every one of them, and
//! the others are told the moment it did.
//!
//! Decisions are kept until a [`Collect`] forgets them, in two steps over
//! every shard (`specs/collect/collect.qnt`): first a fence, after which a
//! shard holds no lock of any transaction whose deadline is before the
//! fence, and prepares no part of one, then forgetting the decisions of
//! those transactions. Once every shard is fenced, no one can come to ask
//! how they were decided. Until then someone may, and a fenced primary that
//! never prepared its part says it aborted: the parts are prepared all at
//! once, so another shard may hold one when the primary's never came.
//!
//! Every shard held all the locks of the transaction at its commit point,
//! so its reads on every shard were still current then: committed
//! transactions are serializable, each at its commit point. Between the
//! commit point and the decision reaching a shard, that shard holds the
//! part locked, so a transaction on it alone that read a key the part
//! writes must not commit either: a logged one aborts as it applies, and
//! one that only read is checked the same way by
//! [`KvState::confirm`](crate::KvState::confirm).

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::{Id, Lasting, Lasts};
use oleaph_graph::EdgeIntents;

use crate::across::{Deadline, Moments, Primary, Stamp, TxnId};
use crate::command::app::AppName;
use crate::command::body::Release;
use crate::command::kept::running::leaving::Leaving;
use crate::command::outcall::cause::Cause;
use crate::command::outcall::message::Delivery;
use crate::command::txn::Transaction;
use crate::error::{Error, Result};
use crate::group::{holds_reached, meets};
use crate::span::{SpaceId, Span, Spans};
use crate::version::Version;

pub use self::course::Halting;
pub(crate) use self::course::{Claimed, Course};

mod course;

/// The first phase on one shard: its part of the transaction, to check and
/// lock, with the outline of the whole transaction, which must name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepare {
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
    outline: Outline,
    part: Part,
}

impl Prepare {
    /// Prepares `part`, this shard's part of the transaction `id`, made of
    /// the parts `outline` names, which commits when the shard that holds
    /// `primary` commits it. Its coordinator means to decide it before
    /// `deadline`.
    #[must_use]
    pub const fn new(
        id: TxnId,
        primary: Primary,
        deadline: Deadline,
        outline: Outline,
        part: Part,
    ) -> Self {
        Self {
            id,
            primary,
            deadline,
            outline,
            part,
        }
    }

    /// Prepares `part` as the whole of the transaction `id`, as
    /// [`Prepare::new`] does: its outline names `part` alone.
    ///
    /// # Errors
    ///
    /// When the part is too large to encode.
    pub fn alone(id: TxnId, primary: Primary, deadline: Deadline, part: Part) -> Result<Self> {
        let outline = Outline::alone(&part)?;
        Ok(Self::new(id, primary, deadline, outline, part))
    }

    /// The transaction it is part of.
    #[must_use]
    pub const fn id(&self) -> TxnId {
        self.id
    }

    /// Where it is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// Until when its coordinator may still be at work on it.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// Every part of the transaction.
    #[must_use]
    pub const fn outline(&self) -> &Outline {
        &self.outline
    }

    /// This shard's part.
    #[must_use]
    pub const fn part(&self) -> &Part {
        &self.part
    }

    /// Which turn of its transaction this is: the first, unless the call that
    /// wrote it was made again with answers that it had stopped for.
    #[must_use]
    pub fn turn(&self) -> u32 {
        self.part.claim().map_or(0, Claimed::turn)
    }

    /// Whether the call that wrote it stopped for answers: then it is never to
    /// commit.
    #[must_use]
    pub fn halts(&self) -> bool {
        self.part.claim().is_some_and(Claimed::halts)
    }

    /// The call that stopped for answers, if this shard is to have its requests
    /// sent.
    #[must_use]
    pub fn halting(&self) -> Option<&Halting> {
        self.part.claim()?.halting()
    }

    /// What this shard's part reads and writes.
    #[must_use]
    pub const fn transaction(&self) -> &Transaction {
        self.part.transaction()
    }

    pub(crate) fn into_transaction(self) -> Transaction {
        self.part.into_transaction()
    }

    /// Whether it reads, writes or decides anything in `span`, which its
    /// shard holds, or gives some of it away.
    pub(crate) fn touches(&self, span: &Span) -> bool {
        let decided =
            self.primary.space() == self.part.space() && span.contains(self.primary.key());
        let mut vgps = self.part.edges().reached();
        decided
            || self.transaction().touches(span)
            || vgps.any(|vgps| meets(span, &vgps))
            || self.part.leaves().is_some_and(|left| left.touches(span))
            || self.part.gives().is_some_and(|given| given.overlaps(span))
    }

    /// Whether it is decided at or after `at`: which half of a split at
    /// `at` keeps it.
    pub(crate) fn is_decided_from(&self, at: &[u8]) -> bool {
        self.primary.is_from(at)
    }

    /// The digest of this shard's part, if the outline names it.
    pub(crate) fn listed(&self) -> Option<PartDigest> {
        self.part
            .digest()
            .ok()
            .filter(|digest| self.outline.names(*digest))
    }

    /// Whether this shard's part is in `held` of `space`. The primary
    /// key may be anywhere.
    #[must_use]
    pub fn fits(&self, space: SpaceId, held: &Spans) -> bool {
        self.part.space() == space && self.part.fits(held)
    }

    /// Appends `id u128 | primary | deadline u64 | outline | part`, the
    /// primary as [`Primary`], the outline as [`Outline`] and the part as
    /// [`Part`] encode them, its writes possibly none.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.id.encode(out);
        self.primary.encode(out).map_err(Error::too_large)?;
        self.deadline.encode(out);
        self.outline.encode(out);
        self.part.encode(out)
    }

    /// Reads a prepare written by [`Prepare::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = TxnId::decode(reader)?;
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        let outline = Outline::decode(reader)?;
        Ok(Self::new(
            id,
            primary,
            deadline,
            outline,
            Part::decode(reader)?,
        ))
    }
}

/// A transaction that lies on one shard whole, made of one part as one
/// across shards is of several.
///
/// What two phases are for is that no shard commits before every other can.
/// Where there is no other, the shard commits its part as it finds that it
/// can: in one entry of its log, which nothing comes between. It checks the
/// part as it checks one it prepares, and aborts it when it cannot commit
/// now. Either way it records its decision as one it was told, so the
/// command may be sent again: whichever comes later finds the transaction
/// decided (`commitWhole` in `specs/txn/txn.qnt`).
///
/// Its deadline is until when it may be sent: the decision is forgotten
/// only after that, and one behind the fence does not commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Whole(Prepare);

impl Whole {
    /// The transaction `id`, which is `part` and no more: `None` when the
    /// part hands keys to another shard, or takes them, which is never all
    /// there is to it.
    ///
    /// Its decision is kept with `primary`, a key of the shard, until
    /// `deadline` at least.
    ///
    /// # Errors
    ///
    /// When the part is too large to encode.
    pub fn new(
        id: TxnId,
        primary: Primary,
        deadline: Deadline,
        part: Part,
    ) -> Result<Option<Self>> {
        if part.hands().is_some() {
            return Ok(None);
        }
        Prepare::alone(id, primary, deadline, part).map(|prepare| Some(Self(prepare)))
    }

    /// The transaction as one to prepare.
    #[must_use]
    pub const fn prepare(&self) -> &Prepare {
        &self.0
    }

    pub(crate) fn into_prepare(self) -> Prepare {
        self.0
    }

    /// What it reads and writes, when that is keys alone, and no app wrote
    /// it: as one the shard decides without keeping the decision.
    pub(crate) fn into_transaction(self) -> Option<Transaction> {
        let Part {
            transaction,
            by: None,
            edges,
            handing: None,
            ..
        } = self.0.part
        else {
            return None;
        };
        edges.is_empty().then_some(transaction)
    }

    /// Whether all of it, and the key its decision is kept with, is in
    /// `held` of `space`.
    pub(crate) fn fits(&self, space: SpaceId, held: &Spans) -> bool {
        let primary = self.0.primary();
        let decides = primary.space() == space && held.contains(primary.key());
        decides && self.0.fits(space, held)
    }

    /// Appends `id u128 | primary | deadline u64 | part`, as [`Prepare`]
    /// encodes them: the outline is of the part alone.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.0.id().encode(out);
        self.0.primary().encode(out).map_err(Error::too_large)?;
        self.0.deadline().encode(out);
        self.0.part().encode(out)
    }

    /// Reads what [`Whole::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = TxnId::decode(reader)?;
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        let part = Part::decode(reader)?;
        let whole = Self::new(id, primary, deadline, part);
        whole.ok().flatten().ok_or(DecodeError::Invalid)
    }
}

/// The context of a part's digest.
const PART: &str = "oleaph 2026-11 transaction part";
/// The context of an outline's digest.
const OUTLINE: &str = "oleaph 2026-11 transaction outline";

/// The context the digests of claims are derived in.
const CLAIM: &str = "oleaph 2026-12 call claim";

/// The most parts an outline names: far more shards than one transaction
/// should touch, and few enough to decode without fear.
pub const MAX_PARTS: usize = 1024;

/// How many bytes a part's digest takes.
const PART_LEN: usize = 32;

/// One shard's part of a transaction across shards: what it reads and
/// writes in one space. Its writes may be none, on a shard it only
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    space: SpaceId,
    transaction: Transaction,
    /// The app, at the version of its digest, whose call ran ahead to
    /// write it, if one did: boxed, as parts travel inside futures that
    /// grow with them.
    by: Option<Box<Author>>,
    /// What it does to edges and vertices of the shard's graph, and read
    /// there.
    edges: Box<EdgeIntents>,
    /// The span it hands to another shard, or takes from one, if it does:
    /// boxed, as `by` is.
    handing: Option<Box<Handing>>,
}

impl Part {
    /// `transaction`, in `space`.
    #[must_use]
    pub fn new(space: SpaceId, transaction: Transaction) -> Self {
        Self {
            space,
            transaction,
            by: None,
            edges: Box::default(),
            handing: None,
        }
    }

    /// The part with `edges` to change in the shard's graph as well, when
    /// it commits: of each, the ends the shard holds.
    #[must_use]
    pub fn changing(self, edges: EdgeIntents) -> Self {
        Self {
            edges: Box::new(edges),
            ..self
        }
    }

    /// What it does to edges and vertices of the shard's graph, and read
    /// there.
    #[must_use]
    pub const fn edges(&self) -> &EdgeIntents {
        &self.edges
    }

    /// The part with a span that changes hands as well, when it commits.
    #[must_use]
    pub fn handing(self, handing: Handing) -> Self {
        Self {
            handing: Some(Box::new(handing)),
            ..self
        }
    }

    /// The span that changes hands with it, if one does.
    #[must_use]
    pub fn hands(&self) -> Option<&Handing> {
        self.handing.as_deref()
    }

    /// The span it gives away, if it gives one.
    pub(crate) fn gives(&self) -> Option<&Span> {
        self.hands()
            .filter(|handing| handing.way() == Way::Give)
            .map(Handing::span)
    }

    /// Whether `held` holds every key it touches, and the partitions of
    /// every vertex it read or changes an edge of, and the keys that what it
    /// leaves goes with.
    /// A span it hands on the shard holds, and one it takes it does not.
    #[must_use]
    pub fn fits(&self, held: &Spans) -> bool {
        let hands = self.hands().is_none_or(|handing| handing.fits(held));
        let leaves = self.leaves().is_none_or(|left| left.fits(held));
        self.transaction.fits(held) && holds_reached(held, &self.edges) && hands && leaves
    }

    /// The part as a call of `app`, of the version `release`, wrote it: it
    /// may write the app's area and what its grants open, which the shard
    /// checks, with the version the app runs there and the format it writes.
    #[must_use]
    pub fn by(self, app: AppName, release: impl Into<Release>) -> Self {
        self.written_by(Author {
            app,
            release: release.into(),
            claim: None,
            left: Leaving::default(),
        })
    }

    /// The part as [`Part::by`] says, as a shard found it running the call
    /// on what `claim` says.
    #[must_use]
    pub(crate) fn claimed(self, app: AppName, release: Release, claim: Claimed) -> Self {
        self.written_by(Author {
            app,
            release,
            claim: Some(claim),
            left: Leaving::default(),
        })
    }

    /// The part, of a call of an app, that leaves `left` on its shard as it
    /// commits, whatever else the call did there. A part of no app's call
    /// leaves nothing.
    #[must_use]
    pub fn leaving(mut self, left: Leaving) -> Self {
        if let Some(author) = &mut self.by {
            author.left = left;
        }
        self
    }

    /// What it leaves on its shard besides what it writes, if a call of an
    /// app wrote it.
    pub(crate) fn leaves(&self) -> Option<&Leaving> {
        self.writer().map(Author::leaves)
    }

    /// What brought the call, if this part notes that it ran.
    pub(crate) fn cause(&self) -> Option<Cause> {
        self.leaves()?.cause()
    }

    /// The delivery of the message it takes, if it takes one.
    pub(crate) fn delivers(&self) -> Option<Delivery> {
        match self.cause()? {
            Cause::Message(delivery) => Some(delivery),
            Cause::Answer(_) | Cause::Daemon(_) => None,
        }
    }

    fn written_by(self, author: Author) -> Self {
        Self {
            by: Some(Box::new(author)),
            ..self
        }
    }

    /// Whose call wrote it, if one of an app did.
    #[must_use]
    pub fn writer(&self) -> Option<&Author> {
        self.by.as_deref()
    }

    fn claim(&self) -> Option<&Claimed> {
        self.writer()?.claim.as_ref()
    }

    /// The space its keys are keys of.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// What it reads and writes.
    #[must_use]
    pub const fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    pub(crate) fn into_transaction(self) -> Transaction {
        self.transaction
    }

    /// Whether all stays as it is when it commits, whoever wrote it.
    #[must_use]
    pub fn only_reads(&self) -> bool {
        self.transaction.writes().is_empty()
            && self.edges.is_read_only()
            && self.leaves().is_none_or(Leaving::is_empty)
            && self.handing.is_none()
    }

    /// The digest an outline names it by: the hash of its encoding.
    ///
    /// # Errors
    ///
    /// When the part is too large to encode.
    pub fn digest(&self) -> Result<PartDigest> {
        let mut encoded = Vec::new();
        self.encode(&mut encoded)?;
        Ok(PartDigest(hash(PART, &encoded)))
    }

    /// Appends `space u32 | transaction | by | edges | handing`, the
    /// transaction as [`Transaction`] encodes it, `by` a 0 for no app, or
    /// a 1, the app's name length prefixed and its release, or a 2, the same
    /// and the claim the shard found it from, as `Claimed::encode` does, each followed
    /// by what it leaves, as `Leaving::encode` writes it,
    /// the edges as [`EdgeIntents::encode`] writes them, and `handing` a 0
    /// for none, or as `Handing::encode` writes it.
    ///
    /// # Errors
    ///
    /// When it is too large.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        self.transaction.encode(out)?;
        match self.by.as_deref() {
            None => out.push(0),
            Some(Author {
                app,
                release,
                claim,
                left,
            }) => {
                out.push(if claim.is_some() { 2 } else { 1 });
                app.encode(out)?;
                release.encode(out);
                if let Some(claim) = claim {
                    claim.encode(out)?;
                }
                left.encode(out)?;
            }
        }
        let edges = self.edges.encode(out).map_err(io::Error::other);
        edges.map_err(Error::too_large)?;
        match self.hands() {
            None => out.push(0),
            Some(handing) => handing.encode(out).map_err(Error::too_large)?,
        }
        Ok(())
    }

    /// Reads a part written by [`Part::encode`].
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        let part = Self::new(space, Transaction::decode(reader)?);
        let part = match reader.read::<u8>()? {
            0 => part,
            1 => {
                let app = AppName::decode(reader)?;
                part.by(app, Release::decode(reader)?)
                    .leaving(Leaving::decode(reader)?)
            }
            2 => {
                let app = AppName::decode(reader)?;
                let release = Release::decode(reader)?;
                part.claimed(app, release, Claimed::decode(reader)?)
                    .leaving(Leaving::decode(reader)?)
            }
            _ => return Err(DecodeError::Invalid),
        };
        let part = part.changing(EdgeIntents::decode(reader)?);
        match reader.read::<u8>()? {
            0 => Ok(part),
            way => Ok(part.handing(Handing::decode(way, reader)?)),
        }
    }
}

/// The app whose call wrote a part, at the version it ran, the claim a
/// shard found that from, if it did, and what the part leaves on its shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    app: AppName,
    release: Release,
    claim: Option<Claimed>,
    left: Leaving,
}

impl Author {
    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The version of it that ran.
    #[must_use]
    pub const fn release(&self) -> Release {
        self.release
    }

    /// What its call leaves on the shard besides what the part writes.
    pub(crate) const fn leaves(&self) -> &Leaving {
        &self.left
    }
}

/// What names a [`Claim`](crate::Claim) in the parts it makes: the hash of
/// its encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaimDigest([u8; 32]);

impl ClaimDigest {
    /// The digest of the claim that encodes as `encoded`.
    pub(crate) fn of(encoded: &[u8]) -> Self {
        Self(hash(CLAIM, encoded))
    }
}

/// The digest of a [`Part`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PartDigest([u8; 32]);

impl PartDigest {
    /// The digest whose bytes are `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for PartDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PartDigest({})", Short(&self.0))
    }
}

/// Every part of a transaction across shards, by digest: one for each
/// shard it touches, in digest order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outline {
    parts: Vec<PartDigest>,
}

impl Outline {
    /// The outline of a transaction made of the parts `parts` digests,
    /// unless they are none or more than [`MAX_PARTS`]. A part named
    /// twice is named once.
    #[must_use]
    pub fn of(parts: impl IntoIterator<Item = PartDigest>) -> Option<Self> {
        let mut parts: Vec<PartDigest> = parts.into_iter().collect();
        parts.sort_unstable();
        parts.dedup();
        let named = 1..=MAX_PARTS;
        named.contains(&parts.len()).then_some(Self { parts })
    }

    /// The outline of `part` alone, if it encodes.
    ///
    /// # Errors
    ///
    /// When the part is too large to encode.
    pub fn alone(part: &Part) -> Result<Self> {
        Ok(Self {
            parts: vec![part.digest()?],
        })
    }

    /// The parts it names, in digest order.
    #[must_use]
    pub fn parts(&self) -> &[PartDigest] {
        &self.parts
    }

    /// Whether it names `part`.
    #[must_use]
    pub fn names(&self, part: PartDigest) -> bool {
        self.parts.binary_search(&part).is_ok()
    }

    /// The digest that stands for the whole transaction.
    #[must_use]
    pub fn digest(&self) -> OutlineDigest {
        let mut encoded = Vec::new();
        self.encode(&mut encoded);
        OutlineDigest(hash(OUTLINE, &encoded))
    }

    /// Appends `parts u32 | digest*`, 32 bytes each, in digest order.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        // At most `MAX_PARTS`, which a `u32` holds.
        let count = u32::try_from(self.parts.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for part in &self.parts {
            out.extend_from_slice(&part.0);
        }
    }

    /// Reads an outline written by [`Outline::encode`]: at least one part
    /// and at most [`MAX_PARTS`], each after the one before.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = parts_in(reader.read::<u32>()?, reader.remaining())?;
        let mut parts: Vec<PartDigest> = Vec::new();
        for _ in 0..count {
            let part = PartDigest(reader.read()?);
            if parts.last().is_some_and(|last| *last >= part) {
                return Err(DecodeError::Invalid);
            }
            parts.push(part);
        }
        Ok(Self { parts })
    }
}

/// How many parts an outline whose count reads `count` names, with
/// `remaining` bytes left for their digests: at least one, at most
/// [`MAX_PARTS`], and no more than the bytes hold, so that reading them
/// runs no further than the input.
fn parts_in(count: u32, remaining: usize) -> Result<usize, DecodeError> {
    let count = usize::try_from(count).map_err(|_| DecodeError::Invalid)?;
    let held = count.saturating_mul(PART_LEN) <= remaining;
    if (1..=MAX_PARTS).contains(&count) && held {
        Ok(count)
    } else {
        Err(DecodeError::Invalid)
    }
}

/// The digest of an [`Outline`]: what a transaction across shards is, as
/// every shard in it records.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutlineDigest([u8; 32]);

impl OutlineDigest {
    /// Wraps the 32 bytes of a digest.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for OutlineDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OutlineDigest({})", Short(&self.0))
    }
}

/// The hash of `bytes` in `context`.
fn hash(context: &str, bytes: &[u8]) -> [u8; 32] {
    *blake3::Hasher::new_derive_key(context)
        .update(bytes)
        .finalize()
        .as_bytes()
}

/// The first bytes of a digest, in hex.
struct Short<'digest>(&'digest [u8; 32]);

impl fmt::Display for Short<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .take(4)
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// What the coordinator decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Decision {
    /// Commit it, for the primary alone: at its clock's moment, or at the
    /// first of these if that is later, and not at all once they are over.
    /// They are the moments every part may commit at.
    Commit(Moments),
    /// Apply the writes held back, as of this moment, the one the primary
    /// committed it at: for every other shard.
    Committed(Deadline),
    /// Drop them.
    Abort,
}

/// The second phase on one shard: the decision on a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decide {
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
    decision: Decision,
}

const DECISION_COMMIT: u8 = 1;
const DECISION_ABORT: u8 = 2;
const DECISION_COMMITTED: u8 = 3;

impl Decision {
    /// Appends commit 1 and its moments, first and end, `u64` each, committed
    /// 3 and its moment `u64`, or abort 2.
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Commit(moments) => {
                out.push(DECISION_COMMIT);
                moments.encode(out);
            }
            Self::Committed(at) => {
                out.push(DECISION_COMMITTED);
                at.encode(out);
            }
            Self::Abort => out.push(DECISION_ABORT),
        }
    }

    /// Reads a decision written by [`Decision::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            DECISION_COMMIT => Ok(Self::Commit(Moments::decode(reader)?)),
            DECISION_COMMITTED => Ok(Self::Committed(Deadline::decode(reader)?)),
            DECISION_ABORT => Ok(Self::Abort),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Decide {
    /// Tells a shard that the transaction `id`, decided at `primary`,
    /// whose prepares carry `deadline`, is decided as
    /// `decision`.
    #[must_use]
    pub const fn new(id: TxnId, primary: Primary, deadline: Deadline, decision: Decision) -> Self {
        Self {
            id,
            primary,
            deadline,
            decision,
        }
    }

    /// The transaction.
    #[must_use]
    pub const fn id(&self) -> TxnId {
        self.id
    }

    /// Where it is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// The deadline its prepares carry, which tells when its decision
    /// may be forgotten.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// The decision.
    #[must_use]
    pub const fn decision(&self) -> Decision {
        self.decision
    }

    /// Appends `id u128 | primary | deadline u64 | decision`, the primary
    /// as [`Primary`] and the decision as [`Decision::encode`].
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.id.encode(out);
        self.primary.encode(out).map_err(Error::too_large)?;
        self.deadline.encode(out);
        self.decision.encode(out);
        Ok(())
    }

    /// Reads a decision written by [`Decide::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = TxnId::decode(reader)?;
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        let decision = Decision::decode(reader)?;
        Ok(Self::new(id, primary, deadline, decision))
    }
}

/// A step of forgetting decisions: the same step, at the same horizon, is
/// told every shard before the next step is told any.
///
/// 1. [`Collect::Fence`] makes a shard refuse, from then on, every prepare
///    of a transaction whose deadline is before the horizon. It still
///    decides one it does not know, as aborted: another shard may hold a
///    part of it prepared, and ask the primary, fenced before its own part
///    came, how it was decided. The fence fails with
///    [`Abort::Held`](crate::Abort::Held) while the shard holds such a
///    transaction prepared: decide it first, at its primary.
/// 2. [`Collect::Forget`] drops the decisions of the transactions whose
///    deadline is before the horizon, and before the shard's fence. From
///    then on the shard refuses to decide one it does not know.
///
/// Once every shard is fenced, none holds a lock of those transactions
/// or ever will, so no one comes to ask their primaries how they were
/// decided, and a late prepare or decision of one changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Collect {
    /// Take no part in the transactions whose deadline is before this.
    Fence(Deadline),
    /// Forget the decisions on the transactions whose deadline is before
    /// this.
    Forget(Deadline),
}

const COLLECT_FENCE: u8 = 1;
const COLLECT_FORGET: u8 = 2;

impl Collect {
    /// Appends `step u8 | horizon u64`: fence 1, forget 2.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        let (step, horizon) = match self {
            Self::Fence(horizon) => (COLLECT_FENCE, horizon),
            Self::Forget(horizon) => (COLLECT_FORGET, horizon),
        };
        out.push(step);
        horizon.encode(out);
    }

    /// Reads a step written by [`Collect::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let step = reader.read::<u8>()?;
        let horizon = Deadline::decode(reader)?;
        match step {
            COLLECT_FENCE => Ok(Self::Fence(horizon)),
            COLLECT_FORGET => Ok(Self::Forget(horizon)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// How a shard decided a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Decided {
    /// Its writes on the shard applied at this version, as of this
    /// moment.
    Committed(Stamp),
    /// It wrote nothing on the shard.
    Aborted,
}

/// Which way a span changes hands on a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a span leaves a shard or comes to it: there is no third way"
)]
pub enum Way {
    /// The shard gives it away.
    Give,
    /// It takes it.
    Take,
}

impl Way {
    /// Whether `span` may change hands so on a shard of `held`: a giver
    /// holds all of it, and a taker none of it yet.
    pub(crate) fn fits(self, span: &Span, held: &Spans) -> bool {
        match self {
            Self::Give => held.holds(Bound::Included(span.start()), span.end().bound()),
            Self::Take => held.within(&Spans::from(span)).is_empty(),
        }
    }
}

/// What a part of a transaction across shards does to the span that
/// changes hands: a shard prepares it only if it holds, or staged, just
/// the contents it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handing {
    way: Way,
    span: Span,
    contents: Contents,
}

const GIVE: u8 = 1;
const TAKE: u8 = 2;

impl Handing {
    /// `span`, which holds `contents`, changes hands `way`.
    #[must_use]
    pub const fn new(way: Way, span: Span, contents: Contents) -> Self {
        Self {
            way,
            span,
            contents,
        }
    }

    /// Whether the shard gives or takes it.
    #[must_use]
    pub const fn way(&self) -> Way {
        self.way
    }

    /// The span.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// What it holds.
    #[must_use]
    pub const fn contents(&self) -> Contents {
        self.contents
    }

    /// Whether a shard of `held` may prepare it.
    pub(crate) fn fits(&self, held: &Spans) -> bool {
        self.way.fits(&self.span, held)
    }

    /// Appends `way u8 | span | contents [32]`: give 1, take 2.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(match self.way {
            Way::Give => GIVE,
            Way::Take => TAKE,
        });
        self.span.encode(out)?;
        out.extend_from_slice(&self.contents.0);
        Ok(())
    }

    /// Reads one written by [`Handing::encode`], after its first byte,
    /// `way`.
    pub(crate) fn decode(way: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let way = match way {
            GIVE => Way::Give,
            TAKE => Way::Take,
            other => return Err(DecodeError::Tag(other)),
        };
        let span = Span::decode(reader)?;
        Ok(Self::new(way, span, Contents(reader.read()?)))
    }
}

/// The digest of all that a span holds on a shard: its values, the
/// decisions kept there, its partitions, and the apps it is served with.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Contents([u8; 32]);

impl Contents {
    /// The digest whose bytes are `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Contents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [first, second, ..] = self.0;
        write!(f, "Contents({first:02x}{second:02x})")
    }
}

/// A decision, where its transaction is decided, whose key tells which
/// shard keeps it, its deadline, which tells when it may be forgotten, and
/// the outline its part here was prepared with, if it had one, which tells
/// which transaction it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    primary: Primary,
    deadline: Deadline,
    outline: Option<OutlineDigest>,
    decided: Decided,
}

impl Record {
    pub(crate) const fn new(
        primary: Primary,
        deadline: Deadline,
        outline: Option<OutlineDigest>,
        decided: Decided,
    ) -> Self {
        Self {
            primary,
            deadline,
            outline,
            decided,
        }
    }

    pub(crate) const fn primary(&self) -> &Primary {
        &self.primary
    }

    pub(crate) const fn deadline(&self) -> Deadline {
        self.deadline
    }

    pub(crate) const fn outline(&self) -> Option<OutlineDigest> {
        self.outline
    }

    pub(crate) const fn decided(&self) -> Decided {
        self.decided
    }

    /// The record, of a decision that applied at `version`.
    fn made_at(self, version: Version) -> Self {
        let decided = match self.decided {
            Decided::Committed(at) => Decided::Committed(Stamp::new(version, at.moment())),
            Decided::Aborted => Decided::Aborted,
        };
        Self { decided, ..self }
    }

    /// Reads a record as [`Decisions::encode`] writes each past its id.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        let decided = match reader.read::<u8>()? {
            COMMITTED => Decided::Committed(Stamp::decode(reader)?),
            ABORTED => Decided::Aborted,
            other => return Err(DecodeError::Tag(other)),
        };
        let outline = match reader.read::<u8>()? {
            UNOUTLINED => None,
            OUTLINED => Some(OutlineDigest::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(primary, deadline, outline, decided))
    }
}

const COMMITTED: u8 = 1;
const ABORTED: u8 = 2;

const UNOUTLINED: u8 = 0;
const OUTLINED: u8 = 1;

/// The decisions a shard made on transactions across shards.
///
/// Those on the transactions whose primary key is in a span go with it to another
/// shard: how each came out, and when, but not at which version, which
/// means nothing there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decisions {
    /// Those on transactions with a deadline before this are forgotten.
    forgotten: Deadline,
    /// A copy of the shard shares them.
    decided: Lasting<TxnId, Record>,
}

impl Id for TxnId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.get().to_be_bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self::new(u128::from_be_bytes(key.try_into().ok()?)))
    }
}

impl Lasts for Record {
    fn until(&self) -> u64 {
        self.deadline.nanos()
    }
}

impl Decisions {
    /// None at all.
    pub(crate) fn none() -> Self {
        Self {
            forgotten: Deadline::ZERO,
            decided: Lasting::default(),
        }
    }

    /// Up to where decisions are forgotten.
    pub(crate) const fn forgotten(&self) -> Deadline {
        self.forgotten
    }

    /// The record of `id`, if it was decided.
    pub(crate) fn get(&self, id: TxnId) -> Option<&Record> {
        self.decided.get(&id)
    }

    /// How `id` was decided, if it was.
    pub(crate) fn decided(&self, id: TxnId) -> Option<Decided> {
        self.get(id).map(Record::decided)
    }

    /// The record of every decision, in id order.
    pub(crate) fn records(&self) -> impl Iterator<Item = (TxnId, &Record)> {
        self.decided.iter()
    }

    /// How every transaction was decided, in id order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (TxnId, Decided)> + '_ {
        self.records().map(|(id, record)| (id, record.decided))
    }

    /// Keeps `record` of `id`.
    pub(crate) fn record(&mut self, id: TxnId, record: Record) {
        self.decided.insert(&id, record);
    }

    /// Those on the transactions whose primary key is in `span`, as they
    /// go to another shard.
    pub(crate) fn within(&self, span: &Span) -> Self {
        let decided = self.records();
        Self {
            forgotten: self.forgotten,
            decided: decided
                .filter(|(_, record)| span.contains(record.primary.key()))
                .map(|(id, record)| (id, record.clone().made_at(Version::ZERO)))
                .collect(),
        }
    }

    /// Drops those on the transactions whose primary key is in `span`,
    /// telling `went` of each.
    pub(crate) fn drop_in(&mut self, span: &Span, mut went: impl FnMut(TxnId)) {
        let gone = self
            .decided
            .part(|record| span.contains(record.primary.key()));
        for (id, _) in gone.iter() {
            went(id);
        }
    }

    /// Adds those of `others` that `keep` says, made here at `version`. What
    /// they forgot is forgotten here, up to `fence`: every shard was fenced
    /// for it.
    pub(crate) fn join(
        &mut self,
        others: &Self,
        version: Version,
        fence: Deadline,
        mut keep: impl FnMut(TxnId) -> bool,
    ) {
        self.forgotten = self.forgotten.max(others.forgotten.min(fence));
        for (id, record) in others.decided.iter() {
            if keep(id) && self.get(id).is_none() {
                self.record(id, record.clone().made_at(version));
            }
        }
    }

    /// Forgets those on transactions whose deadline is before `horizon`,
    /// telling `forgot` of each.
    pub(crate) fn forget(&mut self, horizon: Deadline, forgot: impl FnMut(TxnId)) {
        self.forgotten = self.forgotten.max(horizon);
        self.decided.forget(|until| until < horizon.nanos(), forgot);
    }

    /// Moves those on transactions whose primary key is at or after `at`
    /// into the decisions this returns.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        Self {
            forgotten: self.forgotten,
            decided: self.decided.part(|record| record.primary.is_from(at)),
        }
    }

    /// Appends `forgotten u64 | decided u32 | (id u128 | primary | deadline
    /// u64 | tag u8 | stamp? | outline)*` in id order: tag 1 is a commit at
    /// the [`Stamp`], tag 2 an abort; the outline is tag 0 for none, or 1
    /// and its 32 bytes.
    ///
    /// # Errors
    ///
    /// When there are too many or a key is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.forgotten.nanos().to_le_bytes())?;
        let count = u32::try_from(self.decided.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for (id, record) in self.decided.iter() {
            let mut encoded = Vec::new();
            id.encode(&mut encoded);
            record.primary.encode(&mut encoded)?;
            record.deadline.encode(&mut encoded);
            match record.decided {
                Decided::Committed(at) => {
                    encoded.push(COMMITTED);
                    at.encode(&mut encoded);
                }
                Decided::Aborted => encoded.push(ABORTED),
            }
            match record.outline {
                Some(outline) => {
                    encoded.push(OUTLINED);
                    encoded.extend_from_slice(outline.as_bytes());
                }
                None => encoded.push(UNOUTLINED),
            }
            out.write_all(&encoded)?;
        }
        Ok(())
    }

    /// Reads decisions written by [`Decisions::encode`], as they go to
    /// another shard.
    ///
    /// # Errors
    ///
    /// When they do not decode, or name a version.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::read(reader, Version::ZERO)
    }

    /// Reads decisions written by [`Decisions::encode`], none committed at
    /// a version past `newest`.
    pub(crate) fn read(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let forgotten = Deadline::decode(reader)?;
        let mut decided = Lasting::default();
        let mut before: Option<TxnId> = None;
        for _ in 0..reader.read::<u32>()? {
            let id = TxnId::decode(reader)?;
            let record = Record::decode(reader)?;
            let ordered = before.replace(id).is_none_or(|last| last < id);
            let past = !matches!(record.decided, Decided::Committed(at) if at.version() > newest);
            if !ordered || !past {
                return Err(DecodeError::Invalid);
            }
            decided.insert(&id, record);
        }
        Ok(Self { forgotten, decided })
    }
}

/// Moves the entries of `map` that belong `right` into the map it returns.
pub(crate) fn split_off<V>(
    map: &mut BTreeMap<TxnId, V>,
    right: impl Fn(&V) -> bool,
) -> BTreeMap<TxnId, V> {
    let (moved, kept) = std::mem::take(map)
        .into_iter()
        .partition(|(_, value)| right(value));
    *map = kept;
    moved
}

#[cfg(test)]
mod whole {
    use super::{Collect, Contents, Handing, Part, Prepare, Way, Whole};
    use crate::across::{Deadline, Primary, TxnId};
    use crate::command::Command;
    use crate::command::install::{Install, Writers};
    use crate::db::draft::Draft;
    use crate::outcome::{Abort, Outcome};
    use crate::span::{End, SpaceId, Span, Spans};
    use crate::state::{KvState, Sure as _};
    use crate::version::Version;

    const SPACE: SpaceId = SpaceId::DEFAULT;
    const EXPIRES: Deadline = Deadline::from_millis(100);

    /// A state, and the version it applied last.
    #[derive(Default)]
    struct Log(KvState, u64);

    impl Log {
        fn apply(&mut self, command: Command) -> Outcome {
            self.1 = self.1.saturating_add(1);
            self.0.apply(Version::new(self.1), command).sure()
        }

        fn get(&self, key: &str) -> Option<Vec<u8>> {
            let value = self.0.get(key.as_bytes()).sure();
            value.map(std::borrow::Cow::into_owned)
        }
    }

    fn primary() -> Primary {
        Primary::new(SPACE, "m")
    }

    /// Transaction `id`, which read `m` at `read_at` and writes `id` to it.
    fn adding(id: u128, read_at: u64) -> Command {
        let mut draft = Draft::new(Version::new(read_at));
        draft.note_read(b"m");
        draft.put("m", id.to_string());
        let whole = Whole::new(TxnId::new(id), primary(), EXPIRES, draft.into_part(SPACE));
        Command::Whole(whole.unwrap().unwrap())
    }

    fn rolled_back(id: u128) -> Outcome {
        Outcome::Aborted(Abort::RolledBack(TxnId::new(id)))
    }

    /// A part that hands over the keys from `m` on, `way`.
    fn handing(way: Way) -> Part {
        let span = Span::new("m", End::Unbounded).unwrap();
        let nothing = Draft::new(Version::ZERO).into_part(SPACE);
        nothing.handing(Handing::new(way, span, Contents::new([0; 32])))
    }

    #[test]
    fn a_copy_of_one_that_committed_is_told_so() {
        let mut log = Log::default();
        let first = log.apply(adding(1, 0));
        assert!(
            matches!(first, Outcome::Decided(at) if at.version() == Version::new(1)),
            "{first:?}"
        );
        let other = log.apply(adding(2, 1));
        assert!(matches!(other, Outcome::Decided(_)), "{other:?}");
        assert_eq!(log.apply(adding(1, 0)), first);
        assert_eq!(log.get("m"), Some(b"2".to_vec()), "written once");
        assert!(!log.0.is_locked(), "it locks nothing");
    }

    #[test]
    fn a_copy_of_one_that_aborted_never_commits() {
        let mut log = Log::default();
        let _first = log.apply(adding(1, 0));
        let stale = log.apply(adding(2, 0));
        let is_conflict = matches!(stale, Outcome::Aborted(Abort::Conflict { .. }));
        assert!(is_conflict, "{stale:?}");
        // One that read what is there now would.
        assert_eq!(log.apply(adding(2, 2)), rolled_back(2));
        assert_eq!(log.get("m"), Some(b"1".to_vec()));
    }

    #[test]
    fn one_behind_the_fence_does_not_commit() {
        let mut log = Log::default();
        let _fenced = log.apply(Command::Collect(Collect::Fence(EXPIRES.next())));
        let fenced = Outcome::Aborted(Abort::Fenced(TxnId::new(1)));
        assert_eq!(log.apply(adding(1, 1)), fenced);
        assert_eq!(log.get("m"), None);
    }

    #[test]
    fn one_that_writes_where_only_apps_may_aborts_for_good() {
        let mut log = Log::default();
        let _guarded = log.apply(Command::Install(Install::Writers(Writers::Apps)));
        let guarded = Outcome::Aborted(Abort::Guarded);
        assert_eq!(log.apply(adding(1, 1)), guarded);
        let _open = log.apply(Command::Install(Install::Writers(Writers::Anyone)));
        assert_eq!(log.apply(adding(1, 3)), rolled_back(1));
        assert_eq!(log.get("m"), None);
    }

    #[test]
    fn nothing_is_decided_in_a_span_on_its_way_to_another_shard() {
        let mut log = Log::default();
        let elsewhere = Primary::new(SPACE, "a");
        let gives = Prepare::alone(TxnId::new(9), elsewhere, EXPIRES, handing(Way::Give));
        let prepared = log.apply(Command::Prepare(gives.unwrap()));
        assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
        let held = log.apply(adding(1, 1));
        let by = TxnId::new(9);
        assert!(
            matches!(held, Outcome::Aborted(Abort::Held { by: held, .. }) if held == by),
            "{held:?}"
        );
        assert_eq!(log.0.standing(TxnId::new(1)), None);
    }

    #[test]
    fn a_handover_is_never_all_on_one_shard() {
        for way in [Way::Give, Way::Take] {
            let whole = Whole::new(TxnId::new(1), primary(), EXPIRES, handing(way));
            assert_eq!(whole.unwrap(), None);
        }
    }

    #[test]
    fn it_fits_a_shard_that_holds_all_of_it_and_where_it_is_decided() {
        let command = adding(1, 0);
        let held = |start: &str| Spans::from(&Span::new(start, End::Unbounded).unwrap());
        assert!(command.fits(SPACE, &held("m")));
        assert!(!command.fits(SPACE, &held("n")));
        assert!(!command.fits(SpaceId::new(7), &held("m")));
        let part = Draft::new(Version::ZERO).into_part(SPACE);
        let reads = |primary| Whole::new(TxnId::new(1), primary, EXPIRES, part.clone());
        let decided = |space, key: &str| {
            let whole = reads(Primary::new(space, key)).unwrap().unwrap();
            Command::Whole(whole).fits(SPACE, &held("m"))
        };
        assert!(decided(SPACE, "m"));
        assert!(!decided(SPACE, "a"), "decided elsewhere");
        assert!(!decided(SpaceId::new(7), "m"), "in another space");
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_graph::{EdgeIntent, EdgeIntents, GlobalVertexId, Vgp};
    use proptest::prelude::*;

    use super::{
        Contents, Decided, Decisions, Handing, MAX_PARTS, Outline, OutlineDigest, Part, PartDigest,
        Prepare, Record, Way,
    };
    use crate::across::{Deadline, Primary, Stamp, TxnId};
    use crate::command::body::Digest;
    use crate::command::call::Call;
    use crate::command::kept::running::leaving::Leaving;
    use crate::command::outcall::mail::Mail;
    use crate::command::outcall::{Method, Outcall, Recipient, Request};
    use crate::command::script::asked::Asked;
    use crate::command::txn::{ReadSet, Transaction, WriteBatch};
    use crate::outcome::Interpreted;
    use crate::span::{End, SpaceId, Span, Spans};
    use crate::version::Version;

    fn part(space: u32, key: &str) -> Part {
        let writes = WriteBatch::new().put(key, "v");
        let transaction = Transaction::new(Version::new(1), ReadSet::default(), writes);
        Part::new(SpaceId::new(space), transaction)
    }

    fn digest(byte: u8) -> PartDigest {
        PartDigest([byte; 32])
    }

    /// Decisions on transactions of these ids, primary keys and deadlines,
    /// each committed at version 9.
    fn made(those: &[(u128, &str, u64)]) -> Decisions {
        let mut decisions = Decisions::none();
        for (id, key, deadline) in those {
            let primary = Primary::new(SpaceId::DEFAULT, *key);
            let at = Stamp::new(Version::new(9), Deadline::from_millis(1));
            let committed = Decided::Committed(at);
            let record = Record::new(primary, Deadline::from_millis(*deadline), None, committed);
            decisions.record(TxnId::new(*id), record);
        }
        decisions
    }

    /// The ids of `decisions`, with the versions they were made at.
    fn versions(decisions: &Decisions) -> Vec<(u128, u64)> {
        let made_at = |decided| match decided {
            Decided::Committed(at) => at.version().get(),
            Decided::Aborted => 0,
        };
        let all = decisions.iter();
        all.map(|(id, decided)| (id.get(), made_at(decided)))
            .collect()
    }

    #[test]
    fn a_decision_is_forgotten_once_the_horizon_passed_its_deadline() {
        let mut decisions = made(&[(1, "a", 7), (2, "a", 5), (3, "a", 6)]);
        let mut forgot = Vec::new();
        decisions.forget(Deadline::from_millis(6), |id| forgot.push(id.get()));
        assert_eq!(forgot, [2], "not the one at the horizon");
        assert_eq!(versions(&decisions), [(1, 9), (3, 9)]);
        assert_eq!(decisions.forgotten(), Deadline::from_millis(6));
        decisions.forget(Deadline::from_millis(2), |id| forgot.push(id.get()));
        assert_eq!(
            decisions.forgotten(),
            Deadline::from_millis(6),
            "it moves on only"
        );
    }

    #[test]
    fn decisions_go_with_the_span_of_their_primary_keys() {
        let mut decisions = made(&[(1, "a", 5), (2, "m", 5), (3, "p", 5)]);
        let span = Span::new("m", End::Before("p".into())).unwrap();
        let theirs = decisions.within(&span);
        let mut went = Vec::new();
        decisions.drop_in(&span, |id| went.push(id.get()));
        assert_eq!(went, [2]);
        assert_eq!(versions(&decisions), [(1, 9), (3, 9)]);
        assert_eq!(versions(&theirs), [(2, 0)], "their versions say nothing");
    }

    #[test]
    fn decisions_that_join_are_those_wanted_and_not_known() {
        let mut decisions = made(&[(1, "a", 5)]);
        let mut others = made(&[(1, "m", 5), (2, "m", 5), (3, "m", 5)]);
        others.forget(Deadline::from_millis(4), drop);
        let (fence, version) = (Deadline::from_millis(3), Version::new(12));
        decisions.join(&others, version, fence, |id| id != TxnId::new(3));
        assert_eq!(versions(&decisions), [(1, 9), (2, 12)]);
        assert_eq!(decisions.forgotten(), fence, "no further than the fence");
    }

    fn decode(encoded: &[u8]) -> Result<Outline, DecodeError> {
        let mut reader = Reader::new(encoded);
        let outline = Outline::decode(&mut reader)?;
        reader.finish()?;
        Ok(outline)
    }

    #[test]
    fn a_part_only_reads_while_nothing_of_it_changes_a_thing() {
        let of = |writes| Transaction::new(Version::new(1), ReadSet::default(), writes);
        let by = || {
            Part::new(SpaceId::DEFAULT, of(WriteBatch::new()))
                .by("shop".parse().unwrap(), Digest::component(b"shop"))
        };
        assert!(by().only_reads());
        assert!(!part(1, "a").only_reads(), "it writes");
        let vertex = GlobalVertexId::new(Vgp::new(1), 1.into());
        let adds = by().changing(EdgeIntents::default().adding(vertex));
        assert!(!adds.only_reads(), "it adds a vertex");
        let mut asked = Asked::nothing();
        let mail = Mail::new("bot".parse().unwrap(), Request::new(Method::Post, "", 1));
        asked.call_out(Outcall::to(Recipient::Daemon(mail), b""));
        let call = Call::app("shop".parse().unwrap(), vec![], vec![], vec![]);
        let left = Leaving::of(&call, &Interpreted::Replied(Vec::new()), asked);
        assert!(!by().leaving(left).only_reads(), "it sends something");
        let span = Span::new("m", End::Unbounded).unwrap();
        let hands = by().handing(Handing::new(Way::Give, span, Contents::new([0; 32])));
        assert!(!hands.only_reads(), "it hands a span over");
    }

    #[test]
    fn a_part_touches_what_it_decides_writes_or_reaches_in_the_graph() {
        let slot = |at| crate::group::beside(Vgp::new(at));
        let span = Span::new(slot(10), End::Before(slot(20).into())).unwrap();
        let within = [slot(10).to_vec(), b"k".to_vec()].concat();
        let touches = |decided: &[u8], written: &[u8], vgp: u32| {
            let writes = WriteBatch::new().put(written, "v");
            let transaction = Transaction::new(Version::new(1), ReadSet::default(), writes);
            let vertex = GlobalVertexId::new(Vgp::new(vgp), 1.into());
            let part = Part::new(SpaceId::DEFAULT, transaction)
                .changing(EdgeIntents::default().adding(vertex));
            let primary = Primary::new(SpaceId::DEFAULT, decided);
            let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::from_millis(1), part);
            prepare.unwrap().touches(&span)
        };
        assert!(touches(&within, b"a", 1), "decided there");
        assert!(touches(b"a", &within, 1), "written there");
        assert!(touches(b"a", b"a", 12), "a vertex added there");
        assert!(!touches(b"a", b"a", 1), "nothing there");
    }

    #[test]
    fn a_shard_gives_what_it_holds_and_takes_what_it_does_not() {
        let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
        let held = Spans::from(span("b", "d"));
        let handing = |way, handed| Handing::new(way, handed, Contents::new([7; 32]));
        assert!(handing(Way::Give, span("b", "c")).fits(&held));
        assert!(!handing(Way::Give, span("d", "e")).fits(&held));
        assert!(handing(Way::Take, span("d", "e")).fits(&held));
        assert!(!handing(Way::Take, span("b", "c")).fits(&held));
    }

    #[test]
    fn contents_show_how_their_digest_starts() {
        let contents = Contents::new([0x0a; 32]);
        assert_eq!(format!("{contents:?}"), "Contents(0a0a)");
    }

    #[test]
    fn the_same_writes_in_two_spaces_are_two_parts() {
        let one = part(1, "a").digest().unwrap();
        let other = part(2, "a").digest().unwrap();
        assert_ne!(one, other, "the space is part of the part");
        assert_eq!(part(1, "a").digest().unwrap(), one, "a part has one digest");
        assert_ne!(part(1, "b").digest().unwrap(), one, "so is what it writes");
    }

    #[test]
    fn a_part_a_call_of_an_app_wrote_names_the_app_and_its_version() {
        let app: crate::AppName = "shop".parse().unwrap();
        let digest = Digest::component(b"shop 1");
        let plain = part(1, "a");
        let by = part(1, "a").by(app.clone(), digest);
        let author = by.writer().unwrap();
        assert_eq!((author.app(), author.release()), (&app, digest.into()));
        assert_eq!(plain.writer(), None);
        assert_ne!(
            by.digest().unwrap(),
            plain.digest().unwrap(),
            "the app is part of the part"
        );
        let other = part(1, "a").by(app, Digest::component(b"shop 2"));
        assert_ne!(
            by.digest().unwrap(),
            other.digest().unwrap(),
            "so is its version"
        );
        for written in [plain, by] {
            let mut encoded = Vec::new();
            written.encode(&mut encoded).unwrap();
            let mut reader = Reader::new(&encoded);
            assert_eq!(Part::decode(&mut reader), Ok(written));
            assert!(reader.finish().is_ok(), "all of it");
        }
        let mut bad = Vec::new();
        part(1, "a").encode(&mut bad).unwrap();
        // Before the counts of the edges it changes, of the vertices it
        // removes, of those it changes, of those it adds and of its reads,
        // none, and what it hands over, nothing.
        if let Some(tag) = bad.iter_mut().nth_back(21) {
            *tag = 2;
        }
        assert_eq!(
            Part::decode(&mut Reader::new(&bad)),
            Err(DecodeError::Invalid),
            "no such tag"
        );
    }

    #[test]
    fn the_edges_a_part_changes_are_part_of_it() {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), 1.into());
        let ends = oleaph_graph::Ends::new(vertex(1), lara_graph::EdgeLabel::new(0), vertex(2));
        let removal = oleaph_graph::Removal::new(vertex(1), [ends.to().vgp()]);
        for edges in [
            EdgeIntents::from(EdgeIntent::link(ends)),
            EdgeIntents::from(removal),
        ] {
            let changing = part(1, "a").changing(edges.clone());
            assert_eq!(changing.edges(), &edges);
            assert_ne!(changing.digest().unwrap(), part(1, "a").digest().unwrap());
            let mut encoded = Vec::new();
            changing.encode(&mut encoded).unwrap();
            let mut reader = Reader::new(&encoded);
            assert_eq!(Part::decode(&mut reader), Ok(changing));
            assert!(reader.finish().is_ok(), "all of it");
        }
    }

    #[test]
    fn an_outline_names_each_part_once_in_order() {
        let outline = Outline::of([digest(3), digest(1), digest(3)]).unwrap();
        assert_eq!(outline.parts(), [digest(1), digest(3)]);
        assert!(outline.names(digest(3)), "a part it holds");
        assert!(!outline.names(digest(2)), "a part it does not");
    }

    #[test]
    fn an_outline_names_some_parts_but_not_too_many() {
        assert_eq!(Outline::of([]), None, "no part");
        let most = (0..MAX_PARTS).map(|n| {
            let mut bytes = [0; 32];
            bytes[..8].copy_from_slice(&n.to_le_bytes());
            PartDigest(bytes)
        });
        let full = Outline::of(most.clone()).unwrap();
        assert_eq!(full.parts().len(), MAX_PARTS, "as many as it may");
        assert_eq!(
            Outline::of(most.chain([digest(0xff)])),
            None,
            "one too many"
        );
        let mut encoded = Vec::new();
        full.encode(&mut encoded);
        assert_eq!(decode(&encoded), Ok(full), "the most decode");
    }

    #[test]
    fn an_outline_alone_names_its_part() {
        let part = part(1, "a");
        let alone = Outline::alone(&part).unwrap();
        assert_eq!(alone.parts(), [part.digest().unwrap()]);
    }

    #[test]
    fn outlines_with_other_parts_have_other_digests() {
        let one = Outline::of([digest(1)]).unwrap();
        let two = Outline::of([digest(1), digest(2)]).unwrap();
        assert_ne!(one.digest(), two.digest());
        assert_eq!(one.digest(), Outline::of([digest(1)]).unwrap().digest());
    }

    #[test]
    fn only_outlines_in_order_decode() {
        let mut empty = Vec::new();
        empty.extend_from_slice(&0_u32.to_le_bytes());
        assert_eq!(decode(&empty), Err(DecodeError::Invalid), "no part");
        let mut many = Vec::new();
        let over = u32::try_from(MAX_PARTS).unwrap() + 1;
        many.extend_from_slice(&over.to_le_bytes());
        assert_eq!(decode(&many), Err(DecodeError::Invalid), "too many");
        let mut short = 2_u32.to_le_bytes().to_vec();
        short.extend_from_slice(&[1; 32]);
        short.extend_from_slice(&[2; 31]);
        assert_eq!(
            decode(&short),
            Err(DecodeError::Invalid),
            "more than it holds"
        );
        for parts in [[2, 1], [1, 1]] {
            let mut encoded = 2_u32.to_le_bytes().to_vec();
            for byte in parts {
                encoded.extend_from_slice(&[byte; 32]);
            }
            assert_eq!(decode(&encoded), Err(DecodeError::Invalid), "{parts:?}");
        }
    }

    #[test]
    fn digests_show_their_first_bytes() {
        assert_eq!(format!("{:?}", digest(0xab)), "PartDigest(abababab)");
        let outline = OutlineDigest::new([1; 32]);
        assert_eq!(format!("{outline:?}"), "OutlineDigest(01010101)");
        assert_eq!(outline.as_bytes(), &[1; 32]);
        assert_eq!(digest(7).as_bytes(), &[7; 32]);
    }

    proptest! {
        #[test]
        fn outlines_roundtrip(parts in proptest::collection::vec(any::<[u8; 32]>(), 1..8)) {
            let outline = Outline::of(parts.into_iter().map(PartDigest)).unwrap();
            let mut encoded = Vec::new();
            outline.encode(&mut encoded);
            prop_assert_eq!(decode(&encoded), Ok(outline));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::{Collect, Decision, MAX_PARTS, PART_LEN, parts_in};
    use oleaph_codec::Reader;

    /// Decoding a decision never panics, and a decoded decision encodes
    /// back to exactly the bytes it was read from. What a [`Decide`] has
    /// before its decision is proven of [`Primary`] and of numbers: all of it
    /// at once runs the solver out of memory.
    ///
    /// [`Decide`]: super::Decide
    /// [`Primary`]: crate::across::Primary
    #[kani::proof]
    #[kani::unwind(20)]
    fn decisions_decode_totally_and_roundtrip() {
        let buf: [u8; 18] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = Decision::decode(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            decoded.encode(&mut out);
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }

    /// Decoding a step of collecting never panics, and a decoded step
    /// encodes back to exactly the bytes it was read from.
    #[kani::proof]
    #[kani::unwind(12)]
    fn collect_steps_decode_totally_and_roundtrip() {
        let buf: [u8; 10] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = Collect::decode(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            decoded.encode(&mut out);
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }

    /// The count of an outline's parts is checked totally: what it
    /// lets through is at least one part, at most `MAX_PARTS`, and fits
    /// the bytes left. Decoding the digests themselves, 32 bytes each,
    /// runs the solver out of memory; proptest covers it.
    #[kani::proof]
    fn outline_counts_fit_the_input() {
        let count: u32 = kani::any();
        let remaining: usize = kani::any();
        if let Ok(parts) = parts_in(count, remaining) {
            assert!((1..=MAX_PARTS).contains(&parts), "within bounds");
            assert!(
                parts.saturating_mul(PART_LEN) <= remaining,
                "within the input"
            );
        }
    }
}
