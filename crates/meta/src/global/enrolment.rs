//! Who runs the nodes: operators, which the meta shard's committee
//! admits, and the nodes each operator vouches for as its own.
//!
//! A node is enrolled under a key it keeps for good, which votes nowhere:
//! it signs which keys the node votes with, each of which counts for one
//! epoch of one shard (`specs/tenure`). A new shard's charter names its
//! members' keys, and each of them signs it. A node that stands by for a
//! seat says beforehand under which key, by a [`Pledge`].
//!
//! A committee seats one node of each operator, so that its members fail
//! apart: the registry seats only nodes it knows the operator of.

use std::collections::BTreeSet;
use std::io::{self, Write};

use oleaph_bft::{Committee, Domain, Rejection, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::{DualKey, DualSignature, Principal, ResistantKey, Signature, VerifyingKey};

use super::declaration::Declaration;
use super::requirement::{Requirements, Shortfall};

/// What a signature on an operator's admission is over, after the domain.
const OPERATOR: &[u8] = b"oleaph-registry operator";
/// What a signature on a node is over, after the domain.
const NODE: &[u8] = b"oleaph-registry node";
/// What a signature on a pledge is over, after the domain.
const PLEDGE: &[u8] = b"oleaph-registry pledge";

/// Who withholds consent to a mutation that needs both a committee and
/// an operator.
#[derive(Debug)]
pub(super) enum Dissent {
    /// The committee, for what is wrong with its signatures.
    Committee(Rejection),
    /// The operator itself.
    Operator,
}

/// Why a committee may not seat its members.
#[derive(Debug)]
pub(super) enum Unseat {
    /// Two members are of one operator, which may fail them together.
    Crowded(Principal),
    /// The members fall short of what the registry requires.
    Unfit(Shortfall),
}

/// An operator's admission: its key, with the consent of a quorum of the
/// meta shard's committee of today and of the operator itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorCertificate {
    key: DualKey,
    by_meta: Signatures,
    by_operator: DualSignature,
}

impl OperatorCertificate {
    /// The operator whose key is `key`, admitted by `by_meta`, signatures
    /// of the meta shard's committee, and `by_operator`, the operator's
    /// own, each on [`OperatorCertificate::statement`] in the meta shard's
    /// domain.
    #[must_use]
    pub const fn new(key: DualKey, by_meta: Signatures, by_operator: DualSignature) -> Self {
        Self {
            key,
            by_meta,
            by_operator,
        }
    }

    /// What both sides sign to admit the operator whose key is `key`, in
    /// `domain`.
    #[must_use]
    pub fn statement(key: &DualKey, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), OPERATOR].concat();
        // Writing to a vector does not fail.
        let _written = key.encode(&mut bytes);
        bytes
    }

    /// The operator.
    #[must_use]
    pub fn operator(&self) -> Principal {
        self.key.principal()
    }

    /// The operator's key, as the registry records it, if a quorum of
    /// `meta`, the meta shard's committee of today, and the operator
    /// itself consent to the admission, in `meta`'s domain.
    pub(super) fn consented(&self, meta: &Vouchers) -> Result<Vec<u8>, Dissent> {
        let statement = Self::statement(&self.key, meta.domain());
        self.by_meta
            .verify(meta.committee(), &statement)
            .map_err(Dissent::Committee)?;
        if !self.key.verify(&statement, &self.by_operator) {
            return Err(Dissent::Operator);
        }
        let mut key = Vec::new();
        // Writing to a vector does not fail.
        let _written = self.key.encode(&mut key);
        Ok(key)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.key.encode(out)?;
        self.by_meta.encode(out)?;
        self.by_operator.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let key = DualKey::decode(reader)?;
        let by_meta = Signatures::decode(reader)?;
        let by_operator = DualSignature::decode(reader)?;
        Ok(Self::new(key, by_meta, by_operator))
    }
}

/// A node an operator runs: its id, the key it is enrolled under, and what
/// its operator declares of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    id: NodeId,
    key: ResistantKey,
    operator: Principal,
    declared: Declaration,
}

impl Node {
    /// Node `id`, enrolled under `key`, run by `operator`, which declares
    /// `declared` of it.
    #[must_use]
    pub const fn new(
        id: NodeId,
        key: ResistantKey,
        operator: Principal,
        declared: Declaration,
    ) -> Self {
        Self {
            id,
            key,
            operator,
            declared,
        }
    }

