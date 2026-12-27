//! Lineage: the shards that splits of this node's BFT replicas make, or that
//! their committees found beside them.
//!
//! A replica hands each one on as the decided block that split it
//! applies, and each one founded as the block does that follows the
//! directory which tells of it. The node keeps it, as `<shard>.birth` beside
//! the replicas' journals, before it starts a replica of the new shard there,
//! so that it starts the replica again when it starts again: the shard it
//! split from holds none of its keys any more. A birth the node kept already
//! changes nothing, since every replay of the block hands it on again.
//!
//! The new shard's replica starts like the chartered shard it descends
//! from ([`Kin`]), and reaches the members of its first committee where
//! the replica it split from reaches them.
//!
//! A replica that took the state of its shard past such a block, from the
//! others, hands on nothing: the node learns of the new shard from the
//! registry or the directory, and adopts it ([`Adoption`]), as `<shard>.adopted`.
//! Its replica starts blank, and takes the state at a checkpoint the new
//! shard's committee certified.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use oleaph_bft::{Listed, Parted, Terms, Vouchers};
use oleaph_charter::Keeps;
use oleaph_codec::Reader;
use oleaph_consensus::Replicated as _;
use oleaph_net::{Birth, Replicas, Taken};
use oleaph_raft::{NodeId, Peer};
use oleaph_shard::ShardId;

use crate::charter::{Committees, Kin};
use crate::{Net, NodeError};

/// What starts the replicas of the shards splits make, or that are founded:
/// the place their journals are kept, and what each shard's replicas start
/// like.
#[derive(Debug)]
pub struct Lineage {
    dir: PathBuf,
    chartered: BTreeSet<ShardId>,
    kin: BTreeMap<ShardId, Kin>,
}

impl Lineage {
    /// The replicas' journals in `dir`, of the chartered shards `kin`
    /// names.
    #[must_use]
    pub fn new(dir: PathBuf, kin: BTreeMap<ShardId, Kin>) -> Self {
        Self {
            dir,
            chartered: kin.keys().copied().collect(),
            kin,
        }
    }

    /// The shards it knows that many namespaces share, or that keep a
    /// directory of those, each with what it keeps.
    #[must_use]
    pub fn shared(&self) -> BTreeMap<ShardId, Keeps> {
        let keeps = self.kin.iter().map(|(shard, kin)| (*shard, kin.keeps()));
        keeps
            .filter(|(_, keeps)| matches!(keeps, Keeps::Shared(_) | Keeps::Directory(_)))
            .map(|(shard, keeps)| (shard, keeps.clone()))
            .collect()
    }

    /// How many of the shards it knows were founded beside others: those that
    /// namespaces share, which never split, and no charter names.
    #[must_use]
    pub fn founded(&self) -> usize {
        let founded = self.kin.iter().filter(|(shard, kin)| {
            !self.chartered.contains(shard) && matches!(kin.keeps(), Keeps::Shared(_))
        });
        founded.count()
    }

    /// Starts a replica of the shard `birth` names among `replicas`,
    /// unless one runs already, once it kept the birth.
    ///
    /// # Errors
    ///
    /// When the node runs no replica of the shard it came of, or the
    /// birth cannot be kept, or the replica cannot start.
    pub fn bear(&mut self, birth: &Birth, replicas: &Replicas) -> Result<Taken, NodeError> {
        let shard = birth.parted().shard();
        if replicas.get(shard).is_some() {
            return Ok(Taken::Held);
        }
        let (kin, peers) = self.kin(shard, birth.from(), replicas)?;
        keep(&self.dir, birth)?;
        let journal = self.dir.join(shard.get().to_string());
        let replica = kin.start(birth, &journal, peers)?;
        drop(self.kin.insert(shard, kin));
        Ok(replicas.insert(shard, replica)?)
    }

