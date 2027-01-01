//! Backups: the state of every shard a node holds, written out of the
//! node, and planted again as the first state of a new cluster.
//!
//! ```text
//! <backup>/<id>    oleaph_codec::Format "OLBK", version 1, around
//!                  applied u64: the index of the last entry the replica
//!                  applied, the course its shard was on
//!                  (oleaph_release::Course), then the state in its
//!                  chunks, as in crate::snapshot::codec
//! <backup>/release/<release>    the release that wrote it, see
//!                               oleaph_release
//! ```
//!
//! A backup is written to a temporary directory beside its target and
//! renamed into place once every file is synced, so a backup that exists
//! is whole.
//!
//! - **What it holds.** Each shard's state as the node's replica applied
//!   it: its keys with the versions they keep, its graph, the transactions
//!   across shards it holds prepared, and the decisions it remembers. No
//!   log and no membership: the cluster it is restored into has its own.
//! - **Where the new cluster starts.** A planted shard's log starts after
//!   every entry of the old shard's, so the placement its new leader
//!   reports to the meta shard is newer than any the old cluster's meta
//!   shard recorded, and replaces it.
//! - **Transactions across shards.** Each shard is backed up as of its own
//!   last entry, so a transaction that committed between two shards'
//!   moments may be committed in one and only prepared in the other.
//!   [`Backup::plant`] settles that: a transaction one shard holds
//!   prepared is decided as any shard of the backup remembers deciding it.
//!   A shard forgets a decision only well after the transaction's
//!   deadline (see `Collect`), so this holds for every backup taken in
//!   less time than that.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use oleaph_cft::{Index, Members};
use oleaph_codec::{DecodeError, Format};
use oleaph_release as release;
use oleaph_release::{Course, Release};
use oleaph_shard::{Applied, Shard, ShardId, ShardState, settle};
use oleaph_storage::{Command, Outcome, Sure as _, Version, WriteBatch};
use oleaph_vault::Directory;
use oleaph_wal::sync_dir;
use tempfile::TempDir;

use crate::config::Config;
use crate::error::{Error, Result, SnapshotDamage};
use crate::layout::Layout;
use crate::network::Transport;
use crate::replica::cft::Replica;
use crate::replica::cft::machine::Held as Seed;
use crate::replica::cft::store::Store;
use crate::snapshot::codec::{cut, put_state, state};
use crate::types::{NodeId, Peer};

pub(crate) mod archive;
pub(crate) mod rewind;

const FORMAT: Format = Format::new(*b"OLBK", 1);
const TEMP_PREFIX: &str = ".backup-";

/// The states of the shards one node held, each as of the last entry its
/// replica applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Backup {
    shards: BTreeMap<ShardId, Held>,
}

/// One shard of a backup: its state, and the index of the last entry its
/// replica applied, which the state's version may be below.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    state: ShardState,
    applied: u64,
    course: Course,
}

/// A backup not yet where it goes: dropped, it is gone.
#[derive(Debug)]
pub struct Writing {
    temp: TempDir,
    to: PathBuf,
}

impl Writing {
    /// The directory it is written to until it is finished. No file put
    /// there may have a number for a name: those are the shards.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.temp.path()
    }

    /// Puts the backup, with all that lies beside its shards, where it goes.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when it cannot be moved there.
    pub fn finish(self) -> Result<()> {
        let Self { temp, to } = self;
        sync_dir(temp.path())?;
        fs::rename(temp.path(), &to)?;
        // Moved, so there is nothing left to remove.
        let _moved = temp.keep();
        if let Some(parent) = to.parent() {
            sync_dir(parent)?;
        }
        Ok(())
    }
}

impl Held {
    /// The state of `replica`'s shard as it last applied it.
    fn of<C: Config>(replica: &Replica<C>) -> Result<Self> {
        let state = replica.copied()?;
        // Applied after the state was read, so at least as far.
        let applied = replica.status().applied().unwrap_or_default();
        let course = replica.course();
        Ok(Self {
            state,
            applied,
            course,
        })
    }

    /// As the file of a shard in a backup.
    fn framed(&self) -> io::Result<Vec<u8>> {
        FORMAT.write(Vec::new(), |out| {
            let mut head = self.applied.to_le_bytes().to_vec();
            self.course.encode(&mut head);
            out.write_all(&head)?;
            put_state(out, cut(&self.state)).map(drop)
        })
    }

