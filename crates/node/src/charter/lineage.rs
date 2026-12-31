//! Lineage: the shards that splits of this node's BFT replicas make, or that
//! their committees found beside them.
//!
//! A replica hands each one on as the decided block that split it
//! applies, and each one founded as the block does that follows the
//! directory which tells of it. The node starts a replica of the new shard at
//! once, and keeps the birth behind, as `<shard>.birth` beside
//! the replicas' journals, with its keys in the directory `<shard>.keys`
//! ([`Nursery`]), so that it starts the replica again when it starts again:
//! the shard it split from holds none of its keys any more. A birth the node
//! kept already changes nothing, since every replay of the block hands it on
//! again.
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
//!
//! A shard that was founded goes again once its directory removed it
//! ([`Removed`]).
//!
//! A replica that does not start, or stops because the disk failed, starts
//! again in a while ([`Lineage::attend`]), and the node goes on with the
//! others until then.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::SystemTime;

use oleaph_bft::{Listed, Parted, Terms, Vouchers};
use oleaph_charter::Keeps;
use oleaph_codec::Reader;
use oleaph_consensus::Replicated as _;
use oleaph_logs::Level;
use oleaph_net::{BftReplica, Birth, Replicas, Taken, Tokio};
use oleaph_raft::rt::Instant as _;
use oleaph_raft::{NodeId, Notice, Ward};
use oleaph_shard::ShardId;
use oleaph_wal::{disk, loss};

use crate::charter::votes::Votes;
use crate::charter::{Committees, Kin, Seat};
use crate::{Net, NodeError};

use self::at_once::at_once;
pub use self::nursery::{Born, Cradles, Nursery};
pub use self::removed::Removed;

mod at_once;
mod nursery;
mod removed;

/// A moment of the node's clock.
type Moment = oleaph_raft::Moment<Tokio>;

/// What starts the node's BFT replicas.
///
/// They are of the shards that charters name, that splits make and that are
/// founded. It has the place their journals and the keys they vote with
/// are kept, and what each shard's replicas start like.
#[derive(Debug)]
pub struct Lineage {
    cradles: Cradles,
    votes: Votes,
    /// The shards that charters name.
    seats: BTreeMap<ShardId, Seat>,
    kin: BTreeMap<ShardId, Kin>,
    /// Which shard each came of that no charter names.
    came: BTreeMap<ShardId, ShardId>,
    /// The shards the node deleted, or is about to: it starts none of them.
    gone: BTreeSet<ShardId>,
    /// The replicas of those that may still run.
    leaving: BTreeMap<ShardId, Weak<BftReplica>>,
    /// The replicas that do not run as they should.
    ward: Ward<Moment>,
    /// Those of them that stopped, and may be there still.
    stopped: BTreeMap<ShardId, Weak<BftReplica>>,
    /// What the operator is to be told.
    untold: Vec<Told>,
}

/// Something to tell the operator, and how much it matters.
pub type Told = (Level, String);

impl Lineage {
    /// The replicas' journals beside `cradles`, and the keys they vote with in
    /// `votes`, of the shards that `seats` name.
    #[must_use]
    pub fn new(cradles: Cradles, votes: Votes, seats: impl IntoIterator<Item = Seat>) -> Self {
        let seats = seats.into_iter().map(|seat| (seat.shard(), seat));
        let seats: BTreeMap<_, _> = seats.collect();
        let kin = seats
            .iter()
            .map(|(shard, seat)| (*shard, seat.kin().clone()));
        Self {
            cradles,
            votes,
            kin: kin.collect(),
            seats,
            came: BTreeMap::new(),
            gone: BTreeSet::new(),
            leaving: BTreeMap::new(),
            ward: Ward::default(),
            stopped: BTreeMap::new(),
            untold: Vec::new(),
        }
    }

    /// Where what starts them is, and which of it is yet to be.
    #[must_use]
    pub const fn cradles(&self) -> &Cradles {
        &self.cradles
    }

    /// The shards it knows that many spaces share, or that keep a
    /// directory of those, each with what it keeps.
    #[must_use]
    pub fn shared(&self) -> BTreeMap<ShardId, Keeps> {
        let keeps = self.kin.iter().map(|(shard, kin)| (*shard, kin.keeps()));
        keeps
            .filter(|(_, keeps)| matches!(keeps, Keeps::Shared(_) | Keeps::Directory(_)))
            .map(|(shard, keeps)| (shard, keeps.clone()))
            .collect()
    }

