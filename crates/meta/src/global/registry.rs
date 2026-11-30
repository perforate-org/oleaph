//! The registry's state machine: how the meta shard reads a mutation
//! against the registry as it stands, into the key-value changes that
//! record it, or refuses it.
//!
//! The registry lives in the meta shard's key-value state, so that the
//! meta shard's state certificates, and the proofs that check against
//! them, vouch for it to every shard that follows it:
//!
//! ```text
//! registry/version             the count of mutations recorded, u64
//! registry/record/<version>    the mutation that made the version
//! registry/shard/<shard>       the shard's epoch and its vouchers
//! ```
//!
//! Versions and shards in keys are big-endian, so that they sort in
//! order. A record is never overwritten: each mutation is one version
//! further.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Bound;

use oleaph_bft::{Disallowed, Epoch, Rejection, Rules, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::ShardId;
use oleaph_storage::{Command, KvState, WriteBatch};

use super::mutation::{CharterCertificate, Mutation};

/// The key of the count of mutations recorded.
const VERSION: &[u8] = b"registry/version";
/// Where the record of each version is kept.
const RECORDS: &[u8] = b"registry/record/";
/// Where the standing of each shard is kept.
const SHARDS: &[u8] = b"registry/shard/";

/// The key of the record of `version`.
fn record_key(version: u64) -> Vec<u8> {
    [RECORDS, &version.to_be_bytes()].concat()
}

/// The key of the standing of `shard`.
fn shard_key(shard: ShardId) -> Vec<u8> {
    [SHARDS, &shard.get().to_be_bytes()].concat()
}

/// Where a shard stands: the epoch it is in, and who vouches for it in
/// that epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    epoch: Epoch,
    vouchers: Vouchers,
}

impl Standing {
    /// In `epoch`, vouched for by `vouchers`.
    #[must_use]
    pub const fn new(epoch: Epoch, vouchers: Vouchers) -> Self {
        Self { epoch, vouchers }
    }

    /// The epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The committee of the epoch, and the domain it signs in.
    #[must_use]
    pub const fn vouchers(&self) -> &Vouchers {
        &self.vouchers
    }

    /// The epoch, `u64`, then the vouchers.
    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.epoch.get().to_le_bytes().to_vec();
        // Writing to a vector does not fail, and a committee read from a
        // mutation holds fewer members than a `u32` counts.
        let _written = self.vouchers.encode(&mut bytes);
        bytes
    }

    /// Reads what [`Standing::to_bytes`] wrote.
    fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let epoch = Epoch::new(reader.read()?);
        let vouchers = Vouchers::decode(&mut reader)?;
        reader.finish()?;
        Ok(Self::new(epoch, vouchers))
    }
}

/// The side whose consent a mutation lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Side {
    /// The meta shard's committee of today.
    Meta,
    /// A new shard's first committee.
    Members,
    /// A shard's committee of today.
    Committee,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Meta => "the meta shard's committee",
            Self::Members => "the first committee",
            Self::Committee => "the committee of today",
        })
    }
}

/// Why the registry does not take a mutation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The command is not a mutation.
    #[error("not a mutation: {0}")]
    Garbled(DecodeError),
    /// A charter of the meta shard, which its first committee charters.
    #[error("the meta shard is chartered by its first committee")]
    Meta,
    /// A charter of a shard chartered before: an id is handed out once.
    #[error("{0} is chartered already")]
    Taken(ShardId),
    /// A change of a shard never chartered.
    #[error("{0} is not chartered")]
    Unknown(ShardId),
    /// A side that bears the mutation's risk does not consent to it.
    #[error("{side} does not consent: {rejection}")]
    Unendorsed {
        /// The side.
        side: Side,
        /// What is wrong with its signatures.
        rejection: Rejection,
    },
    /// The registry holds as many versions as a `u64` counts.
    #[error("the registry's versions are exhausted")]
    Exhausted,
    /// What the registry holds does not read.
    #[error("the registry does not read: {0}")]
    Unreadable(DecodeError),
}

/// The registry of the global meta shard: what its rules allow, from the
/// meta shard's id and its first committee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    meta: ShardId,
    first: Vouchers,
}

impl Registry {
    /// The registry of meta shard `meta`, whose first committee is
    /// `first`'s, signing in its domain.
    #[must_use]
    pub const fn new(meta: ShardId, first: Vouchers) -> Self {
        Self { meta, first }
    }

    /// The count of mutations `kv` records: its version.
    ///
    /// # Errors
    ///
    /// When what `kv` holds is not a count.
    pub fn version(kv: &KvState) -> Result<u64, Refusal> {
        kv.get(VERSION).map_or(Ok(0), |bytes| {
            let mut reader = Reader::new(bytes);
            let version = reader.read().map_err(Refusal::Unreadable)?;
            reader.finish().map_err(Refusal::Unreadable)?;
            Ok(version)
        })
    }

