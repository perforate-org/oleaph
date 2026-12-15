//! Namespaces in the registry: who holds each, by its id and its name,
//! and the BFT shards that take a crash fault tolerant namespace's word.
//!
//! A BFT namespace is held by the shard its charter names; a crash fault
//! tolerant one by the operator that claims it. Names and ids are one
//! space for both, each handed out once.
//!
//! A transaction that spans a BFT shard and a crash fault tolerant
//! namespace takes the namespace's coordinator at its word, so its
//! operator can lose or forge its part. The shard takes that risk only
//! with a quorum of its committee and the operator's consent: a leave.

use std::io::{self, Write};

use oleaph_bft::{Domain, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{DualKey, DualSignature, Principal};
use oleaph_shard::{NamespaceId, ShardId};

use super::enrolment::Dissent;
use crate::NamespaceName;

/// What a signature on a namespace's claim is over, after the domain.
const CLAIM: &[u8] = b"oleaph-registry namespace";
/// What a signature on a leave is over, after the domain.
const LEAVE: &[u8] = b"oleaph-registry leave";

/// The tag of a namespace a crash fault tolerant operator holds.
const OPERATOR_TAG: u8 = 0;
/// The tag of a namespace a BFT shard holds.
const SHARD_TAG: u8 = 1;

/// A namespace's id and the name it goes by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    id: NamespaceId,
    name: NamespaceName,
}

impl Named {
    /// Namespace `id`, named `name`.
    #[must_use]
    pub const fn new(id: NamespaceId, name: NamespaceName) -> Self {
        Self { id, name }
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> NamespaceId {
        self.id
    }

    /// Its name.
    #[must_use]
    pub const fn name(&self) -> &NamespaceName {
        &self.name
    }

    /// Writes the id, `u32`, then the name with its length.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.id.get().to_le_bytes())?;
        put_bytes(out, self.name.as_str().as_bytes())
    }

    /// Reads what [`Named::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = NamespaceId::new(reader.read()?);
        let name = NamespaceName::from_bytes(reader.bytes()?)?;
        Ok(Self::new(id, name))
    }
}

/// Who holds a namespace, as the registry records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Holder {
    /// The operator that claims a crash fault tolerant namespace.
    Operator(Principal),
    /// The BFT shard a charter keeps it in.
    Shard(ShardId),
}

impl Holder {
    /// The tag, then the operator with its length or the shard, `u64`.
    pub(super) fn to_bytes(self) -> Vec<u8> {
        let mut bytes = Vec::new();
        match self {
            Self::Operator(operator) => {
                bytes.push(OPERATOR_TAG);
                // Writing to a vector does not fail, and a principal is
                // shorter than a `u32` counts.
                let _written = put_bytes(&mut bytes, operator.as_bytes());
            }
            Self::Shard(shard) => {
                bytes.push(SHARD_TAG);
                bytes.extend_from_slice(&shard.get().to_le_bytes());
            }
        }
        bytes
    }

    /// Reads what [`Holder::to_bytes`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            OPERATOR_TAG => Principal::from_bytes(reader.bytes()?)
                .map(Self::Operator)
                .ok_or(DecodeError::Invalid),
            SHARD_TAG => Ok(Self::Shard(ShardId::new(reader.read()?))),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// A crash fault tolerant namespace, and the operator that runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    namespace: Named,
    operator: Principal,
}

impl Claim {
    /// `namespace`, run by `operator`.
    #[must_use]
    pub const fn new(namespace: Named, operator: Principal) -> Self {
        Self {
            namespace,
            operator,
        }
    }

    /// The namespace.
    #[must_use]
    pub const fn namespace(&self) -> &Named {
        &self.namespace
    }

    /// Who runs it.
    #[must_use]
    pub const fn operator(&self) -> Principal {
        self.operator
    }

    /// What its operator signs to claim it, in `domain`.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), CLAIM].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the namespace, then the operator with its length.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.namespace.encode(out)?;
        put_bytes(out, self.operator.as_bytes())
    }

    /// Reads what [`Claim::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let namespace = Named::decode(reader)?;
        let operator = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        Ok(Self::new(namespace, operator))
    }
}

