//! How a client finds where a namespace lives from its name, one key of
//! the registry at a time: the name gives the namespace's id, the id who
//! holds it, and the holder where to go next. A BFT namespace's shard
//! stands with its committee and where its members listen; a crash fault
//! tolerant namespace's operator says where its region meta listens.
//!
//! The client reads each key as the meta shard's committee proves it, all
//! at one version, so that the steps agree with each other.

use oleaph_codec::DecodeError;
use oleaph_crypto::Principal;
use oleaph_shard::{NamespaceId, ShardId};

use super::namespace::Holder;
use super::region::Region;
use super::registry::{Standing, name_key, namespace_key, read_id, region_key, shard_key, whole};
use crate::NamespaceName;

/// Where a namespace lives, as the registry says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Found {
    /// A BFT namespace, which a shard keeps.
    Shard {
        /// The namespace.
        namespace: NamespaceId,
        /// The shard that keeps it.
        shard: ShardId,
        /// Where the shard stands: its committee and where they listen.
        standing: Standing,
    },
    /// A crash fault tolerant namespace, which an operator runs.
    Region {
        /// The namespace.
        namespace: NamespaceId,
        /// The operator that runs it.
        operator: Principal,
        /// Where the operator's region meta listens, unless the operator
        /// has not said.
        region: Option<Region>,
    },
    /// No namespace goes by the name.
    Unnamed,
}

/// The next key to read to find a namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding(Stage);

/// What a finding reads next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// The namespace a name names.
    Name(NamespaceName),
    /// Who holds a namespace.
    Holder(NamespaceId),
    /// Where the shard that keeps a namespace stands.
    Shard(NamespaceId, ShardId),
    /// Where the region meta of a namespace's operator listens.
    Region(NamespaceId, Principal),
}

/// What a finding comes to once it read a key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// Another key to read.
    Read(Finding),
    /// Where the namespace lives.
    Found(Found),
}

impl Finding {
    /// A finding of the namespace named `name`.
    #[must_use]
    pub const fn new(name: NamespaceName) -> Self {
        Self(Stage::Name(name))
    }

    /// The key it reads.
    #[must_use]
    pub fn key(&self) -> Vec<u8> {
        match &self.0 {
            Stage::Name(name) => name_key(name),
            Stage::Holder(namespace) => namespace_key(*namespace),
            Stage::Shard(_, shard) => shard_key(*shard),
            Stage::Region(_, operator) => region_key(*operator),
        }
    }

    /// What it comes to once its key reads `value`, or none.
    ///
    /// # Errors
    ///
    /// When the value does not read, or the registry misses what it
    /// always holds: who holds a named namespace, and where a shard that
    /// keeps one stands.
    pub fn read(self, value: Option<&[u8]>) -> Result<Step, DecodeError> {
        let stage = match (self.0, value) {
            (Stage::Name(_), None) => return Ok(Step::Found(Found::Unnamed)),
            (Stage::Region(namespace, operator), None) => {
                return Ok(Step::Found(Found::Region {
                    namespace,
                    operator,
                    region: None,
                }));
            }
            (Stage::Holder(_) | Stage::Shard(..), None) => return Err(DecodeError::Invalid),
            (Stage::Name(_), Some(bytes)) => Stage::Holder(whole(bytes, read_id)?),
            (Stage::Holder(namespace), Some(bytes)) => match whole(bytes, Holder::decode)? {
                Holder::Shard(shard) => Stage::Shard(namespace, shard),
                Holder::Operator(operator) => Stage::Region(namespace, operator),
            },
            (Stage::Shard(namespace, shard), Some(bytes)) => {
                return Ok(Step::Found(Found::Shard {
                    namespace,
                    shard,
                    standing: Standing::from_bytes(bytes)?,
                }));
            }
            (Stage::Region(namespace, operator), Some(bytes)) => {
                let region = whole(bytes, Region::decode)?;
                if region.operator() != operator {
                    return Err(DecodeError::Invalid);
                }
                return Ok(Step::Found(Found::Region {
                    namespace,
                    operator,
                    region: Some(region),
                }));
            }
        };
        Ok(Step::Read(Self(stage)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use oleaph_codec::DecodeError;
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::NamespaceId;

    use super::{Finding, Stage};
    use crate::global::region::Region;

    fn principal(seed: u8) -> Principal {
        Principal::of(&SigningKey::from_seed(Algorithm::Ed25519, [seed; 32]).verifying_key())
    }

    #[test]
    fn a_region_is_its_operator_s_own() {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]).verifying_key();
        let peer = Peer::new(SocketAddr::from(([127, 0, 0, 1], 7001)), key);
        let entries = BTreeMap::from([(NodeId::new(1), peer)]);
        let region = Region::new(principal(2), 1, entries).unwrap();
        let mut bytes = Vec::new();
        region.encode(&mut bytes).unwrap();
        let theirs = Finding(Stage::Region(NamespaceId::new(4), principal(3)));
        assert_eq!(
            theirs.read(Some(&bytes)),
            Err(DecodeError::Invalid),
            "another operator's"
        );
        let own = Finding(Stage::Region(NamespaceId::new(4), principal(2)));
        assert!(own.read(Some(&bytes)).is_ok(), "its own");
    }
}
