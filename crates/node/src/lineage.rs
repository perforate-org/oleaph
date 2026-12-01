//! Lineage: the shards that splits of this node's BFT replicas make.
//!
//! A replica hands each one on as the decided block that split it
//! applies. The node keeps it, as `<shard>.birth` beside the replicas'
//! journals, before it starts a replica of the new shard there, so that
//! it starts the replica again when it starts again: the shard it split
//! from holds none of its keys any more. A birth the node kept already
//! changes nothing, since every replay of the split hands it on again.
//!
//! The new shard's replica starts like the chartered shard it descends
//! from ([`Kin`]), and reaches the members of its first committee where
//! the replica it split from reaches them.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use oleaph_bft::Parted;
use oleaph_consensus::Replicated as _;
use oleaph_net::{Birth, Replicas, Taken};
use oleaph_raft::{NodeId, Peer};
use oleaph_shard::ShardId;

use crate::NodeError;
use crate::charter::Kin;

/// What starts the replicas of the shards splits make: the place their
/// journals are kept, and what each shard's replicas start like.
#[derive(Debug)]
pub struct Lineage {
    dir: PathBuf,
    kin: BTreeMap<ShardId, Kin>,
}

impl Lineage {
    /// The replicas' journals in `dir`, of the chartered shards `kin`
    /// names.
    #[must_use]
    pub const fn new(dir: PathBuf, kin: BTreeMap<ShardId, Kin>) -> Self {
        Self { dir, kin }
    }

    /// Starts a replica of the shard `birth` names among `replicas`,
    /// unless one runs already, once it kept the birth.
    ///
    /// # Errors
    ///
    /// When the node runs no replica of the shard it split from, or the
    /// birth cannot be kept, or the replica cannot start.
    pub fn bear(&mut self, birth: &Birth, replicas: &Replicas) -> Result<Taken, NodeError> {
        let shard = birth.parted().shard();
        if replicas.get(shard).is_some() {
            return Ok(Taken::Held);
        }
        let (from, parent) = (birth.from(), replicas.get(birth.from()));
        let (Some(kin), Some(parent)) = (self.kin.get(&from).cloned(), parent) else {
            return Err(NodeError::Orphan(shard, from));
        };
        keep(&self.dir, birth)?;
        let members = parent.members();
        let peers: BTreeMap<NodeId, Peer> = members
            .peers()
            .map(|(node, peer)| (node, peer.clone()))
            .collect();
        let journal = self.dir.join(shard.get().to_string());
        let replica = kin.start(birth, &journal, peers)?;
        drop(self.kin.insert(shard, kin));
        Ok(replicas.insert(shard, replica))
    }

    /// Starts a replica of each shard a birth kept in its place names,
    /// earliest first, so that each starts after the one it split from.
    ///
    /// # Errors
    ///
    /// As [`Lineage::bear`], or when a kept birth does not read.
    pub fn restart(&mut self, replicas: &Replicas) -> Result<(), NodeError> {
        for birth in kept(&self.dir)?.values() {
            let _taken = self.bear(birth, replicas)?;
        }
        Ok(())
    }
}

/// Where `shard`'s birth is kept in `dir`.
fn path(dir: &Path, shard: ShardId) -> PathBuf {
    dir.join(format!("{}.birth", shard.get()))
}

/// Keeps `birth` in `dir`, as `from u64 | parted`, unless it is kept
/// already; it is written whole or not at all.
fn keep(dir: &Path, birth: &Birth) -> io::Result<()> {
    let kept = path(dir, birth.parted().shard());
    if kept.exists() {
        return Ok(());
    }
    let mut bytes = birth.from().get().to_le_bytes().to_vec();
    birth.parted().encode(&mut bytes)?;
    fs::create_dir_all(dir)?;
    let partial = kept.with_extension("birth.partial");
    fs::write(&partial, bytes)?;
    fs::rename(partial, kept)
}

/// The births kept in `dir`, by the shard each names.
fn kept(dir: &Path) -> io::Result<BTreeMap<ShardId, Birth>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let mut births = BTreeMap::new();
    for entry in entries {
        let file = entry?.path();
        if file
            .extension()
            .is_some_and(|extension| extension == "birth")
        {
            let birth = read(&fs::read(&file)?)?;
            drop(births.insert(birth.parted().shard(), birth));
        }
    }
    Ok(births)
}

/// Reads what [`keep`] wrote.
fn read(bytes: &[u8]) -> io::Result<Birth> {
    let (from, parted) = bytes.split_first_chunk::<8>().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "a birth too short to name its shard",
        )
    })?;
    let from = ShardId::new(u64::from_le_bytes(*from));
    let parted =
        Parted::decode(parted).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    Ok(Birth::new(from, parted))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use oleaph_bft::{Parted, Terms};
    use oleaph_net::Birth;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardState};
    use oleaph_storage::{Command, End, KvState, Span, Version, WriteBatch};

    use std::collections::BTreeMap;

    use oleaph_net::Replicas;

    use super::{Lineage, keep, kept, path};
    use crate::NodeError;

    /// Shard `id`, from `m` on, split from shard 7, holding `value` at `m`.
    fn birth(id: u64, value: &str) -> Birth {
        let span = Span::new("m", End::Unbounded).unwrap();
        let shard = Shard::new(NamespaceId::DEFAULT, ShardId::new(id), span, Epoch::ZERO);
        let mut kv = KvState::default();
        let _applied = kv.apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("m", value)),
        );
        let parted = Parted::new(ShardState::new(shard, kv), Terms::first());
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
        assert_eq!(read.get(&ShardId::new(8)), Some(&first), "the first kept");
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
        fs::write(path(&bft, ShardId::new(10)), [1, 2, 3]).unwrap();
        assert!(kept(&bft).is_err(), "too short to name its shard");
        let mut torn = 7_u64.to_le_bytes().to_vec();
        torn.push(0);
        fs::write(path(&bft, ShardId::new(10)), torn).unwrap();
        assert!(kept(&bft).is_err(), "no shard after it");
    }
}