/// A [`Claim`] its operator signs, in the meta shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCertificate {
    claim: Claim,
    by_operator: DualSignature,
}

impl ClaimCertificate {
    /// `claim`, with `by_operator`, its operator's signature on
    /// [`Claim::statement`] in the meta shard's domain.
    #[must_use]
    pub const fn new(claim: Claim, by_operator: DualSignature) -> Self {
        Self { claim, by_operator }
    }

    /// The claim.
    #[must_use]
    pub const fn claim(&self) -> &Claim {
        &self.claim
    }

    /// The namespace, and the operator that claims it.
    pub(super) const fn subject(&self) -> (&Named, Principal) {
        (&self.claim.namespace, self.claim.operator)
    }

    /// Whether the operator, whose key is `key`, signed it in `domain`.
    pub(super) fn signed_by(&self, key: &DualKey, domain: Domain) -> bool {
        key.verify(&self.claim.statement(domain), &self.by_operator)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.claim.encode(out)?;
        self.by_operator.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let claim = Claim::decode(reader)?;
        let by_operator = DualSignature::decode(reader)?;
        Ok(Self::new(claim, by_operator))
    }
}

/// Leave for a BFT shard to take a crash fault tolerant namespace's
/// coordinator at its word, in transactions that span both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leave {
    shard: ShardId,
    namespace: NamespaceId,
}

impl Leave {
    /// Leave for `shard` to take `namespace`'s word.
    #[must_use]
    pub const fn new(shard: ShardId, namespace: NamespaceId) -> Self {
        Self { shard, namespace }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The namespace.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// What the shard's committee, and the namespace's operator, sign to
    /// consent to it, each in its own domain.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), LEAVE].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the shard, `u64`, then the namespace, `u32`.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&self.namespace.get().to_le_bytes())
    }

    /// Reads what [`Leave::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        Ok(Self::new(shard, NamespaceId::new(reader.read()?)))
    }
}

/// A [`Leave`] with the consent of both sides that bear its risk: a
/// quorum of the shard's committee of today, in the shard's domain, and
/// the namespace's operator, in the meta shard's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaveCertificate {
    leave: Leave,
    by_committee: Signatures,
    by_operator: DualSignature,
}

impl LeaveCertificate {
    /// `leave`, with the signatures of the shard's committee and of the
    /// namespace's operator on [`Leave::statement`].
    #[must_use]
    pub const fn new(leave: Leave, by_committee: Signatures, by_operator: DualSignature) -> Self {
        Self {
            leave,
            by_committee,
            by_operator,
        }
    }

    /// The leave.
    #[must_use]
    pub const fn leave(&self) -> &Leave {
        &self.leave
    }

    /// The shard, and the namespace whose word it takes.
    pub(super) const fn subject(&self) -> (ShardId, NamespaceId) {
        (self.leave.shard, self.leave.namespace)
    }

    /// Whether a quorum of `committee`, the shard's of today, and the
    /// operator, whose key is `operator`, signing in `meta`, the meta
    /// shard's domain, consent.
    pub(super) fn consented(
        &self,
        committee: &Vouchers,
        operator: &DualKey,
        meta: Domain,
    ) -> Result<(), Dissent> {
        self.by_committee
            .verify(
                committee.committee(),
                &self.leave.statement(committee.domain()),
            )
            .map_err(Dissent::Committee)?;
        if operator.verify(&self.leave.statement(meta), &self.by_operator) {
            Ok(())
        } else {
            Err(Dissent::Operator)
        }
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.leave.encode(out)?;
        self.by_committee.encode(out)?;
        self.by_operator.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let leave = Leave::decode(reader)?;
        let by_committee = Signatures::decode(reader)?;
        let by_operator = DualSignature::decode(reader)?;
        Ok(Self::new(leave, by_committee, by_operator))
    }
}