    /// The shards it knows that were founded beside others, each with that one:
    /// those that spaces share, which never split, and no charter names.
    #[must_use]
    pub fn founded(&self) -> BTreeMap<ShardId, ShardId> {
        let is_shared = |shard| {
            let kin: Option<&Kin> = self.kin.get(shard);
            kin.is_some_and(|kin| matches!(kin.keeps(), Keeps::Shared(_)))
        };
        let founded = self.came.iter().filter(|(shard, _)| is_shared(shard));
        founded.map(|(shard, from)| (*shard, *from)).collect()
    }

    /// Whether the node deleted `shard`, or is about to.
    #[must_use]
    pub fn is_gone(&self, shard: ShardId) -> bool {
        self.gone.contains(&shard)
    }

    /// Takes the replica of `shard`, which was founded and its directory
    /// removed, from `replicas`, once it noted for good that it did so `now`.
    /// What the shard left goes with [`Lineage::clear`].
    ///
    /// One that another was founded beside stays until that one is gone, which
    /// would not start again without it.
    ///
    /// # Errors
    ///
    /// When it cannot be noted: the replica goes on then.
    pub fn remove(
        &mut self,
        shard: ShardId,
        replicas: &Replicas,
        now: SystemTime,
    ) -> Result<(), NodeError> {
        let (Some(replica), Some(_from)) = (replicas.get(shard), self.came.get(&shard)) else {
            return Ok(());
        };
        if self.came.values().any(|from| *from == shard) {
            return Ok(());
        }
        Removed::new(shard, replica.founded(), now).note(self.dir())?;
        drop(replica);
        let _new = self.gone.insert(shard);
        let leaving = replicas.remove(shard).map(|left| (shard, left));
        self.leaving.extend(leaving);
        drop((self.kin.remove(&shard), self.came.remove(&shard)));
        self.ward.forget(shard);
        Ok(())
    }

    /// Deletes what the shards left whose replicas are gone by now. The
    /// rest is for a later call.
    ///
    /// # Errors
    ///
    /// When some of it cannot be deleted, which is tried again.
    pub fn clear(&mut self) -> Result<(), NodeError> {
        let ended = self.leaving.iter().filter(|(_, one)| has_ended(one));
        let ended: Vec<_> = ended.map(|(shard, _)| *shard).collect();
        for shard in ended {
            self.delete(shard)?;
            drop(self.leaving.remove(&shard));
        }
        Ok(())
    }

    /// Deletes the journal of `shard`, the keys the node voted with there, and
    /// what it started from.
    fn delete(&self, shard: ShardId) -> io::Result<()> {
        let there = |deleted: io::Result<()>| match deleted {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            Ok(()) | Err(_) => Ok(()),
        };
        there(fs::remove_dir_all(self.dir().join(shard.get().to_string())))?;
        there(self.votes.forget(shard))?;
        for extension in [BORN, ADOPTED] {
            there(fs::remove_file(path(self.dir(), shard, extension)))?;
        }
        there(fs::remove_dir_all(path(self.dir(), shard, KEYS)))
    }

    /// Starts a replica of the shard `birth` names among `replicas`,
    /// unless the node has one already, or deleted it. The birth may be kept
    /// yet or not ([`Nursery`]).
    ///
    /// One that does not start is started again in a while
    /// ([`Lineage::attend`]).
    ///
    /// # Errors
    ///
    /// When the node has no replica of the shard it came of.
    pub fn bear(&mut self, birth: &Birth, replicas: &Replicas) -> Result<Taken, NodeError> {
        let shard = birth.parted().shard();
        if self.has(shard, replicas) {
            return Ok(Taken::Held);
        }
        self.descends(shard, birth.from())?;
        let kept = Kept::Born(Box::new(birth.clone()));
        self.launch(shard, Some(kept), replicas);
        Ok(Taken::New)
    }

    /// Starts a blank replica of the shard `adoption` names among
    /// `replicas`, unless the node has one already, or deleted it, once it kept
    /// the adoption. While the shard it came of is not on disk, it is for a later
    /// call: that one starts again first.
    ///
    /// # Errors
    ///
    /// As [`Lineage::bear`].
    pub fn adopt(&mut self, adoption: &Adoption, replicas: &Replicas) -> Result<Taken, NodeError> {
        let shard = adoption.shard;
        if self.has(shard, replicas) {
            return Ok(Taken::Held);
        }
        if self.cradles.owe(adoption.from) {
            return Ok(Taken::Held);
        }
        self.descends(shard, adoption.from)?;
        adoption.keep(self.dir())?;
        self.launch(shard, Some(Kept::Adopted(adoption.clone())), replicas);
        Ok(Taken::New)
    }

