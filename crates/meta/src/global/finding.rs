//! How a client finds where a namespace lives from its name, one key of
//! the registry at a time: the name gives the namespace's id, the id who
//! holds it, and the holder where to go next. A BFT namespace's first
//! shard stands with its committee and where its members listen, and each
//! turn of a shard's span, in the order the registry recorded them, says
//! what the shard holds since, and a split makes
//! another shard that stands likewise; a crash fault tolerant namespace's
//! operator says where its region meta listens.
//!
//! The client reads each key as the meta shard's committee proves it, all
//! at one version, so that the steps agree with each other. A member of a
//! shard about to hand keys over to another finds both shards' spans the
//! same way ([`Between`]).

use std::collections::BTreeMap;

use oleaph_bft::{Conveyance, Entries};
use oleaph_codec::DecodeError;

use crate::whole;
use oleaph_crypto::Principal;
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::{Deadline, End, Span};

use super::conveying::Turn;
use super::namespace::Holder;
use super::region::Region;
use super::registry::{
    Refusal, name_key, namespace_key, read_id, region_key, shard_key, span_key, split_key,
};
use crate::NamespaceName;
use crate::nodes::standing::Standing;

/// Where a namespace lives, as the registry says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Found {
    /// A BFT namespace, which its shards keep.
    Shards {
        /// The namespace.
        namespace: NamespaceId,
        /// The shards that keep it, each a span of its keys.
        map: ShardMap,
        /// Where each shard stands: its committee and where they listen.
        standings: BTreeMap<ShardId, Standing>,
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

/// The two shards a conveyance would be between, as the registry keeps
/// their spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Between {
    giver: Shard,
    taker: Shard,
}

impl Between {
    /// The spans of the registry's keys it reads for `giver` and `taker`,
    /// each to prove apart.
    #[must_use]
    pub fn spans(giver: ShardId, taker: ShardId) -> Vec<Span> {
        [giver, taker]
            .into_iter()
            .filter_map(|shard| {
                let key = span_key(shard);
                let end = End::Before([key.as_slice(), &[0]].concat());
                Span::new(key, end)
            })
            .collect()
    }

    /// `giver` and `taker` as the registry's keys `entries`, read in
    /// [`Between::spans`], hold them; or `None` when either keeps no span.
    ///
    /// # Errors
    ///
    /// When a span does not read.
    pub fn new(entries: &Entries, giver: ShardId, taker: ShardId) -> Result<Option<Self>, Refusal> {
        let kept = |shard| {
            let key = span_key(shard);
            let value = entries.iter().find(|(held, _)| *held == key);
            let read = value.map(|(_, bytes)| whole(bytes, Shard::decode));
            read.transpose().map_err(Refusal::Unreadable)
        };
        Ok(kept(giver)?
            .zip(kept(taker)?)
            .map(|(giver, taker)| Self { giver, taker }))
    }

    /// `span`, handed over from the one to the other until `until`, for
    /// their committees to consent to; or `None` when it cannot be.
    #[must_use]
    pub fn convey(&self, span: Span, until: Deadline) -> Option<Conveyance> {
        Conveyance::new(span, &self.giver, &self.taker, until)
    }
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
    /// The turns of a namespace's shards, and where each shard they
    /// make stands.
    Tiles(Box<Tiling>),
}

/// A BFT namespace's shards as far as a finding read them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tiling {
    namespace: NamespaceId,
    /// Each shard whose every turn it read.
    read: Vec<Shard>,
    standings: BTreeMap<ShardId, Standing>,
    /// The shards whose next turn it has yet to read.
    unread: Vec<Shard>,
    next: Next,
}

/// The key a tiling reads next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    /// The turn the shard's span took in the epoch it is in, if any.
    Turn(Shard),
    /// Where the shard a split made stands.
    Standing(ShardId),
}

impl Tiling {
    /// What reading its next key as `value` comes to.
    fn read(mut self, value: Option<&[u8]>) -> Result<Step, DecodeError> {
        self.next = match (self.next, value) {
            (Next::Turn(shard), None) => {
                self.read.push(shard);
                let Some(next) = self.unread.pop() else {
                    let map = ShardMap::from_shards(self.namespace, self.read);
                    return Ok(Step::Found(Found::Shards {
                        namespace: self.namespace,
                        map: map.ok_or(DecodeError::Invalid)?,
                        standings: self.standings,
                    }));
                };
                Next::Turn(next)
            }
            (Next::Turn(shard), Some(bytes)) => {
                let turn = whole(bytes, Turn::decode)?;
                let (after, made) = turn.take(&shard).ok_or(DecodeError::Invalid)?;
                match made {
                    None => Next::Turn(after),
                    Some(made) => {
                        let id = made.id();
                        self.unread.extend([after, made]);
                        Next::Standing(id)
                    }
                }
            }
            (Next::Standing(_), None) => return Err(DecodeError::Invalid),
            (Next::Standing(id), Some(bytes)) => {
                let _first = self.standings.insert(id, Standing::from_bytes(bytes)?);
                Next::Turn(self.unread.pop().ok_or(DecodeError::Invalid)?)
            }
        };
        Ok(Step::Read(Finding(Stage::Tiles(Box::new(self)))))
    }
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

    /// A finding of the namespace `id`.
    #[must_use]
    pub const fn of(id: NamespaceId) -> Self {
        Self(Stage::Holder(id))
    }

