//! Calls whose keys lie on several shards, on shards that trust no
//! coordinator.
//!
//! A call across shards runs ahead, at its coordinator, on what it reads
//! from each of them, and commits what it wrote in two phases
//! ([`two_phase`](crate::command::two_phase)). A shard trusted only by its
//! committee cannot take the coordinator's word for what the call wrote.
//! So the coordinator sends every shard one [`Claim`]: the call, and all it
//! read, from every shard. Each shard then
//!
//! 1. runs the call on what the claim says it read, which gives the parts
//!    of the transaction on every shard, and so its outline;
//! 2. checks what the claim says of its own keys against them; and
//! 3. prepares its own part, as if it had been sent it
//!    ([`Prepare`]).
//!
//! What the claim says of another shard's keys, this shard cannot check:
//! that one does, and the transaction commits only once each part its
//! outline names is shown prepared with that outline. Each part holds the
//! claim's digest, so parts of different claims never share an outline: a
//! coordinator that tells two shards different claims commits neither
//! (`specs/ahead/ahead.qnt`).

use oleaph_codec::{DecodeError, Reader};

use self::scout::put_len;
pub use self::scout::{Missing, Scout};
use super::{ClaimDigest, MAX_PARTS, Outline, Part, Prepare};
use crate::across::{Deadline, Primary, TxnId};
use crate::command::batch::WriteBatch;
use crate::command::body::Digest;
use crate::command::call::{Call, Kept};
use crate::command::txn::Transaction;
use crate::error::Result;
use crate::outcome::Abort;
use crate::span::{NamespaceId, Spans};
use crate::version::Version;

mod scout;

/// What a coordinator says of a call of an app it ran: what the call read,
/// from which shards, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    namespace: NamespaceId,
    call: Call,
    /// The version of the app it ran.
    digest: Digest,
    /// The moment it ran at.
    now: Deadline,
    /// Everything it read.
    read: Scout,
    /// The shards it touched, in the order of their first keys, each as the
    /// keys it held and the version it was read at.
    shards: Vec<(Spans, Version)>,
}

impl Claim {
    /// That `call`, of an app of `namespace` at the version of `digest`, ran
    /// at `now` on what `read` holds, read from `shards`. `None` when the
    /// call is no app's, carries a body or delivers a message, or when there
    /// are no shards, more than [`MAX_PARTS`] of them, or some that hold no
    /// keys or the same.
    #[must_use]
    pub fn new(
        (namespace, call): (NamespaceId, Call),
        (digest, now): (Digest, Deadline),
        read: Scout,
        mut shards: Vec<(Spans, Version)>,
    ) -> Option<Self> {
        shards.sort_by(|(one, _), (other, _)| one.start().cmp(&other.start()));
        let mut before = Spans::default();
        let apart = shards.iter().all(|(keys, _)| {
            let alone = !keys.is_empty() && keys.within(&before).is_empty();
            keys.iter().for_each(|span| before.insert(&span));
            alone
        });
        let runs = call.app_name().is_some() && call.body().is_none() && call.delivery().is_none();
        let stands = runs && apart && (1..=MAX_PARTS).contains(&shards.len());
        stands.then_some(Self {
            namespace,
            call,
            digest,
            now,
            read,
            shards,
        })
    }

    /// The keys of all the shards it touched.
    fn keys(&self) -> Spans {
        let mut all = Spans::default();
        let spans = self.shards.iter().flat_map(|(keys, _)| keys.iter());
        spans.for_each(|span| all.insert(&span));
        all
    }

    /// The parts of the transaction the call makes when it wrote `writes`,
    /// one for each shard, or `None` when it read or wrote keys of none of
    /// them.
    fn parts(&self, writes: &WriteBatch) -> Result<Option<Vec<Part>>> {
        let Some(app) = self.call.app_name() else {
            return Ok(None);
        };
        let all = self.keys();
        if !self.read.lies_in(&all) || !writes.fits(&all) {
            return Ok(None);
        }
        let claim = self.claimed()?;
        let part = |(keys, at): &(Spans, Version)| {
            let reads = self.read.within(keys).reads();
            let transaction = Transaction::new(*at, reads, writes.within(keys));
            Part::new(self.namespace, transaction).claimed(app.clone(), self.digest, claim)
        };
        Ok(Some(self.shards.iter().map(part).collect()))
    }

    /// What names it in the parts it makes.
    fn claimed(&self) -> Result<ClaimDigest> {
        let mut encoded = Vec::new();
        self.encode(&mut encoded)?;
        Ok(ClaimDigest::of(&encoded))
    }

    /// Appends `namespace u32 | call | digest | now u64 | read | count u32 |
    /// (keys | version u64)*`, the keys as [`Spans::encode`] writes them.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.namespace.get().to_le_bytes());
        self.call.encode(out)?;
        self.digest.encode(out);
        self.now.encode(out);
        self.read.encode(out)?;
        put_len(out, self.shards.len())?;
        for (keys, at) in &self.shards {
            keys.encode(out).map_err(crate::error::Error::too_large)?;
            out.extend_from_slice(&at.get().to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Claim::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let namespace = NamespaceId::new(reader.read()?);
        let call = Call::decode(reader)?;
        let digest = Digest::decode(reader)?;
        let now = Deadline::decode(reader)?;
        let read = Scout::decode(reader)?;
        let mut shards = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let keys = Spans::decode(reader)?;
            shards.push((keys, Version::new(reader.read()?)));
        }
        Self::new((namespace, call), (digest, now), read, shards).ok_or(DecodeError::Invalid)
    }
}