    /// Where the replicas' journals are.
    fn dir(&self) -> &Path {
        self.cradles.dir()
    }

    /// Whether the node starts no other replica of `shard`: it deleted that, or
    /// has one, be it one that failed.
    fn has(&self, shard: ShardId, replicas: &Replicas) -> bool {
        self.gone.contains(&shard)
            || replicas.get(shard).is_some()
            || self.ward.refuses(shard).is_some()
    }

    /// Notes that `shard` came of `from`, whose replicas its own start like.
    fn descends(&mut self, shard: ShardId, from: ShardId) -> Result<(), NodeError> {
        let kin = self.kin.get(&from).cloned();
        let kin = kin.ok_or(NodeError::Orphan(shard, from))?;
        drop((self.kin.insert(shard, kin), self.came.insert(shard, from)));
        Ok(())
    }

    /// Starts the replica of `shard` among `replicas`, from `kept`, or as a
    /// charter says, and notes what became of it.
    fn launch(&mut self, shard: ShardId, kept: Option<Kept>, replicas: &Replicas) {
        let started = self.join(shard, kept, replicas);
        self.launched(shard, started);
    }

    /// The same of each of `many`, all at once: none may have come of another
    /// of them.
    fn launch_all(&mut self, many: Vec<(ShardId, Option<Kept>)>, replicas: &Replicas) {
        let all = at_once(many, |(shard, kept)| {
            (shard, self.join(shard, kept, replicas))
        });
        for (shard, started) in all {
            self.launched(shard, started);
        }
    }

    /// Starts the replica of `shard` among `replicas`, and returns what its
    /// disk lost, if it did.
    fn join(
        &self,
        shard: ShardId,
        kept: Option<Kept>,
        replicas: &Replicas,
    ) -> Result<Option<String>, NodeError> {
        let replica = self.start(shard, kept, replicas)?;
        let lost = replica.lost();
        let _taken = replicas.insert(shard, replica)?;
        Ok(lost)
    }

    /// Notes what became of the replica of `shard`, which `started` or not.
    fn launched(&mut self, shard: ShardId, started: Result<Option<String>, NodeError>) {
        let now = Moment::now();
        match started {
            Ok(lost) => {
                if self.ward.refuses(shard).is_some() {
                    let again = format!("the replica of {shard} here runs again");
                    self.untold.push((Level::Info, again));
                }
                self.ward.runs(shard, lost.as_deref(), now);
            }
            Err(error) => self.fails(shard, &error.to_string(), now),
        }
    }

    /// Notes that the replica of `shard` does not run since `now`, as `why`
    /// tells. That is told of once, however often it fails so.
    fn fails(&mut self, shard: ShardId, why: &str, now: Moment) {
        if self.ward.refuses(shard).as_deref() != Some(why) {
            let what = format!("the replica of {shard} here does not run: {why}");
            self.untold.push((Level::Error, what));
        }
        self.ward.fails(shard, why.to_owned(), now);
    }

    /// Starts the replica of `shard`.
    fn start(
        &self,
        shard: ShardId,
        kept: Option<Kept>,
        replicas: &Replicas,
    ) -> Result<Arc<BftReplica>, NodeError> {
        let journal = self.dir().join(shard.get().to_string());
        if let Some(seat) = self.seats.get(&shard) {
            return seat.start(&journal);
        }
        let kept = match kept {
            Some(kept) => kept,
            None => read(self.dir(), shard)?.ok_or_else(|| io::Error::from(ErrorKind::NotFound))?,
        };
        let from = kept.from();
        let (Some(kin), Some(parent)) = (self.kin.get(&shard), replicas.get(from)) else {
            return Err(NodeError::Orphan(shard, from));
        };
        // Its first committee is where that of the shard it came of is.
        let members = parent.members();
        let peers = members.peers().map(|(node, peer)| (node, peer.clone()));
        let peers = peers.collect();
        match kept {
            Kept::Born(birth) => kin.start(&birth, &journal, peers),
            Kept::Adopted(adoption) => kin.adopt(shard, &adoption.vouchers, &journal, peers),
        }
    }