    /// Starts a blank replica of the shard `adoption` names among
    /// `replicas`, unless one runs already, once it kept the adoption.
    ///
    /// # Errors
    ///
    /// As [`Lineage::bear`].
    pub fn adopt(&mut self, adoption: &Adoption, replicas: &Replicas) -> Result<Taken, NodeError> {
        let shard = adoption.shard;
        if replicas.get(shard).is_some() {
            return Ok(Taken::Held);
        }
        let from = adoption.from;
        let (kin, peers) = self.kin(shard, from, replicas)?;
        Kept::Adopted(adoption.clone()).keep(&self.dir)?;
        let journal = self.dir.join(shard.get().to_string());
        let replica = kin.adopt(shard, &adoption.vouchers, &journal, peers)?;
        drop(self.kin.insert(shard, kin));
        Ok(replicas.insert(shard, replica)?)
    }

    /// What the replica of `shard`, which came of `from`, starts like,
    /// and where it reaches its first committee: where the node's replica
    /// of `from` reaches its own.
    fn kin(
        &self,
        shard: ShardId,
        from: ShardId,
        replicas: &Replicas,
    ) -> Result<(Kin, BTreeMap<NodeId, Peer>), NodeError> {
        let (Some(kin), Some(parent)) = (self.kin.get(&from).cloned(), replicas.get(from)) else {
            return Err(NodeError::Orphan(shard, from));
        };
        let members = parent.members();
        let peers = members
            .peers()
            .map(|(node, peer)| (node, peer.clone()))
            .collect();
        Ok((kin, peers))
    }

    /// Starts a replica of each shard a birth or an adoption kept in its
    /// place names, each after the one it came of.
    ///
    /// # Errors
    ///
    /// As [`Lineage::bear`], or when a kept birth or adoption does not
    /// read.
    pub fn restart(&mut self, replicas: &Replicas) -> Result<(), NodeError> {
        let mut left: Vec<_> = kept(&self.dir)?.into_values().collect();
        while !left.is_empty() {
            let next = next(&left, |shard| self.kin.contains_key(&shard));
            let _taken = match left.swap_remove(next) {
                Kept::Born(birth) => self.bear(&birth, replicas)?,
                Kept::Adopted(adoption) => self.adopt(&adoption, replicas)?,
            };
        }
        Ok(())
    }
}

/// Which of `left` to start first: one that came of a shard that `runs`. If
/// none did, any, which then does not start.
fn next(left: &[Kept], runs: impl Fn(ShardId) -> bool) -> usize {
    let ready = left.iter().position(|kept| runs(kept.from()));
    ready.unwrap_or(0)
}

/// The shards that splits of `shard` made, or that are founded beside it,
/// which this node, `node`, belongs to but runs no replica of: it took
/// `shard`'s state past the blocks that handed them on.
///
/// The registry or directory `shard` follows records them, and `shard`'s terms
/// believe the new shards' committees. The replica is among
/// `committees`, and the registry's members are asked through `net`. A shard that follows no registry, or whose
/// registry no member proves, has none.
pub async fn missed(
    net: Net<'_>,
    committees: &Committees,
    shard: ShardId,
    node: NodeId,
) -> Vec<Adoption> {
    let Some(replica) = committees.get(&shard) else {
        return Vec::new();
    };
    let terms = replica.terms();
    let takes = |listed: &Listed| replica.issue_of(listed).is_ok();
    let issue = crate::listed(net, committees, shard, takes)
        .await
        .and_then(|listed| replica.issue_of(&listed).ok())
        .unwrap_or_default();
    let held = |right: &ShardId| committees.contains_key(right);
    adoptions(shard, &issue, &terms, node, held)
}

/// What `node` adopts of `issue`, the shards that came of `from`: each it does
/// not hold already, and whose committee, as `terms` believe it, it
/// belongs to.
fn adoptions(
    from: ShardId,
    issue: &[ShardId],
    terms: &Terms,
    node: NodeId,
    held: impl Fn(&ShardId) -> bool,
) -> Vec<Adoption> {
    issue
        .iter()
        .filter(|shard| !held(shard))
        .filter_map(|shard| {
            let vouchers = terms.believes(*shard)?;
            let _member = vouchers.committee().key(node)?;
            Some(Adoption::new(from, *shard, vouchers.clone()))
        })
        .collect()
}

/// A shard a split made, or that was founded, which this node adopts: it
/// replicates the shard though its replica of the one it came of took the
/// state past the block that handed it on.
///
/// The replica starts blank, and takes the state at a checkpoint the
/// shard's committee certified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adoption {
    from: ShardId,
    shard: ShardId,
    vouchers: Vouchers,
}