    /// The mutation that made `version` of the registry in `kv`, if it
    /// reached it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn recorded(kv: &KvState, version: u64) -> Result<Option<Mutation>, Refusal> {
        kv.get(&record_key(version))
            .map(|bytes| Mutation::decode(bytes).map_err(Refusal::Unreadable))
            .transpose()
    }

    /// Where `shard` stands in `kv`, if it is chartered: the meta shard
    /// is, with its first committee, until it changes.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn standing(&self, kv: &KvState, shard: ShardId) -> Result<Option<Standing>, Refusal> {
        match kv.get(&shard_key(shard)) {
            Some(bytes) => Standing::from_bytes(bytes)
                .map(Some)
                .map_err(Refusal::Unreadable),
            None if shard == self.meta => Ok(Some(Standing::new(Epoch::FIRST, self.first.clone()))),
            None => Ok(None),
        }
    }

    /// Where every chartered shard stands in `kv`, the meta shard among
    /// them.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of a shard does not read.
    pub fn shards(&self, kv: &KvState) -> Result<BTreeMap<ShardId, Standing>, Refusal> {
        let mut shards = Self::recorded_shards(kv)?;
        let _meta = shards
            .entry(self.meta)
            .or_insert_with(|| Standing::new(Epoch::FIRST, self.first.clone()));
        Ok(shards)
    }

    /// Where every shard `kv` records stands: every chartered one, and
    /// the meta shard once its committee changed.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of a shard does not read.
    pub fn recorded_shards(kv: &KvState) -> Result<BTreeMap<ShardId, Standing>, Refusal> {
        let mut shards = BTreeMap::new();
        for (key, bytes) in kv
            .range(Bound::Included(SHARDS), Bound::Unbounded)
            .take_while(|(key, _)| key.starts_with(SHARDS))
        {
            let id = key
                .strip_prefix(SHARDS)
                .and_then(|id| <[u8; 8]>::try_from(id).ok())
                .ok_or(Refusal::Unreadable(DecodeError::Invalid))?;
            let standing = Standing::from_bytes(bytes).map_err(Refusal::Unreadable)?;
            drop(shards.insert(ShardId::new(u64::from_be_bytes(id)), standing));
        }
        Ok(shards)
    }

    /// Where the shard that `mutation` names stands once it is made, if
    /// the registry in `kv` allows it.
    fn check(&self, kv: &KvState, mutation: &Mutation) -> Result<(ShardId, Standing), Refusal> {
        match mutation {
            Mutation::Charter(certificate) => self.charter(kv, certificate),
            Mutation::Change { shard, certificate } => {
                let today = self.standing(kv, *shard)?.ok_or(Refusal::Unknown(*shard))?;
                let vouchers = today.vouchers();
                certificate
                    .verify(vouchers.committee(), vouchers.domain(), today.epoch())
                    .map_err(|rejection| Refusal::Unendorsed {
                        side: Side::Committee,
                        rejection,
                    })?;
                Ok((
                    *shard,
                    Standing::new(certificate.epoch(), vouchers.after(certificate)),
                ))
            }
        }
    }

    /// Where the shard that `certificate` charters stands, if the
    /// registry in `kv` allows it.
    fn charter(
        &self,
        kv: &KvState,
        certificate: &CharterCertificate,
    ) -> Result<(ShardId, Standing), Refusal> {
        let charter = certificate.charter();
        let shard = charter.shard();
        if shard == self.meta {
            return Err(Refusal::Meta);
        }
        if self.standing(kv, shard)?.is_some() {
            return Err(Refusal::Taken(shard));
        }
        let meta = self
            .standing(kv, self.meta)?
            .ok_or(Refusal::Unknown(self.meta))?;
        endorsed(certificate, Side::Meta, meta.vouchers())?;
        let first = charter.vouchers();
        endorsed(certificate, Side::Members, &first)?;
        Ok((shard, Standing::new(Epoch::FIRST, first)))
    }

    /// The changes that record `command` in `kv`.
    fn record(&self, kv: &KvState, command: &[u8]) -> Result<Command, Refusal> {
        let mutation = Mutation::decode(command).map_err(Refusal::Garbled)?;
        let (shard, standing) = self.check(kv, &mutation)?;
        let version = Self::version(kv)?
            .checked_add(1)
            .ok_or(Refusal::Exhausted)?;
        let batch = WriteBatch::new()
            .put(VERSION, version.to_le_bytes().to_vec())
            .put(record_key(version), command)
            .put(shard_key(shard), standing.to_bytes());
        Ok(Command::Kv(batch))
    }
}

/// Checks that a quorum of `vouchers`' committee, on `side`, signed the
/// charter `certificate` holds, in its domain.
fn endorsed(
    certificate: &CharterCertificate,
    side: Side,
    vouchers: &Vouchers,
) -> Result<(), Refusal> {
    let signatures = match side {
        Side::Meta => certificate.by_meta(),
        Side::Members | Side::Committee => certificate.by_members(),
    };
    let statement = certificate.charter().statement(vouchers.domain());
    signatures
        .verify(vouchers.committee(), &statement)
        .map_err(|rejection| Refusal::Unendorsed { side, rejection })
}

impl Rules for Registry {
    /// Records `command`, a [`Mutation`], one version further, with
    /// where the shard it names stands after: whoever signed it, since
    /// the mutation carries the consent it needs.
    fn read(
        &self,
        kv: &KvState,
        _sender: Principal,
        command: &[u8],
    ) -> Result<Command, Disallowed> {
        self.record(kv, command).map_err(Disallowed::new)
    }
}