    /// Starts a replica of each shard that a charter names, or a birth or an
    /// adoption kept in its place, each after the one it came of and
    /// otherwise all at once, once it
    /// deleted what is left of those that are gone.
    ///
    /// What does not start, or does not read, keeps the others from nothing:
    /// see [`Lineage::attend`].
    ///
    /// # Errors
    ///
    /// When its directory cannot be read, or what is left there not deleted.
    pub fn restart(&mut self, replicas: &Replicas) -> Result<(), NodeError> {
        for removed in Removed::all(self.dir())? {
            self.delete(removed.shard())?;
            let _new = self.gone.insert(removed.shard());
        }
        for (shard, seat) in &self.seats {
            // One whose keys cannot be read does not start, and says why.
            if !seat.fits().unwrap_or(true) {
                let what = format!(
                    "the charter of {shard} names this node under another key than `oleaph key \
                     <dir> --vote` prints for the shard: its replica does not vote until the \
                     committee knows it by that"
                );
                self.untold.push((Level::Error, what));
            }
        }
        let seats = self.seats.keys().map(|shard| (*shard, None));
        self.launch_all(seats.collect(), replicas);
        let (mut left, unread) = kept(self.dir())?;
        for error in unread {
            self.untold.push((Level::Error, error.to_string()));
        }
        loop {
            let next = ready(&mut left, |shard| self.kin.contains_key(&shard));
            if next.is_empty() {
                break;
            }
            for kept in &next {
                self.descends(kept.shard(), kept.from())?;
            }
            let next = next.into_iter().map(|kept| (kept.shard(), Some(kept)));
            self.launch_all(next.collect(), replicas);
        }
        for orphan in left {
            let error = NodeError::Orphan(orphan.shard(), orphan.from());
            self.untold.push((Level::Error, error.to_string()));
        }
        Ok(())
    }

    /// Starts the replicas again that failed: those that did not start, and
    /// those among `replicas` that stopped because the disk failed.
    ///
    /// One that fails again and again is started less and less often, and one
    /// of a shard that came of another once that one's runs. To be called every
    /// second or so, where it may wait for the disk.
    pub fn attend(&mut self, replicas: &Replicas) {
        let now = Moment::now();
        for (shard, replica) in replicas.all() {
            if let Some(why) = replica.halted() {
                drop(replica);
                self.fails(shard, &why, now);
                let stopped = replicas.remove(shard).map(|stopped| (shard, stopped));
                self.stopped.extend(stopped);
            }
        }
        // Its files are open until the last who has to do with it is done.
        self.stopped.retain(|_, stopped| !has_ended(stopped));
        let down: Vec<_> = self.ward.down().map(|(shard, _)| shard).collect();
        for shard in down {
            let from = self.came.get(&shard);
            let waits = from.is_some_and(|from| replicas.get(*from).is_none());
            if !waits && !self.stopped.contains_key(&shard) && self.ward.opens(shard, now) {
                self.launch(shard, None, replicas);
            }
        }
        for shard in self.ward.recovering(now) {
            if replicas
                .get(shard)
                .is_some_and(|replica| replica.lost().is_none())
            {
                self.ward.mended(shard);
            }
        }
    }

    /// What the operator is to be told since the last call.
    pub fn told(&mut self) -> Vec<Told> {
        let notices = std::iter::from_fn(|| self.ward.tell()).map(|notice| {
            let is_lost = matches!(notice, Notice::Lost { .. });
            let level = if is_lost { Level::Error } else { Level::Info };
            (level, notice.to_string())
        });
        let mut told = std::mem::take(&mut self.untold);
        told.extend(notices);
        told
    }
}

/// Whether nobody has to do with `replica` any more.
fn has_ended(replica: &Weak<BftReplica>) -> bool {
    replica.strong_count() == 0
}

/// Takes those of `left` out that start next: all that came of a shard that is
/// `known`.
fn ready(left: &mut Vec<Kept>, known: impl Fn(ShardId) -> bool) -> Vec<Kept> {
    left.extract_if(.., |kept| known(kept.from())).collect()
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

    /// Has a node that keeps its replicas in `dir` keep it, unless it does
    /// already.
    pub(crate) fn keep(&self, dir: &Path) -> io::Result<()> {
        let kept = path(dir, self.shard, ADOPTED);
        if placed(&kept).or_else(undamaged)?.is_some() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        bytes.extend(self.from.get().to_le_bytes());
        bytes.extend(self.shard.get().to_le_bytes());
        self.vouchers.encode(&mut bytes)?;
        place(dir, &kept, bytes)
    }
}