impl Adoption {
    /// `shard`, which came of `from`, and whose first committee
    /// is `vouchers`', as the registry listed it to `from`.
    #[must_use]
    pub const fn new(from: ShardId, shard: ShardId, vouchers: Vouchers) -> Self {
        Self {
            from,
            shard,
            vouchers,
        }
    }

    /// The shard it adopts.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Has a node that keeps its replicas in `dir` keep it.
    #[cfg(test)]
    pub(crate) fn keep(self, dir: &Path) -> io::Result<()> {
        Kept::Adopted(self).keep(dir)
    }
}

/// A shard that came of another, as the node keeps it to start its replica again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kept {
    /// Handed on by the node's replica of the other: `<shard>.birth`,
    /// as `from u64 | parted`.
    Born(Box<Birth>),
    /// Learned of from the registry: `<shard>.adopted`, as
    /// `from u64 | shard u64 | vouchers`.
    Adopted(Adoption),
}

impl Kept {
    /// The file name's extension.
    const fn extension(&self) -> &'static str {
        match self {
            Self::Born(_) => BORN,
            Self::Adopted(_) => ADOPTED,
        }
    }

    /// The shard it came of.
    const fn from(&self) -> ShardId {
        match self {
            Self::Born(birth) => birth.from(),
            Self::Adopted(adoption) => adoption.from,
        }
    }

    /// The shard it names.
    const fn shard(&self) -> ShardId {
        match self {
            Self::Born(birth) => birth.parted().shard(),
            Self::Adopted(adoption) => adoption.shard,
        }
    }

    /// Keeps it in `dir`, unless it is kept already; it is written whole
    /// or not at all.
    fn keep(&self, dir: &Path) -> io::Result<()> {
        let kept = path(dir, self.shard(), self.extension());
        if kept.exists() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        match self {
            Self::Born(birth) => {
                bytes.extend(birth.from().get().to_le_bytes());
                birth.parted().encode(&mut bytes)?;
            }
            Self::Adopted(adoption) => {
                bytes.extend(adoption.from.get().to_le_bytes());
                bytes.extend(adoption.shard.get().to_le_bytes());
                adoption.vouchers.encode(&mut bytes)?;
            }
        }
        fs::create_dir_all(dir)?;
        let partial = kept.with_extension(format!("{}.partial", self.extension()));
        fs::write(&partial, bytes)?;
        fs::rename(partial, kept)
    }
}

/// What the shard `shard` started from, as a node that keeps its replicas in
/// `dir` keeps it.
///
/// That is who decides its first epoch, and what the split that made it handed
/// on, unless the node adopted the shard. None for a shard of a charter.
///
/// # Errors
///
/// When what the node keeps does not read.
pub fn origin(dir: &Path, shard: ShardId) -> io::Result<Option<(Vouchers, Option<Parted>)>> {
    let read = |extension| match fs::read(path(dir, shard, extension)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    if let Some(bytes) = read(BORN)? {
        let parted = born(&bytes)?.parted().clone();
        let vouchers = parted.vouchers().cloned();
        return Ok(vouchers.map(|vouchers| (vouchers, Some(parted))));
    }
    let Some(bytes) = read(ADOPTED)? else {
        return Ok(None);
    };
    Ok(Some((adopted(&bytes)?.vouchers, None)))
}

/// The extension of a kept birth.
const BORN: &str = "birth";

/// The extension of a kept adoption.
const ADOPTED: &str = "adopted";

/// Where the shard `shard` is kept in `dir`, as a file of `extension`.
fn path(dir: &Path, shard: ShardId, extension: &str) -> PathBuf {
    dir.join(format!("{}.{extension}", shard.get()))
}

/// Keeps `birth` in `dir`, as [`Kept::Born`].
fn keep(dir: &Path, birth: &Birth) -> io::Result<()> {
    Kept::Born(Box::new(birth.clone())).keep(dir)
}

/// The births and adoptions kept in `dir`, by the shard each names.
fn kept(dir: &Path) -> io::Result<BTreeMap<ShardId, Kept>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let mut all = BTreeMap::new();
    for entry in entries {
        let file = entry?.path();
        let extension = file.extension().and_then(|extension| extension.to_str());
        let kept = match extension {
            Some(BORN) => Kept::Born(Box::new(born(&fs::read(&file)?)?)),
            Some(ADOPTED) => Kept::Adopted(adopted(&fs::read(&file)?)?),
            Some(_) | None => continue,
        };
        drop(all.insert(kept.shard(), kept));
    }
    Ok(all)
}

