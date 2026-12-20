//! Where one shard is: its descriptor and its replicas; and what its
//! apps spent there.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{NodeId, Replicated};
use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
use oleaph_storage::{AppName, Spent};

/// A shard as the registry records it: the shard, the nodes in its
/// membership, and the log entry of that membership in the shard's own
/// log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    shard: Shard,
    replicas: BTreeSet<NodeId>,
    membership: u64,
}

/// What a report did to the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reported {
    /// The registry now records the placement.
    Recorded,
    /// The registry records a newer placement of the shard already, or the
    /// same one: it kept that.
    Stale,
}

impl Placement {
    /// `shard` on `replicas`, whose membership is the entry at index
    /// `membership` of the shard's log.
    #[must_use]
    pub const fn new(shard: Shard, replicas: BTreeSet<NodeId>, membership: u64) -> Self {
        Self {
            shard,
            replicas,
            membership,
        }
    }

    /// Where `replica`'s shard is, as `replica` knows it.
    #[must_use]
    pub fn of(replica: &impl Replicated) -> Self {
        let members = replica.members();
        let replicas = members.peers().map(|(id, _)| id).collect();
        Self::new(replica.shard(), replicas, members.position())
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// The shard's id.
    #[must_use]
    pub const fn id(&self) -> ShardId {
        self.shard.id()
    }

    /// The nodes that hold a replica of it, voters and learners.
    #[must_use]
    pub const fn replicas(&self) -> &BTreeSet<NodeId> {
        &self.replicas
    }

    /// Whether this placement is newer than `other`, a placement of the
    /// same shard: a later epoch, or the same epoch and a later membership.
    #[must_use]
    pub fn supersedes(&self, other: &Self) -> bool {
        self.order() > other.order()
    }

    const fn order(&self) -> (Epoch, u64) {
        (self.shard.epoch(), self.membership)
    }

    /// Writes the placement as `shard | membership u64 | count u32 | id
    /// u64 ...`, the shard as [`Shard::encode`] writes it.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a key or the replica set is too long for its
    /// prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.shard.encode(out)?;
        out.write_all(&self.membership.to_le_bytes())?;
        let count = u32::try_from(self.replicas.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for id in &self.replicas {
            out.write_all(&id.get().to_le_bytes())?;
        }
        Ok(())
    }

    /// Decodes what [`Placement::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole placement, or names a replica twice
    /// or out of order.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let shard = Shard::decode(&mut reader)?;
        let membership = reader.read()?;
        let count: u32 = reader.read()?;
        let mut replicas = BTreeSet::new();
        for _ in 0..count {
            let id = NodeId::new(reader.read()?);
            // Strictly ascending, so no id comes twice.
            if replicas.last().is_some_and(|last| *last >= id) {
                return Err(DecodeError::Invalid);
            }
            let _new: bool = replicas.insert(id);
        }
        reader.finish()?;
        Ok(Self::new(shard, replicas, membership))
    }
}

/// The shard, then `on` and its replicas: `s1 [, m) at e1 on n1 n2`.
impl fmt::Display for Placement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} on", self.shard)?;
        for id in &self.replicas {
            write!(f, " {id}")?;
        }
        Ok(())
    }
}

/// What the apps of a shard spent there, as its leader reports it: see
/// [`Spent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spending {
    namespace: NamespaceId,
    shard: ShardId,
    apps: Vec<(AppName, Spent)>,
}

impl Spending {
    /// What `apps` spent on `shard` of `namespace`, each named once.
    #[must_use]
    pub fn new(
        namespace: NamespaceId,
        shard: ShardId,
        apps: impl IntoIterator<Item = (AppName, Spent)>,
    ) -> Self {
        let mut apps: Vec<_> = apps.into_iter().collect();
        apps.sort_by(|(one, _), (other, _)| one.cmp(other));
        apps.dedup_by(|(one, _), (other, _)| one == other);
        Self {
            namespace,
            shard,
            apps,
        }
    }

    /// The namespace of the shard.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// What each app spent, by name.
    pub fn apps(&self) -> impl Iterator<Item = (&AppName, Spent)> {
        self.apps.iter().map(|(app, spent)| (app, *spent))
    }