    /// What its operator declares of it.
    #[must_use]
    pub const fn declared(&self) -> &Declaration {
        &self.declared
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// Checks that `committee` seats `members`, the nodes recorded under its
    /// members' ids, one of each operator, and that they meet `requirements`.
    pub(super) fn seat(
        committee: &Committee,
        members: &[Self],
        requirements: &Requirements,
    ) -> Result<(), Unseat> {
        let mut operators = BTreeSet::new();
        for node in members {
            if !operators.insert(node.operator) {
                return Err(Unseat::Crowded(node.operator));
            }
        }
        requirements
            .met(
                committee,
                members.iter().map(|node| (node.id, &node.declared)),
            )
            .map_err(Unseat::Unfit)
    }

    /// Whether it is enrolled under `key`.
    pub(super) fn enrolled(&self, key: &VerifyingKey) -> bool {
        self.key.key() == key
    }

    /// Whether `signature` is its own on `statement`.
    pub(super) fn signed(&self, statement: &[u8], signature: &Signature) -> bool {
        self.key.key().verify(statement, signature)
    }

    /// `committee` with it seated in `leaving`'s place, under `key`, if
    /// `leaving` is a member and it is not.
    pub(super) fn replacing(
        &self,
        committee: &Committee,
        leaving: NodeId,
        key: VerifyingKey,
    ) -> Option<Committee> {
        if committee.key(leaving).is_none() || committee.key(self.id).is_some() {
            return None;
        }
        let members = committee
            .members()
            .filter(|member| *member != leaving)
            .filter_map(|member| Some((member, committee.key(member)?.clone())))
            .chain(std::iter::once((self.id, key)))
            .collect();
        Committee::new(members).ok()
    }

    /// Who runs it.
    #[must_use]
    pub const fn operator(&self) -> Principal {
        self.operator
    }

    /// What its operator signs to vouch for it, in `domain`.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), NODE].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the id, `u64`, the key, the operator with its length, then
    /// the declaration.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.id.get().to_le_bytes())?;
        self.key.key().encode(out)?;
        put_bytes(out, self.operator.as_bytes())?;
        self.declared.encode(out)
    }

    /// Reads what [`Node::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = NodeId::new(reader.read()?);
        let key = ResistantKey::decode(reader)?;
        let operator = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        let declared = Declaration::decode(reader)?;
        Ok(Self::new(id, key, operator, declared))
    }
}

/// A [`Node`] its operator vouches for, in the meta shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeCertificate {
    node: Node,
    by_operator: DualSignature,
}

impl NodeCertificate {
    /// `node`, with `by_operator`, its operator's signature on
    /// [`Node::statement`] in the meta shard's domain.
    #[must_use]
    pub const fn new(node: Node, by_operator: DualSignature) -> Self {
        Self { node, by_operator }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> &Node {
        &self.node
    }

    /// The node's id, and the operator that must vouch for it.
    pub(super) const fn claim(&self) -> (NodeId, Principal) {
        (self.node.id, self.node.operator)
    }

    /// The node, as the registry records it, if its operator, whose key
    /// is `key`, signed it in `domain`.
    pub(super) fn vouched(&self, key: &DualKey, domain: Domain) -> Option<Vec<u8>> {
        if !key.verify(&self.node.statement(domain), &self.by_operator) {
            return None;
        }
        let mut bytes = Vec::new();
        // Writing to a vector does not fail.
        let _written = self.node.encode(&mut bytes);
        Some(bytes)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.node.encode(out)?;
        self.by_operator.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = Node::decode(reader)?;
        let by_operator = DualSignature::decode(reader)?;
        Ok(Self::new(node, by_operator))
    }
}

/// The key a node votes with where a committee seats it in a member's
/// place next.
///
/// A key is pledged once and seats its node once: the node pledges another
/// when a committee took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pledge {
    node: NodeId,
    key: ResistantKey,
}

impl Pledge {
    /// Node `node` votes with `key` where it is seated next.
    #[must_use]
    pub const fn new(node: NodeId, key: ResistantKey) -> Self {
        Self { node, key }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// The key it votes with.
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        self.key.key()
    }

    /// What the node signs, with the key it is enrolled under, to pledge
    /// it, in `domain`.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), PLEDGE].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the node, `u64`, then the key.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.node.get().to_le_bytes())?;
        self.key.key().encode(out)
    }

    /// Reads what [`Pledge::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Ok(Self::new(node, ResistantKey::decode(reader)?))
    }
}

/// A [`Pledge`] its node signed, in the meta shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PledgeCertificate {
    pledge: Pledge,
    by_node: Signature,
}

impl PledgeCertificate {
    /// `pledge`, with `by_node`, the node's signature on
    /// [`Pledge::statement`] in the meta shard's domain, by the key it is
    /// enrolled under.
    #[must_use]
    pub const fn new(pledge: Pledge, by_node: Signature) -> Self {
        Self { pledge, by_node }
    }

    /// The node that made it.
    pub(super) const fn node(&self) -> NodeId {
        self.pledge.node()
    }

    /// The pledge, if `node`, as the registry records it, signed it in
    /// `domain`.
    pub(super) fn verified(&self, node: &Node, domain: Domain) -> Option<&Pledge> {
        let statement = self.pledge.statement(domain);
        node.signed(&statement, &self.by_node)
            .then_some(&self.pledge)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.pledge.encode(out)?;
        self.by_node.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let pledge = Pledge::decode(reader)?;
        Ok(Self::new(pledge, Signature::decode(reader)?))
    }
}