/// A shard that came of another, as the node keeps it to start its replica again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kept {
    /// Handed on by the node's replica of the other: `<shard>.birth`,
    /// as `from u64 | parted`, with its keys in `<shard>.keys`.
    Born(Box<Birth>),
    /// Learned of from the registry: `<shard>.adopted`, as
    /// `from u64 | shard u64 | vouchers`.
    Adopted(Adoption),
}

impl Kept {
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
}

/// What the checksum of a kept file is derived in. Fixed forever.
const CHECKSUM: &str = "oleaph 2026-12 kept shard";

/// Writes `bytes` and their checksum as the file `kept` in `dir`, whole or not
/// at all.
fn place(dir: &Path, kept: &Path, bytes: Vec<u8>) -> io::Result<()> {
    disk::create_dir_all(dir)?;
    let bytes = loss::summed(CHECKSUM, bytes);
    disk::replace(dir, kept, TEMP_PREFIX, |file| file.write_all(&bytes))
}

/// Reads what [`place`] wrote to the file at `path`, if there is one.
fn placed(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let bytes = match fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        bytes => bytes?,
    };
    let checked = loss::checked(CHECKSUM, bytes);
    checked.map(Some).map_err(|error| {
        let what = format!("{} is damaged: {error}", path.display());
        io::Error::new(ErrorKind::InvalidData, what)
    })
}

/// Nothing, in the place of a file that does not read for `error`, if that says
/// that it is damaged.
fn undamaged<T>(error: io::Error) -> io::Result<Option<T>> {
    if error.kind() == ErrorKind::InvalidData {
        Ok(None)
    } else {
        Err(error)
    }
}

/// What the node keeps in `dir` of `shard`, if anything: a birth, or if there
/// is none that reads, an adoption.
fn read(dir: &Path, shard: ShardId) -> io::Result<Option<Kept>> {
    let birth = placed(&path(dir, shard, BORN)).and_then(|bytes| {
        let birth = bytes.map(|bytes| born(&path(dir, shard, KEYS), &bytes));
        birth.transpose()
    });
    if let Ok(Some(birth)) = birth {
        return Ok(Some(Kept::Born(Box::new(birth))));
    }
    match placed(&path(dir, shard, ADOPTED))? {
        Some(bytes) => Ok(Some(Kept::Adopted(adopted(&bytes)?))),
        None => birth.map(|_none| None),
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
    Ok(match read(dir, shard)? {
        Some(Kept::Born(birth)) => {
            let parted = birth.parted().clone();
            let vouchers = parted.vouchers().cloned();
            vouchers.map(|vouchers| (vouchers, Some(parted)))
        }
        Some(Kept::Adopted(adoption)) => Some((adoption.vouchers, None)),
        None => None,
    })
}

/// The extension of a kept birth.
const BORN: &str = "birth";

/// What the name of a file starts with that is being written.
const TEMP_PREFIX: &str = ".kept-";

/// The extension of the directory of the keys of a kept birth.
const KEYS: &str = "keys";

/// The extension of a kept adoption.
const ADOPTED: &str = "adopted";

/// Where the shard `shard` is kept in `dir`, under `extension`.
fn path(dir: &Path, shard: ShardId, extension: &str) -> PathBuf {
    dir.join(format!("{}.{extension}", shard.get()))
}

/// Keeps `birth` in `dir`, as [`Kept::Born`], unless it is kept already, or the
/// node deleted the shard.
fn keep(dir: &Path, birth: &Birth) -> io::Result<()> {
    let shard = birth.parted().shard();
    let (kept, keys) = (path(dir, shard, BORN), path(dir, shard, KEYS));
    if Removed::is_noted(dir, shard)? {
        return Ok(());
    }
    // One that is damaged is as good as none.
    if placed(&kept).or_else(undamaged)?.is_some() {
        return Ok(());
    }
    let mut bytes = birth.from().get().to_le_bytes().to_vec();
    let _parted = birth.parted().keep(&keys, &mut bytes)?;
    place(dir, &kept, bytes)
}

/// The births and adoptions kept in `dir`, in the order of their shards, and
/// why others do not read.
///
/// # Errors
///
/// When `dir` is there and cannot be read.
fn kept(dir: &Path) -> io::Result<(Vec<Kept>, Vec<io::Error>)> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(error) => return Err(error),
    };
    let mut shards = BTreeSet::new();
    for entry in entries {
        let file = entry?.path();
        let extension = file.extension().and_then(|extension| extension.to_str());
        if matches!(extension, Some(BORN | ADOPTED)) {
            let id = file
                .file_stem()
                .and_then(|stem| stem.to_str()?.parse().ok());
            shards.extend(id.map(ShardId::new));
        }
    }
    let (mut all, mut unread) = (Vec::new(), Vec::new());
    for shard in shards {
        match read(dir, shard) {
            Ok(kept) => all.extend(kept),
            Err(error) => unread.push(error),
        }
    }
    Ok((all, unread))
}