    /// Where the shard's new log starts: after every entry of the old one,
    /// and after every version.
    fn last(&self) -> Index {
        Index::new(self.applied.max(self.state.kv().version().get()))
    }
}

impl Backup {
    /// A backup of `shards`, each a state with the index of the last
    /// entry its replica applied, on the course a new cluster begins on.
    #[must_use]
    pub fn new(shards: impl IntoIterator<Item = (ShardState, u64)>) -> Self {
        Self {
            shards: shards
                .into_iter()
                .map(|(state, applied)| {
                    let course = Course::first(Release::OURS);
                    let held = Held {
                        state,
                        applied,
                        course,
                    };
                    (held.state.shard().id(), held)
                })
                .collect(),
        }
    }

    /// A backup of every shard `store` holds a state of, each as its
    /// replica last applied it.
    ///
    /// # Errors
    ///
    /// [`Error::Medium`] when a replica's state cannot be read.
    pub fn of<C: Config, T: Transport>(store: &Store<C, T>) -> Result<Self> {
        let shards = store
            .replicas()
            .into_iter()
            .filter(|replica| replica.is_initialized())
            .map(|replica| Ok((replica.shard_id(), Held::of(&replica)?)))
            .collect::<Result<_>>()?;
        Ok(Self { shards })
    }

    /// The shard of `replica` as it last applied it, for a node that holds
    /// none of it to add to a backup of its own ([`Backup::add`]).
    ///
    /// # Errors
    ///
    /// [`Error::Medium`] when the replica's state cannot be read, and
    /// [`Error::Io`] when it does not encode.
    pub fn copy<C: Config>(replica: &Replica<C>) -> Result<Vec<u8>> {
        Ok(Held::of(replica)?.framed()?)
    }

    /// Adds the shard that another node copied ([`Backup::copy`]), in the
    /// place of what it held of it.
    ///
    /// # Errors
    ///
    /// When `copy` is damaged.
    pub fn add(&mut self, copy: &[u8]) -> Result<(), DecodeError> {
        let held = decode(copy)?;
        drop(self.shards.insert(held.state.shard().id(), held));
        Ok(())
    }

    /// Every shard's state, by id.
    pub fn shards(&self) -> impl Iterator<Item = &ShardState> {
        self.shards.values().map(|held| &held.state)
    }

    /// Every shard, with the index its new log starts after and the course it
    /// is on, by id.
    pub fn planting(&self) -> impl Iterator<Item = (&Shard, u64, Course)> {
        self.shards
            .values()
            .map(|held| (held.state.shard(), held.last().get(), held.course))
    }

    /// Leaves `shard` out.
    pub fn leave_out(&mut self, shard: ShardId) {
        drop(self.shards.remove(&shard));
    }

    /// Applies `batch` to the state of `shard`, after the transactions that
    /// were under way are settled.
    ///
    /// # Errors
    ///
    /// [`Error::NoReplica`] when the backup does not hold the shard,
    /// [`Error::Misrouted`] when it holds a key of the batch no more, and
    /// [`Error::Locked`] when a transaction no shard decided holds one.
    pub fn amend(&mut self, shard: ShardId, batch: WriteBatch) -> Result<()> {
        self.settle();
        let held = self
            .shards
            .get_mut(&shard)
            .ok_or(Error::NoReplica { shard })?;
        let state = &mut held.state;
        match state
            .apply_noting(
                following(state),
                state.kv().now(),
                Command::Kv(batch),
                |_| {},
            )
            .sure()
        {
            Applied::Data(Outcome::Committed(_)) => Ok(()),
            Applied::Misrouted(now) => Err(Error::Misrouted {
                shard: Box::new(now),
            }),
            Applied::Data(_) | Applied::Split(_) | Applied::Locked | _ => Err(Error::Locked),
        }
    }

    /// Whether the node directory `root` holds a shard, or a seed of one,
    /// so that nothing can be planted there.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when it cannot be read.
    pub fn is_planted(root: &Path) -> Result<bool> {
        Ok(!Layout::open(root)?.is_empty()?)
    }

    /// Writes the backup to the directory `to`, which must not exist yet.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when `to` exists, or a file cannot be written.
    pub fn write(&self, to: &Path) -> Result<()> {
        self.writing(to)?.finish()
    }