/// The shard id the first eight of `bytes` name, and the rest.
fn shard(bytes: &[u8]) -> io::Result<(ShardId, &[u8])> {
    let (id, rest) = bytes
        .split_first_chunk::<8>()
        .ok_or_else(|| invalid("too short to name its shard"))?;
    Ok((ShardId::new(u64::from_le_bytes(*id)), rest))
}

/// Reads what [`Kept::Born`] keeps.
fn born(bytes: &[u8]) -> io::Result<Birth> {
    let (from, parted) = shard(bytes)?;
    let parted = Parted::decode(parted).map_err(invalid)?;
    Ok(Birth::new(from, parted))
}

/// Reads what [`Kept::Adopted`] keeps.
fn adopted(bytes: &[u8]) -> io::Result<Adoption> {
    let (from, rest) = shard(bytes)?;
    let (id, rest) = shard(rest)?;
    let mut reader = Reader::new(rest);
    let vouchers = Vouchers::decode(&mut reader).map_err(invalid)?;
    reader.finish().map_err(invalid)?;
    Ok(Adoption::new(from, id, vouchers))
}

/// A kept file that does not read, for `error`.
fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Sure as _;
    use std::fs;

    use oleaph_bft::{Parted, Terms};
    use oleaph_net::Birth;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardState};
    use oleaph_storage::{Command, End, KvState, Span, Version, WriteBatch};

    use std::collections::BTreeMap;

    use oleaph_net::Replicas;

    use oleaph_bft::{Committee, Domain, Setting, Vouchers};
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_raft::NodeId;

    use super::{
        ADOPTED, Adoption, BORN, Kept, Lineage, adoptions, keep, kept, next, origin, path,
    };
    use crate::NodeError;

    /// Shard `id`, from `m` on, split from shard 7, holding `value` at `m`.
    fn birth(id: u64, value: &str) -> Birth {
        let span = Span::new("m", End::Unbounded).unwrap();
        let shard = Shard::new(NamespaceId::DEFAULT, ShardId::new(id), span, Epoch::ZERO);
        let mut kv = KvState::default();
        let _applied = kv
            .apply(
                Version::new(1),
                Command::Kv(WriteBatch::new().put("m", value)),
            )
            .sure();
        let parted = Parted::new(ShardState::new(shard, kv).into_medium(), Terms::first());
        Birth::new(ShardId::new(7), parted)
    }

    #[test]
    fn a_birth_is_kept_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        assert!(kept(&bft).unwrap().is_empty(), "no place yet");
        let first = birth(8, "1");
        keep(&bft, &first).unwrap();
        keep(&bft, &birth(8, "2")).unwrap();
        keep(&bft, &birth(9, "3")).unwrap();
        fs::write(bft.join("8.journal"), b"not a birth").unwrap();
        let read = kept(&bft).unwrap();
        assert_eq!(
            read.keys().copied().collect::<Vec<_>>(),
            [ShardId::new(8), ShardId::new(9)],
            "every birth kept, and nothing else"
        );
        assert_eq!(
            read.get(&ShardId::new(8)),
            Some(&Kept::Born(Box::new(first))),
            "the first kept"
        );
        let file = dir.path().join("file");
        fs::write(&file, b"").unwrap();
        assert!(kept(&file).is_err(), "a place that is no directory");
        let mut lineage = Lineage::new(bft.clone(), BTreeMap::new());
        assert!(
            matches!(
                lineage.restart(&Replicas::default()),
                Err(NodeError::Orphan(shard, from)) if (shard, from) == (ShardId::new(8), ShardId::new(7))
            ),
            "a birth of a shard this node runs no replica of"
        );
        fs::write(path(&bft, ShardId::new(10), BORN), [1, 2, 3]).unwrap();
        assert!(kept(&bft).is_err(), "too short to name its shard");
        let mut torn = 7_u64.to_le_bytes().to_vec();
        torn.push(0);
        fs::write(path(&bft, ShardId::new(10), BORN), torn).unwrap();
        assert!(kept(&bft).is_err(), "no shard after it");
    }

    #[test]
    fn an_adoption_is_kept_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let adoption = Adoption::new(ShardId::new(7), ShardId::new(9), vouchers(1));
        assert_eq!(adoption.shard(), ShardId::new(9), "its shard");
        Kept::Adopted(adoption.clone()).keep(&bft).unwrap();
        keep(&bft, &birth(8, "1")).unwrap();
        let read = kept(&bft).unwrap();
        assert_eq!(
            read.get(&ShardId::new(9)),
            Some(&Kept::Adopted(adoption.clone())),
            "read back"
        );
        assert_eq!(read.len(), 2, "beside the birth");
        let started = origin(&bft, ShardId::new(9)).unwrap();
        assert_eq!(started, Some((vouchers(1), None)), "handed nothing on");
        assert_eq!(origin(&bft, ShardId::new(10)).unwrap(), None, "neither");
        fs::create_dir_all(path(&bft, ShardId::new(10), ADOPTED)).unwrap();
        assert!(origin(&bft, ShardId::new(10)).is_err(), "no file");
        fs::remove_dir(path(&bft, ShardId::new(10), ADOPTED)).unwrap();
        let mut lineage = Lineage::new(bft.clone(), BTreeMap::new());
        assert!(
            matches!(
                lineage.adopt(&adoption, &Replicas::default()),
                Err(NodeError::Orphan(shard, from)) if (shard, from) == (ShardId::new(9), ShardId::new(7))
            ),
            "an adoption of a shard split from one this node runs no replica of"
        );
        let kept_at = path(&bft, ShardId::new(9), ADOPTED);
        let mut longer = fs::read(&kept_at).unwrap();
        longer.push(0);
        fs::write(&kept_at, &longer).unwrap();
        assert!(kept(&bft).is_err(), "more than an adoption");
        fs::write(&kept_at, 7_u64.to_le_bytes()).unwrap();
        assert!(kept(&bft).is_err(), "no shard of its own");
    }

    /// Who vouches for a shard of node `node`'s alone.
    fn vouchers(node: u64) -> Vouchers {
        let seed = u8::try_from(node).unwrap();
        let key = NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Enrolment);
        let committee = Committee::new(BTreeMap::from([(NodeId::new(node), key)])).unwrap();
        Vouchers::new(oleaph_bft::Epoch::FIRST, committee, Domain::new([seed; 32]))
    }

    #[test]
    fn a_shard_starts_again_after_the_one_it_came_of() {
        let of = |from, shard| {
            let adoption = Adoption::new(ShardId::new(from), ShardId::new(shard), vouchers(1));
            Kept::Adopted(adoption)
        };
        let left = [of(9, 8), of(7, 9), of(6, 10)];
        let runs = |running: &'static [u64]| move |shard: ShardId| running.contains(&shard.get());
        assert_eq!(next(&left, runs(&[7])), 1);
        assert_eq!(next(&left, runs(&[7, 9])), 0);
        assert_eq!(next(&left, runs(&[6])), 2);
        assert_eq!(next(&left, runs(&[])), 0, "none that starts");
    }

    #[test]
    fn a_node_adopts_the_new_shards_of_its_committees_it_holds_no_replica_of() {
        let issue = [8, 9, 10, 11].map(ShardId::new);
        // s8 is held, s9 is node 2's, s10 is unlisted, s11 is to adopt.
        let terms = Terms::first()
            .with(Setting::Peer(
                ShardId::new(8),
                NamespaceId::DEFAULT,
                vouchers(1),
            ))
            .with(Setting::Peer(
                ShardId::new(9),
                NamespaceId::DEFAULT,
                vouchers(2),
            ))
            .with(Setting::Peer(
                ShardId::new(11),
                NamespaceId::DEFAULT,
                vouchers(1),
            ));
        let held = |shard: &ShardId| *shard == ShardId::new(8);
        let from = ShardId::new(7);
        assert_eq!(
            adoptions(from, &issue, &terms, NodeId::new(1), held),
            [Adoption::new(from, ShardId::new(11), vouchers(1))]
        );
    }
}