/// The first phase of a call across shards, on one of them.
///
/// The shard trusts the [`Claim`] only as far as it can check it: it runs the call on the
/// claim, checks what the claim says of its own keys, and prepares its own
/// part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ahead {
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
    claim: Claim,
    /// Which of the claim's shards it is for.
    place: usize,
}

impl Ahead {
    /// Prepares transaction `id`, which `claim` makes, on the shard at
    /// `place` among the claim's, in the order of their keys: it is decided
    /// at `primary`, and its coordinator means to have decided it by
    /// `deadline`. `None` when the claim has no such shard.
    #[must_use]
    pub fn new(
        (id, primary, deadline): (TxnId, Primary, Deadline),
        claim: Claim,
        place: usize,
    ) -> Option<Self> {
        let placed = place < claim.shards.len();
        placed.then_some(Self {
            id,
            primary,
            deadline,
            claim,
            place,
        })
    }

    /// The transaction.
    #[must_use]
    pub const fn id(&self) -> TxnId {
        self.id
    }

    /// By when its coordinator means to have decided it.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// The call.
    #[must_use]
    pub const fn call(&self) -> &Call {
        &self.claim.call
    }

    /// The keys of the shard it is for.
    fn keys(&self) -> Option<&Spans> {
        self.claim.shards.get(self.place).map(|(keys, _)| keys)
    }

    /// Whether a shard of `namespace` that holds `held` is the one it is
    /// for.
    pub(crate) fn fits(&self, namespace: NamespaceId, held: &Spans) -> bool {
        let keys = self.keys();
        self.claim.namespace == namespace && keys.is_some_and(|own| own.without(held).is_empty())
    }

    /// Runs the call on what the claim says it read, on a shard whose clock
    /// says `clock` and that has the app `resolve` finds: the one the
    /// coordinator ran, or none.
    pub(crate) fn run(
        self,
        clock: Deadline,
        resolve: impl FnOnce(&Call) -> std::result::Result<Kept, Abort>,
    ) -> Founded {
        let unfounded = Abort::Unfounded(self.id);
        if !self.claim.now.is_near(clock) {
            return Founded::refused(0, unfounded);
        }
        let kept = match resolve(&self.claim.call) {
            Ok(kept) if kept.digest() == Some(self.claim.digest) => kept,
            Ok(_) => return Founded::refused(0, Abort::Reinstalled),
            Err(abort) => return Founded::refused(0, abort),
        };
        let mut read = self.claim.read.clone();
        let ran = match self.claim.call.run(self.claim.now, &mut read, &kept) {
            Ok(Ok(ran)) => ran,
            Ok(Err(abort)) => return Founded::refused(0, abort),
            // What it burned until then is not told: it counts as all it
            // may.
            Err(_missing) => return Founded::refused(kept.fuel().get(), unfounded),
        };
        let burned = ran.burned();
        let (_reply, writes, asked, strayed) = ran.into_parts();
        if let Some(key) = strayed {
            return Founded::refused(burned, Abort::Undeclared(key));
        }
        if !asked.is_empty() {
            return Founded::refused(burned, Abort::Unanswerable);
        }
        let part = self.prepared(&writes).ok_or(unfounded);
        Founded { burned, part }
    }

    /// The part of the shard it is for when the call wrote `writes`, and
    /// what the claim says of the shard's keys, unless the claim does not
    /// hold together.
    fn prepared(self, writes: &WriteBatch) -> Option<(Prepare, Scout)> {
        let mut parts = self.claim.parts(writes).ok()??;
        let digests = parts.iter().map(Part::digest);
        let outline = Outline::of(digests.collect::<Result<Vec<_>>>().ok()?)?;
        let read = self.claim.read.within(self.keys()?);
        let part = (self.place < parts.len()).then(|| parts.swap_remove(self.place))?;
        let prepare = Prepare::new(self.id, self.primary, self.deadline, outline, part);
        Some((prepare, read))
    }

    /// Appends `id u128 | primary | deadline u64 | place u32 | claim`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.id.encode(out);
        self.primary
            .encode(out)
            .map_err(crate::error::Error::too_large)?;
        self.deadline.encode(out);
        put_len(out, self.place)?;
        self.claim.encode(out)
    }

    /// Reads what [`Ahead::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = TxnId::decode(reader)?;
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        let place = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        let claim = Claim::decode(reader)?;
        Self::new((id, primary, deadline), claim, place).ok_or(DecodeError::Invalid)
    }
}

/// What an [`Ahead`] came to on one shard.
#[derive(Debug)]
pub(crate) struct Founded {
    burned: u64,
    part: std::result::Result<(Prepare, Scout), Abort>,
}

impl Founded {
    const fn refused(burned: u64, abort: Abort) -> Self {
        Self {
            burned,
            part: Err(abort),
        }
    }

    /// The fuel the run burned.
    pub(crate) const fn burned(&self) -> u64 {
        self.burned
    }

    /// The shard's part, to prepare once its keys hold what the claim says
    /// of them, or why there is none.
    pub(crate) fn into_part(self) -> std::result::Result<(Prepare, Scout), Abort> {
        self.part
    }
}