    /// Begins to write the backup to the directory `to`, which must not
    /// exist yet: its shards are written, and more can go beside them until
    /// [`Writing::finish`] has it there.
    ///
    /// # Errors
    ///
    /// As [`Backup::write`].
    pub fn writing(&self, to: &Path) -> Result<Writing> {
        if to.exists() {
            return Err(
                io::Error::new(io::ErrorKind::AlreadyExists, to.display().to_string()).into(),
            );
        }
        // Absolute, so that even a bare name has a parent to write beside.
        let to = std::path::absolute(to)?;
        let parent = to.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a backup needs a parent directory",
            )
        })?;
        let temp = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempdir_in(parent)?;
        release::claim(&files(temp.path()), || Ok(false))?;
        for (id, held) in &self.shards {
            let mut file = fs::File::create(temp.path().join(id.get().to_string()))?;
            file.write_all(&held.framed()?)?;
            file.sync_all()?;
        }
        Ok(Writing { temp, to })
    }

    /// Reads the backup in `from`. Entries that name no shard are left
    /// alone.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when `from` cannot be read, and [`Error::Snapshot`]
    /// when a shard's file is damaged or holds another shard, and
    /// [`Error::Release`] when another release wrote it.
    pub fn read(from: &Path) -> Result<Self> {
        release::check(&files(from))?;
        let mut shards = BTreeMap::new();
        for entry in fs::read_dir(from)? {
            let path = entry?.path();
            let Some(id) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse().ok())
                .map(ShardId::new)
            else {
                continue;
            };
            let damaged = |damage| Error::Snapshot {
                path: path.clone(),
                damage,
            };
            let held = decode(&fs::read(&path)?)
                .map_err(|error| damaged(SnapshotDamage::Format(error)))?;
            if held.state.shard().id() != id {
                return Err(damaged(SnapshotDamage::MetaMismatch));
            }
            drop(shards.insert(id, held));
        }
        Ok(Self { shards })
    }

    /// Plants the backup in the empty node directory `root` as the first
    /// state of every shard, with `node`, reached as `peer`, as each
    /// shard's only voter. Opening a store in `root` then opens a replica
    /// of every shard, which elects itself; other nodes join the shards as
    /// learners. Transactions across shards are settled first, as the
    /// module says.
    ///
    /// # Errors
    ///
    /// [`Error::Initialized`] when `root` holds a shard or a seed already,
    /// and [`Error::Io`] when a seed cannot be written.
    pub fn plant(mut self, root: &Path, node: NodeId, peer: Peer) -> Result<()> {
        let layout = Layout::open(root)?;
        if !layout.is_empty()? {
            return Err(Error::Initialized);
        }
        self.settle();
        let members = Members::new(BTreeSet::from([node]), BTreeSet::new());
        let peers = BTreeMap::from([(node, peer)]);
        for (id, held) in &self.shards {
            let seed = Seed::founding(held.course, held.last(), members.clone(), peers.clone());
            layout.sow_state(*id, &seed, &held.state)?;
        }
        Ok(())
    }

    /// Decides every transaction a shard holds prepared that some shard
    /// remembers deciding, as that shard decided it, each decision at the
    /// version after the shard's last.
    fn settle(&mut self) {
        let states = self.shards.values_mut().map(|held| &mut held.state);
        settle(&mut states.collect::<Vec<_>>()).sure();
    }
}

/// The files in the directory of a backup.
fn files(dir: &Path) -> Directory {
    Directory::new(dir.to_owned())
}

/// The version after the last `state` holds.
const fn following(state: &ShardState) -> Version {
    Version::new(state.kv().version().get().saturating_add(1))
}