    /// Writes `namespace u32 | shard u64 | count u32 | (name | fuel u64 |
    /// stored u64)*`, the names in order.
    ///
    /// # Errors
    ///
    /// When a name or the count is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.namespace.get().to_le_bytes());
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        let count = u32::try_from(self.apps.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (app, spent) in &self.apps {
            put_bytes(out, app.as_str().as_bytes())?;
            out.extend_from_slice(&spent.fuel().to_le_bytes());
            out.extend_from_slice(&spent.stored().to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Spending::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is cut short, a name is no app's, or the names are out
    /// of order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let namespace = NamespaceId::new(reader.read()?);
        let shard = ShardId::new(reader.read()?);
        let mut apps: Vec<(AppName, Spent)> = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let app: AppName = std::str::from_utf8(reader.bytes()?)
                .map_err(|_| DecodeError::Invalid)?
                .parse()
                .map_err(|_| DecodeError::Invalid)?;
            if apps.last().is_some_and(|(last, _)| *last >= app) {
                return Err(DecodeError::Invalid);
            }
            let spent = Spent::new(reader.read()?, reader.read()?);
            apps.push((app, spent));
        }
        Ok(Self {
            namespace,
            shard,
            apps,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::DecodeError;
    use oleaph_consensus::NodeId;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::{End, Span};
    use proptest::prelude::*;

    use super::{Placement, Spending};

    pub(crate) fn shards() -> impl Strategy<Value = Shard> {
        (
            any::<u32>(),
            any::<u64>(),
            any::<u64>(),
            proptest::collection::vec(any::<u8>(), 0..4),
        )
            .prop_map(|(namespace, id, epoch, start)| {
                let span = Span::new(start, End::Unbounded).unwrap();
                let namespace = NamespaceId::new(namespace);
                Shard::new(namespace, ShardId::new(id), span, Epoch::new(epoch))
            })
    }

    pub(crate) fn placements() -> impl Strategy<Value = Placement> {
        (
            shards(),
            proptest::collection::btree_set(any::<u64>(), 0..6),
            any::<u64>(),
        )
            .prop_map(|(shard, replicas, membership)| {
                let replicas = replicas.into_iter().map(NodeId::new).collect();
                Placement::new(shard, replicas, membership)
            })
    }

    fn placement(epoch: u64, membership: u64) -> Placement {
        let replicas = BTreeSet::from([NodeId::new(1), NodeId::new(2)]);
        let shard = Shard::new(
            NamespaceId::DEFAULT,
            ShardId::FIRST,
            Span::FULL,
            Epoch::new(epoch),
        );
        Placement::new(shard, replicas, membership)
    }

    #[test]
    fn later_epochs_then_later_memberships_supersede() {
        let base = placement(1, 5);
        assert!(placement(2, 0).supersedes(&base), "a later epoch");
        assert!(placement(1, 6).supersedes(&base), "a later membership");
        assert!(!base.supersedes(&base), "not itself");
        assert!(!placement(0, 9).supersedes(&base), "an earlier epoch");
        assert!(!placement(1, 4).supersedes(&base), "an earlier membership");
        assert_eq!(
            base.shard(),
            &Shard::new(
                NamespaceId::DEFAULT,
                ShardId::FIRST,
                Span::FULL,
                Epoch::new(1)
            ),
            "shard"
        );
        assert_eq!(base.replicas().len(), 2, "replicas");
        assert_eq!(base.id(), ShardId::FIRST, "id");
        assert_eq!(
            base.to_string(),
            "s1 [, ..) at e1 in ns0 on n1 n2",
            "display"
        );
    }

    #[test]
    fn replicas_out_of_order_or_twice_are_rejected() {
        let mut out = Vec::new();
        placement(1, 5).encode(&mut out).unwrap();
        let (head, ids) = out.split_at(out.len().checked_sub(16).unwrap());
        let (one, two) = ids.split_at(8);
        let swapped = [head, two, one].concat();
        assert_eq!(
            Placement::decode(&swapped),
            Err(DecodeError::Invalid),
            "out of order"
        );
        let twice = [head, one, one].concat();
        assert_eq!(
            Placement::decode(&twice),
            Err(DecodeError::Invalid),
            "twice"
        );
        let longer = [out.as_slice(), &[0]].concat();
        assert_eq!(
            Placement::decode(&longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    proptest! {
        #[test]
        fn placements_roundtrip(placement in placements()) {
            let mut out = Vec::new();
            placement.encode(&mut out).unwrap();
            prop_assert_eq!(Placement::decode(&out), Ok(placement));
            for cut in 0..out.len() {
                let (head, _) = out.split_at(cut);
                prop_assert!(Placement::decode(head).is_err(), "cut at {}", cut);
            }
        }
    }
    #[test]
    fn spending_names_each_app_once_in_order() {
        let spent = |fuel| oleaph_storage::Spent::new(fuel, 0);
        let named = |name: &str| name.parse::<oleaph_storage::AppName>().unwrap();
        let spending = Spending::new(
            NamespaceId::new(2),
            ShardId::new(3),
            [
                (named("shop"), spent(1)),
                (named("cart"), spent(2)),
                (named("shop"), spent(3)),
            ],
        );
        let once: Vec<_> = spending
            .apps()
            .map(|(app, used)| (app.as_str(), used.fuel()))
            .collect();
        assert_eq!(once, [("cart", 2), ("shop", 1)]);
        let mut out = Vec::new();
        spending.encode(&mut out).unwrap();
        assert_eq!(
            Spending::decode(&mut oleaph_codec::Reader::new(&out)),
            Ok(spending)
        );
        let entry = |name: &str| {
            [
                &u32::try_from(name.len()).unwrap().to_le_bytes()[..],
                name.as_bytes(),
                &[0; 16],
            ]
            .concat()
        };
        let listed = |apps: &[&str]| {
            let entries: Vec<u8> = apps.iter().flat_map(|app| entry(app)).collect();
            let count = u32::try_from(apps.len()).unwrap().to_le_bytes();
            [&[0; 12][..], &count, &entries].concat()
        };
        let read = |apps: &[&str]| Spending::decode(&mut oleaph_codec::Reader::new(&listed(apps)));
        assert!(read(&["cart", "shop"]).is_ok());
        assert_eq!(read(&["shop", "cart"]).err(), Some(DecodeError::Invalid));
        assert_eq!(read(&["shop", "shop"]).err(), Some(DecodeError::Invalid));
        assert_eq!(read(&["Shop"]).err(), Some(DecodeError::Invalid));
    }
}