/// The shard id the first eight of `bytes` name, and the rest.
fn shard(bytes: &[u8]) -> io::Result<(ShardId, &[u8])> {
    let (id, rest) = bytes
        .split_first_chunk::<8>()
        .ok_or_else(|| invalid("too short to name its shard"))?;
    Ok((ShardId::new(u64::from_le_bytes(*id)), rest))
}

/// Reads what [`Kept::Born`] keeps as `bytes`, and in the directory `keys`.
fn born(keys: &Path, bytes: &[u8]) -> io::Result<Birth> {
    let (from, parted) = shard(bytes)?;
    Ok(Birth::new(from, Parted::open(keys, parted)?))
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
    use oleaph_shard::{Epoch, Shard, ShardId, ShardState, SpaceId};
    use oleaph_storage::{Command, End, KvState, Span, Version, WriteBatch};

    use std::collections::{BTreeMap, BTreeSet};
    use std::io::ErrorKind;
    use std::path::Path;
    use std::sync::Weak;
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_net::{Replicas, Taken};

    use oleaph_bft::{Committee, Domain, Setting, Vouchers};
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_raft::NodeId;
    use oleaph_raft::rt::Instant as _;

    use super::{
        ADOPTED, Adoption, BORN, Cradles, Kept, Level, Lineage, Moment, Removed, adoptions, keep,
        kept, origin, path, place, placed, read, ready,
    };
    use crate::NodeError;
    use crate::charter::votes::Votes;

    /// Shard `id`, from `m` on, split from shard 7, holding `value` at `m`.
    pub(super) fn birth(id: u64, value: &str) -> Birth {
        let span = Span::new("m", End::Unbounded).unwrap();
        let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(id), span, Epoch::ZERO);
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
        let none = (Vec::new(), 0);
        let kept = |home: &Path| {
            let (all, unread) = kept(home).unwrap();
            (all, unread.len())
        };
        assert_eq!(kept(&bft), none, "no place yet");
        let first = birth(8, "1");
        for birth in [&first, &birth(8, "2"), &birth(9, "3")] {
            keep(&bft, birth).unwrap();
        }
        fs::write(bft.join("8.journal"), b"not a birth").unwrap();
        let second = Kept::Born(Box::new(birth(9, "3")));
        assert_eq!(
            kept(&bft),
            (vec![Kept::Born(Box::new(first)), second.clone()], 0),
            "every birth kept, as it was first, and nothing else"
        );
        let file = dir.path().join("file");
        fs::write(&file, b"").unwrap();
        assert!(super::kept(&file).is_err(), "a place that is no directory");

        // One that a disk damaged is told of, and kept anew.
        let at = path(&bft, ShardId::new(8), BORN);
        let mut damaged = fs::read(&at).unwrap();
        damaged[20] ^= 1;
        fs::write(&at, damaged).unwrap();
        assert_eq!(kept(&bft), (vec![second], 1));
        assert!(origin(&bft, ShardId::new(8)).is_err());
        keep(&bft, &birth(8, "2")).unwrap();
        assert_eq!(
            read(&bft, ShardId::new(8)).unwrap(),
            Some(Kept::Born(Box::new(birth(8, "2"))))
        );
        assert_eq!(kept(&bft).0.len(), 2, "both");
        for short in [vec![], vec![1, 2, 3], 7_u64.to_le_bytes().to_vec()] {
            place(&bft, &path(&bft, ShardId::new(10), BORN), short).unwrap();
            assert_eq!(kept(&bft).1, 1, "no birth");
        }
    }

    #[test]
    fn a_shard_of_one_the_node_knows_nothing_of_keeps_the_others_from_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let mut lineage = Lineage::new(bft.clone().into(), Votes::new(dir.path()), []);
        let replicas = Replicas::default();
        let orphan = lineage.bear(&birth(8, "1"), &replicas);
        assert!(
            matches!(
                orphan,
                Err(NodeError::Orphan(shard, from)) if (shard, from) == (ShardId::new(8), ShardId::new(7))
            ),
            "a birth of a shard this node runs no replica of"
        );
        keep(&bft, &birth(8, "1")).unwrap();
        lineage.restart(&replicas).unwrap();
        let told = lineage.told();
        assert!(
            matches!(&told[..], [(Level::Error, what)] if what.contains("came of")),
            "{told:?}"
        );
        lineage.attend(&replicas);
        assert_eq!(lineage.told(), [], "once");
        assert!(replicas.all().is_empty());
    }

    #[test]
    fn a_shard_that_failed_starts_again_in_a_while_and_is_told_of_once() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let mut lineage = Lineage::new(bft.into(), Votes::new(dir.path()), []);
        let replicas = Replicas::default();
        let (alone, child) = (ShardId::new(8), ShardId::new(9));
        let now = Moment::now();
        let long_ago = now - Duration::from_secs(60);
        for (why, told) in [("full", 1), ("full", 0), ("gone", 1)] {
            lineage.fails(alone, why, now);
            assert_eq!(lineage.told().len(), told, "{why}");
        }
        let taken = lineage.bear(&birth(8, "1"), &replicas).unwrap();
        assert_eq!(taken, Taken::Held, "it is there, though it does not run");
        lineage.attend(&replicas);
        assert_eq!(lineage.told(), [], "it is not time yet");

        // One waits for the shard it came of, and the other for nothing.
        let _none = lineage.came.insert(child, ShardId::new(7));
        for shard in [alone, child] {
            lineage.fails(shard, "full", long_ago);
        }
        assert_eq!(lineage.told().len(), 2, "both");
        // It stopped, and nobody has to do with it any more.
        let _none = lineage.stopped.insert(alone, Weak::new());
        lineage.attend(&replicas);
        let told = lineage.told();
        assert!(
            matches!(&told[..], [(Level::Error, what)] if what.contains("s8")),
            "only the one, which has nothing to start from: {told:?}"
        );
    }

    #[test]
    fn only_a_file_that_is_damaged_is_as_good_as_none() {
        let undamaged = |kind: ErrorKind| super::undamaged::<()>(kind.into());
        assert_eq!(undamaged(ErrorKind::InvalidData).unwrap(), None);
        assert!(undamaged(ErrorKind::PermissionDenied).is_err());
    }

    #[test]
    fn an_adoption_is_kept_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let adoption = Adoption::new(ShardId::new(7), ShardId::new(9), vouchers(1));
        assert_eq!(adoption.shard(), ShardId::new(9), "its shard");
        adoption.keep(&bft).unwrap();
        keep(&bft, &birth(8, "1")).unwrap();
        let (both, _) = kept(&bft).unwrap();
        assert_eq!(
            both.last(),
            Some(&Kept::Adopted(adoption.clone())),
            "read back"
        );
        assert_eq!(both.len(), 2, "beside the birth");
        let started = origin(&bft, ShardId::new(9)).unwrap();
        assert_eq!(started, Some((vouchers(1), None)), "handed nothing on");
        assert_eq!(origin(&bft, ShardId::new(10)).unwrap(), None, "neither");
        fs::create_dir_all(path(&bft, ShardId::new(10), ADOPTED)).unwrap();
        assert!(origin(&bft, ShardId::new(10)).is_err(), "no file");
        fs::remove_dir(path(&bft, ShardId::new(10), ADOPTED)).unwrap();
        let cradles = Cradles::from(bft.clone());
        let mut lineage = Lineage::new(cradles.clone(), Votes::new(dir.path()), []);
        cradles.expect(ShardId::new(7));
        assert_eq!(
            lineage.adopt(&adoption, &Replicas::default()).unwrap(),
            Taken::Held,
            "one of a shard that is not on disk is for later"
        );
        let on_disk = Cradles::from(bft.clone());
        let mut again = Lineage::new(on_disk, Votes::new(dir.path()), []);
        assert!(
            matches!(
                again.adopt(&adoption, &Replicas::default()),
                Err(NodeError::Orphan(shard, from)) if (shard, from) == (ShardId::new(9), ShardId::new(7))
            ),
            "an adoption of a shard split from one this node runs no replica of"
        );
        let kept_at = path(&bft, ShardId::new(9), ADOPTED);
        let mut longer = placed(&kept_at).unwrap().unwrap();
        longer.push(0);
        place(&bft, &kept_at, longer).unwrap();
        assert_eq!(kept(&bft).unwrap().1.len(), 1, "more than an adoption");
        place(&bft, &kept_at, 7_u64.to_le_bytes().to_vec()).unwrap();
        assert_eq!(kept(&bft).unwrap().1.len(), 1, "no shard of its own");
        // A damaged one is kept anew.
        fs::write(&kept_at, b"damaged").unwrap();
        adoption.keep(&bft).unwrap();
        assert_eq!(kept(&bft).unwrap().0.len(), 2, "both");
        // It takes the place of a birth that is damaged.
        adoption.keep(&bft).unwrap();
        fs::write(path(&bft, ShardId::new(9), BORN), b"damaged").unwrap();
        let there = read(&bft, ShardId::new(9)).unwrap();
        assert_eq!(there, Some(Kept::Adopted(adoption)));
    }

    #[test]
    fn a_shard_the_node_deleted_starts_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let votes = Votes::new(dir.path());
        let mut lineage = Lineage::new(bft.clone().into(), votes.clone(), []);
        let replicas = Replicas::default();
        let (born, adopted) = (ShardId::new(8), ShardId::new(9));
        let adoption = Adoption::new(ShardId::new(7), adopted, vouchers(1));
        // One that stopped after it noted that they are gone.
        keep(&bft, &birth(8, "1")).unwrap();
        adoption.keep(&bft).unwrap();
        for shard in [born, adopted] {
            fs::create_dir_all(bft.join(shard.get().to_string()).join("deeper")).unwrap();
            drop(votes.of(shard).unwrap());
            let note = Removed::new(shard, Domain::new([1; 32]), UNIX_EPOCH);
            note.note(&bft).unwrap();
        }
        lineage.restart(&replicas).unwrap();
        for (shard, is_gone) in [(born, true), (adopted, true), (ShardId::new(7), false)] {
            assert_eq!(lineage.is_gone(shard), is_gone, "{shard}");
        }
        let left = |place: &Path| {
            let entries = fs::read_dir(place).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect::<BTreeSet<_>>()
        };
        let notes = ["8.removed", "9.removed"].map(str::to_owned);
        assert_eq!(left(&bft), notes.into(), "the rest is gone");
        assert_eq!(left(&dir.path().join("votes")), BTreeSet::new());
        let again = lineage.bear(&birth(8, "1"), &replicas).unwrap();
        assert_eq!(again, Taken::Held, "born again");
        let anew = lineage.adopt(&adoption, &replicas).unwrap();
        assert_eq!(anew, Taken::Held, "adopted again");
        assert_eq!(left(&bft).len(), 2, "it keeps neither");
    }

    #[test]
    fn what_a_shard_left_is_deleted_once_its_replica_ended() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let mut lineage = Lineage::new(bft.clone().into(), Votes::new(dir.path()), []);
        let shard = ShardId::new(8);
        let journal = bft.join("8");
        fs::create_dir_all(&journal).unwrap();
        let _none = lineage.leaving.insert(shard, Weak::new());
        // What cannot be deleted is tried again.
        let birth = path(&bft, shard, BORN);
        fs::create_dir_all(&birth).unwrap();
        assert!(lineage.clear().is_err(), "no file");
        assert!(!journal.exists(), "the rest went");
        fs::remove_dir(&birth).unwrap();
        fs::write(&birth, []).unwrap();
        lineage.clear().unwrap();
        assert!(!birth.exists(), "it is no more");
        assert!(lineage.leaving.is_empty(), "nothing is left to delete");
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
        let mut left = vec![of(9, 8), of(7, 9), of(6, 10), of(7, 11)];
        let runs = |running: &'static [u64]| move |shard: ShardId| running.contains(&shard.get());
        assert_eq!(ready(&mut left, runs(&[])), [], "none that starts");
        assert_eq!(ready(&mut left, runs(&[7])), [of(7, 9), of(7, 11)]);
        assert_eq!(ready(&mut left, runs(&[7, 9])), [of(9, 8)]);
        assert_eq!(left, [of(6, 10)]);
    }

    #[test]
    fn a_node_adopts_the_new_shards_of_its_committees_it_holds_no_replica_of() {
        let issue = [8, 9, 10, 11].map(ShardId::new);
        // s8 is held, s9 is node 2's, s10 is unlisted, s11 is to adopt.
        let terms = Terms::first()
            .with(Setting::Peer(
                ShardId::new(8),
                SpaceId::DEFAULT,
                vouchers(1),
            ))
            .with(Setting::Peer(
                ShardId::new(9),
                SpaceId::DEFAULT,
                vouchers(2),
            ))
            .with(Setting::Peer(
                ShardId::new(11),
                SpaceId::DEFAULT,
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