fn decode(framed: &[u8]) -> Result<Held, DecodeError> {
    let mut reader = FORMAT.read(framed)?;
    let applied = reader.read()?;
    let course = Course::decode(&mut reader)?;
    Release::OURS.follow(course)?;
    let state = state(&mut reader)?;
    reader.finish()?;
    Ok(Held {
        state,
        applied,
        course,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use oleaph_cft::{Index, Members};
    use oleaph_release::{Course, Release};
    use oleaph_shard::{Epoch, ShardId, ShardState, Split};
    use oleaph_storage::Sure as _;
    use oleaph_storage::{
        Command, Deadline, Decide, Decided, Decision, Draft, Prepare, Primary, SpaceId, TxnId,
        Version, WriteBatch,
    };

    use super::Backup;
    use crate::error::{Error, SnapshotDamage};
    use crate::layout::Layout;
    use crate::replica::cft::machine::Held as Founding;
    use crate::types::NodeId;
    use crate::types::testing::peer;

    /// `a` of the default space, as a primary.
    fn primary() -> Primary {
        Primary::new(SpaceId::DEFAULT, "a")
    }

    /// The first shard split at `m`: `a` on the left, `z` on the right.
    fn halves() -> (ShardState, ShardState) {
        let mut left = ShardState::default();
        let batch = WriteBatch::new().put("a", "1").put("z", "2");
        let _applied = left.apply(Version::new(1), Command::Kv(batch));
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_, right) = left
            .split(&split, oleaph_storage::Memory::default())
            .sure()
            .unwrap();
        (left, right)
    }

    /// Prepares the transaction `id`, whose primary is `a`, writing `key`.
    fn prepare(state: &mut ShardState, id: u128, key: &str) {
        let version = state.kv().version();
        let mut draft = Draft::new(version);
        draft.put(key, "t");
        let part = draft.into_part(SpaceId::DEFAULT);
        let prepare =
            Prepare::alone(TxnId::new(id), primary(), Deadline::from_millis(100), part).unwrap();
        let next = Version::new(version.get().checked_add(1).unwrap());
        let _applied = state.apply(next, Command::Prepare(prepare));
    }

    fn decide(state: &mut ShardState, id: u128, decision: Decision) {
        let decide = Decide::new(
            TxnId::new(id),
            primary(),
            Deadline::from_millis(100),
            decision,
        );
        let moment = match decision {
            Decision::Committed(at) => at,
            Decision::Commit(_) | Decision::Abort | _ => state.kv().now(),
        };
        let next = super::following(state);
        let _applied = state.apply_noting(next, moment, Command::Decide(decide), |_| {});
    }

    #[test]
    fn a_backup_reads_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let (left, right) = halves();
        let backup = Backup::new([(left.clone(), 1), (right.clone(), 1)]);
        let to = dir.path().join("backup");
        backup.write(&to).unwrap();
        assert!(matches!(backup.write(&to), Err(Error::Io(_))), "not twice");
        fs::write(to.join("notes"), "left alone").unwrap();
        let read = Backup::read(&to).unwrap();
        assert_eq!(read, backup, "roundtrip");
        let shards: Vec<&ShardState> = read.shards().collect();
        assert_eq!(shards, [&left, &right], "by id");
        let leftover = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftover, 1, "no temporary directory is left");
    }

    //= docs/install.md#which-versions-go-together
    //# A node refuses a directory, a backup or an archive that another version
    //# wrote, unless the two go together in this way.
    #[test]
    fn a_backup_of_another_release_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("backup");
        Backup::new([(halves().0, 1)]).write(&to).unwrap();
        let release = to.join("release");
        let own = release.join(oleaph_release::RELEASE);
        fs::rename(&own, release.join("7.7.0")).unwrap();
        let read = Backup::read(&to);
        assert!(matches!(read, Err(Error::Release(_))), "{read:?}");
    }

    #[test]
    fn a_damaged_or_misfiled_shard_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (left, _) = halves();
        let to = dir.path().join("backup");
        Backup::new([(left, 1)]).write(&to).unwrap();
        let file = to.join("1");
        let bytes = fs::read(&file).unwrap();
        fs::rename(&file, to.join("7")).unwrap();
        assert!(
            matches!(
                Backup::read(&to),
                Err(Error::Snapshot {
                    damage: SnapshotDamage::MetaMismatch,
                    ..
                })
            ),
            "misfiled"
        );
        let (head, _) = bytes.split_at(bytes.len() - 1);
        fs::write(to.join("7"), head).unwrap();
        assert!(
            matches!(
                Backup::read(&to),
                Err(Error::Snapshot {
                    damage: SnapshotDamage::Format(_),
                    ..
                })
            ),
            "damaged"
        );
    }

    #[test]
    fn planting_settles_transactions_a_shard_decided() {
        let (mut left, mut right) = halves();
        // 1 committed on the left, the primary, but only prepared on the
        // right; 2 aborted on the right only; 3 prepared on both.
        prepare(&mut left, 1, "b");
        prepare(&mut right, 1, "y");
        // Far past the right's clock.
        let late = Deadline::from_millis(1_000_000);
        decide(&mut left, 1, Decision::Committed(late));
        prepare(&mut left, 2, "c");
        prepare(&mut right, 2, "x");
        decide(&mut right, 2, Decision::Abort);
        prepare(&mut left, 3, "d");
        prepare(&mut right, 3, "w");
        let mut backup = Backup::new([(left, 9), (right, 9)]);
        backup.settle();
        let [settled_left, settled_right] = backup.shards().collect::<Vec<_>>()[..] else {
            panic!("two shards");
        };
        assert_eq!(
            settled_right.kv().get(b"y").sure().as_deref(),
            Some(b"t".as_slice()),
            "committed"
        );
        assert!(
            matches!(
                settled_right.kv().decided(TxnId::new(1)),
                Some(Decided::Committed(at)) if at.moment() == late
            ),
            "and remembered, at the same moment"
        );
        assert_eq!(settled_left.kv().get(b"c").sure(), None, "aborted");
        assert_eq!(
            settled_left.kv().decided(TxnId::new(2)),
            Some(Decided::Aborted),
            "too"
        );
        let pending: Vec<TxnId> = settled_left.kv().pending().map(Prepare::id).collect();
        assert_eq!(pending, [TxnId::new(3)], "undecided stays prepared");
        assert_eq!(settled_right.kv().pending().count(), 1, "on both");
    }

    #[test]
    fn a_shard_of_a_backup_is_amended_and_left_out() {
        let (mut left, right) = halves();
        prepare(&mut left, 1, "b");
        let mut backup = Backup::new([(left, 9), (right, 1)]);
        let put = |key: &str| WriteBatch::new().put(key, "3");
        backup.amend(ShardId::FIRST, put("c")).unwrap();
        let kept = backup.shards().next().unwrap();
        assert_eq!(kept.kv().get(b"c").sure().as_deref(), Some(b"3".as_slice()));
        assert!(matches!(
            backup.amend(ShardId::FIRST, put("b")),
            Err(Error::Locked)
        ));
        assert!(matches!(
            backup.amend(ShardId::FIRST, put("z")),
            Err(Error::Misrouted { shard }) if shard.id() == ShardId::FIRST
        ));
        let planting = |held: &Backup| -> Vec<(ShardId, u64)> {
            held.planting()
                .map(|(shard, last, _)| (shard.id(), last))
                .collect()
        };
        assert_eq!(
            planting(&backup),
            [(ShardId::FIRST, 9), (ShardId::new(2), 1)]
        );
        backup.leave_out(ShardId::FIRST);
        assert_eq!(planting(&backup), [(ShardId::new(2), 1)]);
        assert!(matches!(
            backup.amend(ShardId::FIRST, put("c")),
            Err(Error::NoReplica {
                shard: ShardId::FIRST
            })
        ));
    }

    #[test]
    fn a_backup_is_planted_only_in_an_empty_node() {
        let root = tempfile::tempdir().unwrap();
        assert!(!Backup::is_planted(root.path()).unwrap(), "empty");
        let (left, right) = halves();
        let shard = right.shard().clone();
        // The replica applied past the version: a membership change, say.
        let backup = Backup::new([(left, 1), (right, 4)]);
        backup
            .clone()
            .plant(root.path(), NodeId::new(5), peer(5))
            .unwrap();
        assert!(Backup::is_planted(root.path()).unwrap(), "planted");
        let layout = Layout::open(root.path()).unwrap();
        let seeds = layout.seeds().unwrap();
        assert_eq!(seeds.len(), 2, "a seed a shard");
        let only = |last| {
            Founding::founding(
                Course::first(Release::OURS),
                Index::new(last),
                Members::new([NodeId::new(5)].into(), BTreeSet::new()),
                [(NodeId::new(5), peer(5))].into(),
            )
        };
        let (meta, state) = layout
            .seed_snapshot(seeds[1].0)
            .unwrap()
            .decode::<Founding>(Release::OURS)
            .unwrap();
        assert_eq!(state.shard(), &shard, "the shard");
        assert_eq!(meta, only(4), "after the old log, with the node alone");
        let (first, _) = layout
            .seed_snapshot(seeds[0].0)
            .unwrap()
            .decode::<Founding>(Release::OURS)
            .unwrap();
        assert_eq!(first, only(1), "after the version");
        assert!(
            matches!(
                backup.plant(root.path(), NodeId::new(5), peer(5)),
                Err(Error::Initialized)
            ),
            "not over seeds"
        );
    }
}
