//! Where a crash fault tolerant operator's region meta listens, as the
//! operator itself says, so that a client that finds one of its
//! namespaces in the registry knows whom to ask where the namespace's
//! keys are placed.
//!
//! The operator bears the risk of a wrong entry, its own namespaces
//! being unreachable, so it alone signs it. Each says more than the one
//! before it, by its serial, so that an old one is not played again.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_bft::Domain;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{DualKey, DualSignature, Principal};

/// What a signature on a region is over, after the domain.
const REGION: &[u8] = b"oleaph-registry region";

/// The most entries a region lists, as many as a region meta's members.
pub const MAX_ENTRIES: usize = 16;

/// The members of an operator's region meta, and where each listens, as
/// of its `serial`th word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    operator: Principal,
    serial: u64,
    entries: BTreeMap<NodeId, Peer>,
}

impl Region {
    /// `operator`'s region meta, whose members are `entries`, as its
    /// `serial`th word; or `None` unless it lists one to
    /// [`MAX_ENTRIES`] members.
    #[must_use]
    pub fn new(operator: Principal, serial: u64, entries: BTreeMap<NodeId, Peer>) -> Option<Self> {
        (!entries.is_empty() && entries.len() <= MAX_ENTRIES).then_some(Self {
            operator,
            serial,
            entries,
        })
    }

    /// Whose region meta it is.
    #[must_use]
    pub const fn operator(&self) -> Principal {
        self.operator
    }

    /// Which word of the operator's it is.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// The members, and where each listens.
    #[must_use]
    pub const fn entries(&self) -> &BTreeMap<NodeId, Peer> {
        &self.entries
    }

    /// What its operator signs to say it, in `domain`.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), REGION].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the operator with its length, the serial, `u64`, the count
    /// of entries, `u8`, then each entry's node, `u64`, and peer: what
    /// the registry keeps of the operator's region.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, self.operator.as_bytes())?;
        out.write_all(&self.serial.to_le_bytes())?;
        // `new` holds the count to `MAX_ENTRIES`.
        let count = u8::try_from(self.entries.len()).unwrap_or(u8::MAX);
        out.write_all(&[count])?;
        let mut bytes = Vec::new();
        for (node, peer) in &self.entries {
            bytes.extend_from_slice(&node.get().to_le_bytes());
            peer.encode(&mut bytes);
        }
        out.write_all(&bytes)
    }

    /// Reads what [`Region::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let operator = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        let serial = reader.read()?;
        let count = reader.read::<u8>()?;
        let mut entries = BTreeMap::new();
        for _ in 0..count {
            let node = NodeId::new(reader.read()?);
            // In ascending order, as `encode` writes them, so that a
            // region reads from one string of bytes only.
            if entries
                .last_key_value()
                .is_some_and(|(last, _)| *last >= node)
            {
                return Err(DecodeError::Invalid);
            }
            let _fresh = entries.insert(node, Peer::decode(reader)?);
        }
        Self::new(operator, serial, entries).ok_or(DecodeError::Invalid)
    }
}

/// A [`Region`] its operator signs, in the meta shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionCertificate {
    region: Region,
    by_operator: DualSignature,
}

impl RegionCertificate {
    /// `region`, with `by_operator`, its operator's signature on
    /// [`Region::statement`] in the meta shard's domain.
    #[must_use]
    pub const fn new(region: Region, by_operator: DualSignature) -> Self {
        Self {
            region,
            by_operator,
        }
    }

    /// The region.
    #[must_use]
    pub const fn region(&self) -> &Region {
        &self.region
    }

    /// Whose region meta it is, and which word of the operator's.
    pub(super) const fn subject(&self) -> (Principal, u64) {
        (self.region.operator, self.region.serial)
    }

    /// The region, as the registry records it, if its operator, whose
    /// key is `key`, signed it in `domain`.
    pub(super) fn vouched(&self, key: &DualKey, domain: Domain) -> Option<Vec<u8>> {
        if !key.verify(&self.region.statement(domain), &self.by_operator) {
            return None;
        }
        let mut bytes = Vec::new();
        // Writing to a vector does not fail.
        let _written = self.region.encode(&mut bytes);
        Some(bytes)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.region.encode(out)?;
        self.by_operator.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let region = Region::decode(reader)?;
        let by_operator = DualSignature::decode(reader)?;
        Ok(Self::new(region, by_operator))
    }
}