    /// The key it reads.
    #[must_use]
    pub fn key(&self) -> Vec<u8> {
        match &self.0 {
            Stage::Name(name) => name_key(name),
            Stage::Holder(namespace) => namespace_key(*namespace),
            Stage::Shard(_, shard) => shard_key(*shard),
            Stage::Region(_, operator) => region_key(*operator),
            Stage::Tiles(tiling) => match &tiling.next {
                Next::Turn(shard) => split_key(shard.id(), shard.epoch()),
                Next::Standing(shard) => shard_key(*shard),
            },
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
            (Stage::Shard(namespace, shard), Some(bytes)) => Stage::Tiles(Box::new(Tiling {
                namespace,
                read: Vec::new(),
                standings: BTreeMap::from([(shard, Standing::from_bytes(bytes)?)]),
                unread: Vec::new(),
                next: Next::Turn(Shard::whole(namespace, shard)),
            })),
            (Stage::Tiles(tiling), value) => return tiling.read(value),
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

    use oleaph_bft::{Committee, Domain, Epoch, Vouchers};
    use oleaph_codec::DecodeError;
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap, Split};

    use super::{Finding, Found, Stage, Step};
    use crate::global::conveying::Turn;
    use crate::global::region::Region;
    use crate::global::registry::{shard_key, split_key};
    use crate::nodes::standing::Standing;

    /// Where shard `id` stands, its one member node `id`.
    fn standing(id: u64) -> Standing {
        let seed = u8::try_from(id).unwrap();
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]).verifying_key();
        let committee = Committee::new(BTreeMap::from([(NodeId::new(id), key.clone())])).unwrap();
        let peer = Peer::new(SocketAddr::from(([127, 0, 0, 1], 7001)), key);
        Standing::new(
            Epoch::FIRST,
            Vouchers::new(committee, Domain::new([seed; 32])),
            BTreeMap::from([(NodeId::new(id), peer)]),
        )
    }

    /// Where namespace 3, which shard 7 keeps, lives, as a finding reads
    /// it from `keys`.
    fn found(keys: &BTreeMap<Vec<u8>, Vec<u8>>) -> Result<Found, DecodeError> {
        let mut finding = Finding(Stage::Shard(NamespaceId::new(3), ShardId::new(7)));
        loop {
            match finding
                .clone()
                .read(keys.get(&finding.key()).map(Vec::as_slice))?
            {
                Step::Read(next) => finding = next,
                Step::Found(found) => return Ok(found),
            }
        }
    }

    /// `split`, as the registry keeps it.
    fn kept(split: &Split) -> Vec<u8> {
        let mut bytes = Vec::new();
        Turn::Split(split.clone()).encode(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn a_finding_follows_each_split_of_a_namespace_s_shards() {
        let ns = NamespaceId::new(3);
        let (first, then) = (oleaph_shard::Epoch::ZERO, oleaph_shard::Epoch::new(1));
        let (at_m, at_f) = (
            Split::new("m", ShardId::new(9), first),
            Split::new("f", ShardId::new(10), then),
        );
        let mut keys = BTreeMap::from([(shard_key(ShardId::new(7)), standing(7).to_bytes())]);
        let whole = Shard::whole(ns, ShardId::new(7));
        let alone = ShardMap::from_shards(ns, [whole.clone()]).unwrap();
        let standings = BTreeMap::from([(ShardId::new(7), standing(7))]);
        assert_eq!(
            found(&keys),
            Ok(Found::Shards {
                namespace: ns,
                map: alone,
                standings: standings.clone(),
            }),
            "one shard"
        );
        let _m = keys.insert(split_key(ShardId::new(7), first), kept(&at_m));
        assert_eq!(found(&keys), Err(DecodeError::Invalid), "s9 stands nowhere");
        let _nine = keys.insert(shard_key(ShardId::new(9)), standing(9).to_bytes());
        let _f = keys.insert(split_key(ShardId::new(7), then), kept(&at_f));
        let _ten = keys.insert(shard_key(ShardId::new(10)), standing(10).to_bytes());
        let mut map = ShardMap::from_shards(ns, [whole.clone()]).unwrap();
        let halves = whole.split(&at_m).unwrap();
        map.split(&halves).unwrap();
        map.split(&halves.left().split(&at_f).unwrap()).unwrap();
        let mut all = standings;
        all.extend([9, 10].map(|id| (ShardId::new(id), standing(id))));
        assert_eq!(
            found(&keys),
            Ok(Found::Shards {
                namespace: ns,
                map,
                standings: all,
            }),
            "three shards, s7 split twice"
        );
        let outside = Split::new("z", ShardId::new(11), oleaph_shard::Epoch::new(1));
        let _z = keys.insert(split_key(ShardId::new(9), then), kept(&outside));
        let _eleven = keys.insert(shard_key(ShardId::new(11)), standing(11).to_bytes());
        assert!(found(&keys).is_ok(), "z is inside s9's span");
        let _f_in_nine = keys.insert(split_key(ShardId::new(9), then), kept(&at_f));
        assert_eq!(found(&keys), Err(DecodeError::Invalid), "f is not in s9's");
        let _garbled = keys.insert(split_key(ShardId::new(9), then), b"garbled".to_vec());
        assert!(found(&keys).is_err(), "garbled");
    }

    fn principal(seed: u8) -> Principal {
        Principal::of(&SigningKey::from_seed(Algorithm::Ed25519, [seed; 32]).verifying_key())
    }

    #[test]
    fn a_region_is_its_operator_s_own() {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]).verifying_key();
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
