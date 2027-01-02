//! One shard's state as the machine of an `oleaph-cft` replica: it applies
//! the shard's orders, keeps the peers its members are reached at, and
//! takes and restores images of itself.
//!
//! Its keys are kept in memory or in pages.
//! An image in memory is the encoded state, stored as the replica's
//! snapshot before the journal drops what it holds; one in pages is their
//! checkpoint, which is durable as it is taken. Either goes out in chunks:
//! first what [`Held`] says, then the state as [`ShardState::chunks_after`] cuts
//! it, a span at a time.

use std::collections::BTreeMap;
use std::io;
use std::iter;
use std::mem;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread;

use oleaph_cft::{
    Base, Fast, FastId, Footprint, Imaged, Imaging, Index, Machine, Members, Position, Sprout,
    Strain, Term, Upkeep,
};
use oleaph_codec::{DecodeError, Reader};
use oleaph_feed::{Acts, Age, Done, Followed, Followers, Following, History, Recorder};
use oleaph_graph::Swap;
use oleaph_levels::{Course, Release};
use oleaph_shard::{Applied, Begun, Mark, ShardId, ShardState, ShardStateOn, Split, Taken};
use oleaph_storage::{
    Abort, AnyMedium, Chance, Command, Deadline, Entered, Notes as _, Outcome, Restrata, Room,
    Spans, Version,
};
use oleaph_wal::{Flusher, disk};
use oleaph_watches::{Noting, Watches};
use parking_lot::{Mutex, RwLock};

use crate::error::{Error, Result, SnapshotDamage};
use crate::keys::{ReadOut, empty, enter, keys_at, paged_at, read_out, restrata, returning};
use crate::layout::{Home, Layout, Origin, Planted, Sown};
use crate::snapshot::codec::Meta;
use crate::snapshot::{Drafted, Pieces, SnapshotDir};
use crate::types::{NodeId, Peer};

pub(crate) use self::carried::Carried;
use self::gates::Gates;
pub(crate) use self::gates::Passage;
use self::herald::Announcing;
pub use self::herald::Herald;
pub(crate) use self::herald::Heralds;
use self::image::{ShardImage, ShardStage, Taking};
pub use self::imprint::Footing;
pub(crate) use self::imprint::Imprint;
use self::nursery::{InPages, Start};
use self::steps::Steps;
use self::upkeep::Merge;
use super::order::Logged;
use super::pledge::Pledge;

mod carried;
mod gates;
pub(crate) mod herald;
mod image;
mod imprint;
mod nursery;
mod staging;
pub(crate) mod steps;
mod upkeep;

/// What a replica's state holds besides its keys: how far it holds the
/// log and who the members were there, where they are reached and, for the
/// first state of a shard, where its log starts.
///
/// ```text
/// held   = course | base | count u32 (node u64 | peer)* | origin | gates | pledge
///        | footprint u128
/// origin = 0 | 1 base | 2 base shard u64     (none, founded, split of a shard)
/// ```
///
/// The [`Course`] comes first: a release that does not know its level reads
/// nothing of the rest. `gates` are the writes on the fast path it applied
/// ([`Gates`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    /// What says how the next entries apply.
    carried: Carried,
    applied: Index,
    /// The term of the entry at `applied`.
    term: Term,
    /// The last change of members up to there, with its index.
    change: Option<(Index, Members)>,
    peers: BTreeMap<NodeId, Peer>,
    /// The first state of a shard, which a split or a founding sowed,
    /// starts its log after this base, which names its first members. A
    /// replica with an empty journal starts from it.
    founding: Option<(Base, Birth)>,
    /// What the entries it applied did, in short.
    footprint: Footprint,
}

/// That of a replica that holds nothing yet: an image of another brings all.
impl Default for Held {
    fn default() -> Self {
        Self {
            carried: Carried::new(Course::first(Release::OURS)),
            applied: Index::default(),
            term: Term::default(),
            change: None,
            peers: BTreeMap::new(),
            founding: None,
            footprint: Footprint::default(),
        }
    }
}

/// How a shard began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Birth {
    /// One replica started it, and brings it to the others.
    Founded,
    /// This shard split, and each of its replicas starts one of the new
    /// shard.
    Split(ShardId),
}

/// How many stretches of keys are read at most before memory takes them.
const READ_AHEAD: usize = 4;

/// How many threads read keys that return to memory: half of those there are,
/// for the replicas go on, and no more than the thread that takes them keeps
/// up with.
fn readers() -> NonZeroUsize {
    let all = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    NonZeroUsize::new(all.div_ceil(2).min(4)).unwrap_or(NonZeroUsize::MIN)
}

const UNFOUNDED: u8 = 0;
const FOUNDED: u8 = 1;
const SPLIT: u8 = 2;

impl Held {
    /// The first state of a shard whose log starts after `index`, with the
    /// members `members`, reached at `peers`, and which begins on `course`.
    pub(crate) fn founding(
        course: Course,
        index: Index,
        members: Members,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Self {
        let last = Position::new(index, Term::ZERO);
        Self {
            carried: Carried::new(course),
            applied: index,
            term: last.term(),
            change: Some((index, members.clone())),
            peers,
            founding: Some((Base::new(last, Some((index, members))), Birth::Founded)),
            footprint: Footprint::NONE,
        }
    }

    /// As the first state of a shard that a split made of `parent`, which goes
    /// on with `carried`, and whose footprint is `footprint`.
    fn split_off(self, parent: ShardId, carried: Carried, footprint: Footprint) -> Self {
        Self {
            founding: self.founding.map(|(base, _)| (base, Birth::Split(parent))),
            carried,
            footprint,
            ..self
        }
    }

    /// What the state stands for of the log: a snapshot of its entries up to
    /// the last one applied.
    fn base(&self) -> Base {
        Base::new(Position::new(self.applied, self.term), self.change.clone())
    }

    /// What the entries it applied did, in short.
    pub(crate) const fn footprint(&self) -> Footprint {
        self.footprint
    }

    /// How far the state holds the log, and what goes on from there.
    pub(crate) fn into_applied(self) -> (Index, Carried) {
        (self.applied, self.carried)
    }
}

impl Meta for Held {
    fn put(&self, out: &mut Vec<u8>) {
        self.carried.course().encode(out);
        // A base names at most the members a log holds, which an entry held
        // before.
        let _told = self.base().encode(out);
        let count = u32::try_from(self.peers.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for (id, peer) in &self.peers {
            out.extend_from_slice(&id.get().to_le_bytes());
            peer.encode(out);
        }
        match &self.founding {
            None => out.push(UNFOUNDED),
            Some((base, birth)) => {
                out.push(match birth {
                    Birth::Founded => FOUNDED,
                    Birth::Split(_) => SPLIT,
                });
                let _encoded = base.encode(out);
                if let Birth::Split(parent) = birth {
                    out.extend_from_slice(&parent.get().to_le_bytes());
                }
            }
        }
        self.carried.gates().put(out);
        self.carried.pledge().put(out);
        out.extend_from_slice(&self.footprint.get().to_le_bytes());
    }

    fn read(release: Release, reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let course = Course::decode(reader)?;
        release.follow(course)?;
        let base = Base::decode(reader)?;
        let mut peers = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = NodeId::new(reader.read()?);
            if peers.insert(id, Peer::decode(reader)?).is_some() {
                return Err(DecodeError::Invalid);
            }
        }
        let founding = match reader.read::<u8>()? {
            UNFOUNDED => None,
            FOUNDED => Some((Base::decode(reader)?, Birth::Founded)),
            SPLIT => Some((
                Base::decode(reader)?,
                Birth::Split(ShardId::new(reader.read()?)),
            )),
            other => return Err(DecodeError::Tag(other)),
        };
        let (gates, pledge) = (Gates::read(reader)?, Pledge::read(reader)?);
        Ok(Self {
            carried: Carried::from_parts(course, gates, pledge),
            applied: base.last().index(),
            term: base.last().term(),
            change: base.change().map(|(at, named)| (at, named.clone())),
            peers,
            founding,
            footprint: Footprint::new(reader.read()?),
        })
    }
}

/// Where splits keep the first states of the shards they make.
pub(crate) type Nursery = nursery::Nursery<ShardMachine>;

/// One replica's state of one shard. Clones share it: the replica reads
/// it while its node applies to it. Reads share the lock, so a long one,
/// a range, holds up no other read.
#[derive(Debug, Clone)]
pub(crate) struct ShardMachine(Arc<RwLock<Inner>>);

#[derive(Debug)]
struct Inner {
    state: ShardStateOn<AnyMedium>,
    held: Held,
    /// Where the replica lives, and where its splits sow.
    home: Home,
    /// Where its splits keep the first states of the shards they make.
    nursery: Nursery,
    /// Its encoded image, when it keeps its keys in memory. An image is
    /// taken and stored outside the state's lock, so this has its own.
    snapshots: Arc<Mutex<Stored>>,
    /// The keys it changed, while something follows them.
    followers: Followers,
    /// What it watches for the nodes that keep answers up to date.
    watches: Arc<Watches>,
    /// What each version changed, while its space has that kept.
    recorder: Mutex<Recorder>,
    /// What the entry being applied did so far.
    steps: Steps,
    /// What the last command published.
    announcing: Announcing,
    /// The term of the entries from the next one it applies on, if it has
    /// been told since the last.
    entering: Option<Term>,
    /// Where its pages are, if it has any.
    lies: Lies,
    /// Up to where an image goes that a leader sent the replica some of before
    /// it started again, until it is sent one or needs none.
    left: Option<Index>,
    /// Held while its pages are checkpointed, or their directory moves: a
    /// checkpoint writes its files outside the state's lock, one at a time.
    checkpointing: Arc<Mutex<()>>,
}

/// Where the directory of a replica's pages is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lies {
    /// In the replica's home.
    AtHome,
    /// Not there yet: a split made them, and no checkpoint holds them, or the
    /// store did not plant the one that does.
    Away(Sown),
}

/// What a copy of a shard's state is of: see [`ShardMachine::picture`].
#[derive(Debug)]
pub(crate) struct Picture {
    held: Held,
    clock: Deadline,
}

impl Picture {
    /// The last entry the state holds.
    pub(crate) const fn applied(&self) -> Index {
        self.held.applied
    }

    /// What the shard's clock shows.
    pub(crate) const fn clock(&self) -> Deadline {
        self.clock
    }

    /// What the replica keeps with the state, encoded.
    pub(crate) fn into_meta(self) -> Vec<u8> {
        meta_of(&self.held).1
    }
}

/// The image a replica stores, and where its state ends.
#[derive(Debug)]
struct Stored {
    dir: SnapshotDir,
    /// The last index the stored image, or the pages' checkpoint that took
    /// its place, holds the log up to.
    at: Index,
    /// What that says.
    imprint: Imprint,
    home: Home,
}

impl Stored {
    /// Takes the seed of `shard`, now written, as the image it opened on,
    /// unless it stored one of its own meanwhile.
    fn seed(&self, shard: ShardId) -> Result<()> {
        if self.home.is_unseeded() {
            let _planted = self.home.plant(shard)?;
        }
        Ok(())
    }

    /// Stores `drafted`, the image that holds the log up to `at` and says
    /// `imprint`, in place of the one it stores, unless that one is newer:
    /// an image taken outside the state's lock may come after a leader's.
    fn store(
        &mut self,
        drafted: Drafted,
        (at, imprint): (Index, Imprint),
    ) -> io::Result<Imaged<Pieces>> {
        if self.at > at {
            return Ok(Imaged::Overtaken);
        }
        let pieces = self.dir.put(drafted)?;
        self.home.seeded().map_err(Error::into_io)?;
        (self.at, self.imprint) = (at, imprint);
        Ok(Imaged::At(at, pieces))
    }

    /// Removes the stored image: the pages' checkpoint that holds the log
    /// up to `at` and says `imprint` takes its place.
    fn remove(&mut self, at: Index, imprint: Imprint) -> Result<()> {
        self.dir.remove()?;
        self.home.seeded()?;
        if self.at <= at {
            (self.at, self.imprint) = (at, imprint);
        }
        Ok(())
    }
}

impl AsMut<ShardStateOn<AnyMedium>> for Inner {
    fn as_mut(&mut self) -> &mut ShardStateOn<AnyMedium> {
        &mut self.state
    }
}

/// Where a replica's state opens: its home, the nursery where its splits
/// keep the first states of the shards they make, and the heralds that
/// pass on what its apps publish.
#[derive(Debug, Clone)]
pub(crate) struct Ground {
    home: Home,
    nursery: Nursery,
    heralds: Heralds,
}

impl Ground {
    /// The ground of a replica at `home`, whose splits keep their new
    /// shards' first states in `nursery`, and whose apps publish through
    /// `heralds`.
    pub(crate) const fn new(home: Home, nursery: Nursery, heralds: Heralds) -> Self {
        Self {
            home,
            nursery,
            heralds,
        }
    }

    /// Where the replica lives.
    pub(crate) const fn home(&self) -> &Home {
        &self.home
    }

    /// What the replica of `shard` does at once when it first opens on its
    /// seed (see [`Nursery::sprout`]).
    pub(crate) fn sprout(&self, shard: ShardId) -> Sprout {
        self.nursery.sprout(shard)
    }

    /// Its home, nursery and heralds.
    fn into_parts(self) -> (Home, Nursery, Heralds) {
        (self.home, self.nursery, self.heralds)
    }
}

impl InPages for ShardMachine {
    fn sow(&self) -> io::Result<()> {
        let elsewhere = || {
            let inner = self.0.read();
            inner.lies == Lies::AtHome || inner.home.holds_state()
        };
        if elsewhere() {
            return Ok(());
        }
        self.checkpoint()
            .map(drop)
            .or_else(|error| if elsewhere() { Ok(()) } else { Err(error) })
    }

    fn plant(&self) -> Result<Planted> {
        let checkpointing = Arc::clone(&self.0.read().checkpointing);
        let _held = checkpointing.lock();
        if self.0.read().lies != Lies::Away(Sown::Seed) {
            return Ok(Planted::Held);
        }
        self.move_home(Sown::Seed)?;
        Ok(Planted::Moved)
    }

    fn is_at_home(&self) -> bool {
        self.0.read().lies == Lies::AtHome
    }
}

impl ShardMachine {
    /// Opens the state of the replica of `shard` at `home`: its pages'
    /// checkpoint, when it keeps its keys in pages that have one, or else
    /// its stored image, or else the whole shard, empty, before any entry.
    ///
    /// # Errors
    ///
    /// When the image is damaged or cannot be read.
    pub(crate) fn open(ground: Ground, shard: ShardId) -> Result<Self> {
        let (home, nursery, heralds) = ground.into_parts();
        home.settle_pages()?;
        let snapshots = SnapshotDir::open(&home.snapshot())?;
        // The journal starts after the first state for good, so a machine
        // opens on the one kept for it only once its seed is this home's
        // state, or the home says that it is to be: mail may open it
        // before.
        let (held, state) = match nursery.take_for(shard, &home) {
            Some(Start::InPages(machine)) => {
                machine.0.write().announcing = Announcing::through(heralds);
                return Ok(machine);
            }
            Some(Start::InMemory(first)) => *first,
            None if home.lacks_state() => return Err(Error::NoReplica { shard }),
            None => {
                home.seeded()?;
                stored(&home, &snapshots, shard)?
            }
        };
        let incoming = home.incoming();
        let left = staging::left_in(&incoming, home.release()).map(|left: Held| left.applied);
        if left.is_none() {
            disk::clear_dir(&incoming)?;
        }
        let machine = Self::new((held, state), home, nursery, Lies::AtHome);
        {
            let mut inner = machine.0.write();
            inner.announcing = Announcing::through(heralds);
            inner.left = left;
        }
        Ok(machine)
    }

    /// The machine whose state is `state` and lies where `lies` says, of a
    /// replica at `home`.
    fn new(
        (held, state): (Held, ShardStateOn<AnyMedium>),
        home: Home,
        nursery: Nursery,
        lies: Lies,
    ) -> Self {
        let snapshots = Arc::new(Mutex::new(Stored {
            dir: SnapshotDir::at(home.snapshot()),
            at: held.applied,
            imprint: Imprint::of(&state, held.carried.course()),
            home: home.clone(),
        }));
        let recorder = Mutex::new(Recorder::at(home.changes()));
        Self(Arc::new(RwLock::new(Inner {
            state,
            held,
            home,
            nursery,
            snapshots,
            followers: Followers::default(),
            watches: Arc::default(),
            recorder,
            steps: Steps::default(),
            announcing: Announcing::through(Heralds::default()),
            entering: None,
            lies,
            left: None,
            checkpointing: Arc::default(),
        })))
    }

    /// Where its splits keep the first states of the shards they make.
    pub(crate) fn nursery(&self) -> Nursery {
        self.0.read().nursery.clone()
    }

    /// What it watches for the nodes that keep answers up to date.
    pub(crate) fn watches(&self) -> Arc<Watches> {
        Arc::clone(&self.0.read().watches)
    }

    /// Its shard, and where that shard's splits keep the first states of the
    /// shards they make.
    fn splits(&self) -> (ShardId, Nursery) {
        let inner = self.0.read();
        (inner.state.shard().id(), inner.nursery.clone())
    }

    /// Runs `read` against the state as this replica has applied it.
    pub(crate) fn read<R>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> R) -> R {
        read(&self.0.read().state)
    }

    /// Whether a command could apply now: nothing reads the state.
    #[cfg(test)]
    pub(crate) fn is_free(&self) -> bool {
        self.0.try_write().is_some()
    }

    /// Has this replica alone hold what `wrote` does and nothing else, which
    /// no entry says: what a fault of its computer may do.
    pub(crate) fn errs(&self, wrote: oleaph_storage::WriteBatch) -> Result<()> {
        let mut inner = self.0.write();
        let before = inner.state.kv().version();
        let now = (before, inner.state.kv().now());
        let start = (Held::default(), empty(inner.state.shard().id()));
        let keys = AnyMedium::default();
        let (_, state, _) = ShardStateOn::open(keys, start, reading(&inner.home), checkpointed)
            .map_err(Error::from)?;
        inner.state = state;
        inner.begin();
        let wrote = (Command::Kv(wrote), Chance::Missing);
        let _done = inner.noted(now, wrote, (None, Version::ZERO))?;
        let applied = inner.held.applied;
        inner.end(applied);
        drop(inner);
        Ok(())
    }

    /// Runs `follow` against the state as this replica has applied it,
    /// with the keys of `following` it changed since who follows those last
    /// did (see [`Followed`]). The state does not change while `follow` runs.
    pub(crate) fn follow<R>(
        &self,
        following: Following,
        follow: impl FnOnce(&ShardStateOn<AnyMedium>, Followed) -> R,
    ) -> R {
        let mut inner = self.0.write();
        let Inner {
            state, followers, ..
        } = &mut *inner;
        let followed = followers.take(following, state);
        let took = follow(state, followed);
        drop(inner);
        took
    }

    /// What committed here after `after`, up to `until`, or where more could
    /// still commit, which nothing does by `pledged`.
    pub(crate) fn history(
        &self,
        (after, until): (Deadline, Deadline),
        pledged: Deadline,
    ) -> Result<History, oleaph_feed::Error> {
        History::read(|| {
            let inner = self.0.read();
            let closed = inner.state.kv().closed_by(pledged);
            let time = (after, closed.min(until).max(after));
            let state = (&inner.state, inner.age());
            let found = inner.recorder.lock().look(state, time)?;
            Ok((inner.state.shard().clone(), found))
        })
    }

    /// Stops keeping the keys of `following` it changes, until something
    /// follows them again.
    pub(crate) fn unfollow(&self, following: Following) {
        self.0.write().followers.stop(following);
    }

    /// Runs `read` against the state as this replica has applied it, and
    /// tells how far it has.
    pub(crate) fn read_applied<R>(
        &self,
        read: impl FnOnce(&ShardStateOn<AnyMedium>) -> R,
    ) -> (Index, R) {
        let inner = self.0.read();
        (inner.held.applied, read(&inner.state))
    }

    /// Gives a copy of the shard's state to `put`, a chunk at a time, while
    /// the replica goes on applying: what a base in an archive holds.
    /// `put` keeps what it needs in a `T`, which begins anew when the copy
    /// must.
    ///
    /// # Errors
    ///
    /// When the state cannot be read, or `put` fails.
    pub(crate) fn picture<T: Default>(
        &self,
        mut put: impl FnMut(&mut T, Vec<u8>) -> io::Result<()>,
    ) -> io::Result<(Picture, T)> {
        ShardStateOn::copy(
            || self.0.write(),
            |inner: &Inner| (inner.picture(), T::default()),
            |(_, kept), chunk| put(kept, chunk),
        )
    }

    /// Moves its keys a step towards keeping the keys of the spans
    /// `paged` in pages alone and of the rest as many in memory as `room`
    /// holds (see [`restrata`](crate::keys::restrata)).
    ///
    /// # Errors
    ///
    /// When the pages cannot be made, or the keys cannot be read or kept.
    pub(crate) fn restrata(&self, layers: (&Spans, Room)) -> Result<Restrata> {
        let mut inner = self.0.write();
        let Inner { state, home, .. } = &mut *inner;
        let restrata = restrata(state, home, layers);
        drop(inner);
        restrata
    }

    /// Brings a span of keys into memory that it is to hold by `layers` (see
    /// [`Self::restrata`]) and does not, if there is one. They are read while
    /// entries apply, which wait only while memory takes some: as many as
    /// were read while those waited for entries, which leave little time
    /// between one and the next when a replica has many to catch up on.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub(crate) fn bring_back(&self, layers: (&Spans, Room)) -> Result<Option<Entered>> {
        let begun = returning(&mut self.0.write().state, layers);
        let Some(begun) = begun else {
            return Ok(None);
        };
        let parts = begun.parts(readers()).map_err(Error::Medium)?;
        let (reads, read) = sync_channel(READ_AHEAD);
        thread::scope(|scope| {
            for part in parts {
                let reads = reads.clone();
                let _reader = scope.spawn(move || read_out(part, &reads));
            }
            drop(reads);
            // Dropped before the readers are waited for, which end by that.
            let read = read;
            self.take_back(&read).map(Some)
        })
    }

    /// Has memory hold what is `read`, until one is stale.
    fn take_back(&self, read: &Receiver<ReadOut>) -> Result<Entered> {
        while let Ok(first) = read.recv() {
            let mut inner = self.0.write();
            let read_by_now = iter::once(first).chain(read.try_iter().take(READ_AHEAD));
            if enter(&mut inner.state, read_by_now)? == Entered::Stale {
                return Ok(Entered::Stale);
            }
        }
        Ok(Entered::Taken)
    }

    /// Lets pages of its graph go to `swap`, down to `room` bytes, as
    /// [`ShardStateOn::shed_graph`] does.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    pub(crate) fn shed_graph(&self, swap: &Arc<Swap>, room: u64) -> Result<()> {
        Ok(ShardStateOn::shed_graph(|| self.0.write(), (swap, room))?)
    }

    /// Moves its pages from where they are `still` into its home. The caller
    /// holds `checkpointing`.
    fn move_home(&self, still: Sown) -> Result<()> {
        let (shard, layout) = self.place();
        layout.plant_pages(shard, still, |from, to| self.rename(from, to, Lies::AtHome))
    }

    /// Moves its pages once a checkpoint of them is whole: into its home if
    /// its replica opened, or else to where the store plants them from. The
    /// caller holds `checkpointing`.
    fn settle(&self) -> Result<()> {
        let (lies, opened) = {
            let inner = self.0.read();
            (inner.lies, inner.home.is_unseeded())
        };
        match lies {
            Lies::Away(still) if opened => self.move_home(still),
            Lies::Away(Sown::Scratch) => {
                let (shard, layout) = self.place();
                layout.sow_pages(shard, |from, to| {
                    self.rename(from, to, Lies::Away(Sown::Seed))
                })
            }
            Lies::Away(Sown::Seed) | Lies::AtHome => Ok(()),
        }
    }

    /// Moves the directory of its pages, which is then where `lies` says.
    fn rename(&self, from: &Path, to: &Path, lies: Lies) -> io::Result<()> {
        let mut inner = self.0.write();
        disk::move_dir(from, to)?;
        inner.state.moved(from, to);
        inner.lies = lies;
        drop(inner);
        Ok(())
    }

    /// Its shard, and the layout its home is in.
    fn place(&self) -> (ShardId, Layout) {
        let inner = self.0.read();
        (inner.state.shard().id(), inner.home.layout().clone())
    }

    /// Checkpoints its pages: what the state says then, and the state, or its
    /// chunks where it has no pages after all.
    ///
    /// The log up to there may go once it is taken, and that makes the seeds
    /// of its splits again after a crash: they are written first.
    fn checkpoint(&self) -> io::Result<((Held, Imprint), Taken)> {
        let (shard, nursery) = self.splits();
        let checkpointing = Arc::clone(&self.0.read().checkpointing);
        loop {
            nursery.sown_through(shard, Index::new(u64::MAX))?;
            let _held = checkpointing.lock();
            self.flush_changes()?;
            let mut stored = Ok(None);
            let cut = ShardStateOn::cut(
                || self.0.write(),
                |inner: &Inner| {
                    let (held, meta) = meta_of(&inner.held);
                    let sown = nursery.is_sown_through(shard, held.applied);
                    stored = sown.then(|| inner.store_changes()).transpose();
                    matches!(stored, Ok(Some(()))).then(|| ((held, inner.imprint()), meta))
                },
            )
            .map_err(|error| Error::from(error).into_io())?;
            let _changes = stored.map_err(Error::into_io)?;
            // Another split came first where there is none.
            if let Some(taken) = cut {
                self.settle().map_err(Error::into_io)?;
                return Ok(taken);
            }
        }
    }

    /// Goes on with the checkpoint `begun` of its pages, as they were at
    /// `applied`, as [`ShardMachine::checkpoint`] does. `None` when the state
    /// was split or replaced since.
    fn finish(&self, applied: Index, begun: Begun) -> io::Result<Option<Taken>> {
        let (shard, nursery) = self.splits();
        nursery.sown_through(shard, applied)?;
        let checkpointing = Arc::clone(&self.0.read().checkpointing);
        let _held = checkpointing.lock();
        self.keep_changes()?;
        let taken = ShardStateOn::finish_cut(|| self.0.write(), begun);
        taken.map_err(|error| Error::from(error).into_io())
    }

    /// Has the disk hold what the versions changed up to now.
    fn keep_changes(&self) -> io::Result<()> {
        self.flush_changes()?;
        self.0.read().store_changes().map_err(Error::into_io)
    }

    /// Has the disk take most of what the versions changed, while the replica
    /// goes on applying.
    fn flush_changes(&self) -> io::Result<()> {
        let flusher = self.0.read().recorder.lock().flusher();
        let flusher = flusher.map_err(|error| Error::from(error).into_io())?;
        flusher.map_or(Ok(()), Flusher::flush)
    }

    /// Takes the seed of its shard, now written, as the state on its disk,
    /// if it opened before that was.
    pub(crate) fn seed(&self) -> Result<()> {
        if self.0.read().lies == Lies::Away(Sown::Seed) {
            let _planted = self.plant()?;
            return Ok(());
        }
        let (shard, snapshots) = {
            let inner = self.0.read();
            (inner.state.shard().id(), Arc::clone(&inner.snapshots))
        };
        snapshots.lock().seed(shard)
    }

    /// What the state on its disk says, which it opens on again.
    pub(crate) fn imprint(&self) -> Imprint {
        let snapshots = Arc::clone(&self.0.read().snapshots);
        let stored = snapshots.lock();
        stored.imprint.clone()
    }

    /// How far its leaders may answer past the shard's clock, as far as it
    /// applied.
    pub(crate) fn pledge(&self) -> Pledge {
        self.0.read().held.carried.pledge()
    }

    /// By which level it does commands, as far as it applied.
    pub(crate) fn course(&self) -> Course {
        self.0.read().held.carried.course()
    }

    /// Where the shard's members are reached, as far as it applied.
    pub(crate) fn peers(&self) -> BTreeMap<NodeId, Peer> {
        self.0.read().held.peers.clone()
    }

    /// What its state stands for of the log: a snapshot of its entries up to
    /// the last one applied.
    pub(crate) fn base(&self) -> Base {
        self.0.read().held.base()
    }

    /// Where the log of a shard whose first state it holds starts, and how
    /// the shard began, until it applies an entry.
    pub(crate) fn founding(&self) -> Option<(Base, Birth)> {
        self.0.read().held.founding.clone()
    }

    /// Stores the image of the state in `chunks`, which `held` is kept
    /// with and which says `imprint`, a chunk at a time. Its chunks are read from its file from then
    /// on, so none stays in memory.
    fn store_image<C: AsRef<[u8]>>(
        &self,
        (held, imprint): (&Held, Imprint),
        chunks: impl IntoIterator<Item = io::Result<(C, Mark)>>,
    ) -> io::Result<Imaged<ShardImage>> {
        // The log this image stands in for sows the seeds of its splits
        // again when it applies again: they must be in place first.
        let (shard, nursery) = self.splits();
        nursery.sown_through(shard, held.applied)?;
        let snapshots = Arc::clone(&self.0.read().snapshots);
        let dir = snapshots.lock().dir.clone();
        let drafted = dir.draft(held, chunks)?;
        let stored = snapshots.lock().store(drafted, (held.applied, imprint))?;
        stored.try_map(|pieces| ShardImage::new(held, pieces))
    }
}

/// Reads what the pages at `home` hold besides the keys.
fn reading(
    home: &Home,
) -> impl Fn(&mut Reader<'_>) -> std::result::Result<Held, DecodeError> + use<> {
    let release = home.release();
    move |reader| Held::read(release, reader)
}

/// What stops a replica whose release does not read an entry.
fn unread(error: DecodeError) -> Error {
    Error::Io(io::Error::other(error))
}

/// Whether a checkpoint is as new as a stored image: always, as a
/// replica that takes a checkpoint removes its stored image after, and
/// one that keeps its keys in pages stores no image.
const fn checkpointed(_kept: &Held, _stored: &Held) -> bool {
    true
}

impl Inner {
    /// What it says of an image of its state.
    fn imprint(&self) -> Imprint {
        Imprint::of(&self.state, self.held.carried.course())
    }

    /// The next entry begins.
    fn begin(&mut self) {
        self.announcing.begin();
        self.steps.begin();
        if let Some(term) = self.entering.take() {
            self.held.carried.pledge_mut().enter(term);
            self.held.term = term;
        }
    }

    /// The entry at `index` is applied: what every replica refuses alike,
    /// it refused.
    fn end(&mut self, index: Index) {
        self.held.applied = index;
        self.held.founding = None;
        self.held.footprint = self.steps.after(self.held.footprint, index);
    }

    /// What a copy of the state as it is now is of.
    fn picture(&self) -> Picture {
        Picture {
            held: self.held.clone(),
            clock: self.state.kv().now(),
        }
    }

    /// Applies `order`, the entry at `index`.
    ///
    /// # Errors
    ///
    /// When this replica alone may have failed: its release does not read
    /// the order, or its disk failed. The state may then hold a part of
    /// what the order does, and must not go on.
    fn apply(&mut self, index: Index, order: &[u8]) -> Result<Applied> {
        let unchanged = Applied::Data(Outcome::Committed(self.state.kv().version()));
        let level = self.held.carried.level();
        let order = Logged::decode(level, order).map_err(unread)?;
        let applied = match order {
            Logged::Command(moment, chance, command) => {
                self.command((index, moment), (command, chance))?
            }
            Logged::Split(moment, split, members) => {
                self.split((index, moment), &split, members)?
            }
            Logged::Meet(id, peer) => {
                let _former = self.held.peers.insert(id, peer);
                unchanged
            }
            Logged::Pledge(moment) => {
                self.held.carried.pledge_mut().raise(moment);
                unchanged
            }
            Logged::Course(next) => {
                let release = self.home.release();
                let course = self.held.carried.take(next, release).map_err(unread)?;
                self.steps.took(course);
                unchanged
            }
            Logged::Foreign => Applied::Misrouted(self.state.shard().clone()),
        };
        Ok(applied)
    }

    /// Applies `command`, which draws of its chance, at `index`: it was logged at
    /// `moment`.
    fn command(
        &mut self,
        (index, moment): (Index, Deadline),
        command: (Command, Chance),
    ) -> Result<Applied> {
        let (version, before) = (Version::new(index.get()), self.state.kv().version());
        let moment = self.held.carried.pledge().applies_at(moment);
        let watches = Arc::clone(&self.watches);
        self.noted(
            (version, moment),
            command,
            (watches.noting(version), before),
        )
    }

    /// Applies `command` as `version` at `moment`, after `before`: `noting`
    /// notes what it changes, if any of it is watched.
    fn noted(
        &mut self,
        stamp: (Version, Deadline),
        (command, chance): (Command, Chance),
        (mut noting, before): (Option<Noting<'_>>, Version),
    ) -> Result<Applied> {
        let is_install = matches!(command, Command::Install(_));
        let age = self.age();
        self.recorder.get_mut().ready(&self.state, age)?;
        let mut acts = Acts::of(&self.state);
        let (followers, announcing) = (&mut self.followers, &mut self.announcing);
        let steps = &mut self.steps;
        let applied = self
            .state
            .apply_drawing(stamp, (command, chance), |noted| {
                followers.noted(noted);
                announcing.noted(noted);
                steps.noted(noted);
                if let Some(acts) = &mut acts {
                    acts.note(noted);
                }
                if let Some(noting) = &mut noting {
                    noting.noted(noted);
                }
            })
            .map_err(Error::Medium)?;
        let done = Done::of(acts, &self.state, before)?;
        self.recorder.get_mut().note(&self.state, done)?;
        if let Some(noting) = noting {
            // What an app answers changes with the app, and nothing noted tells.
            let touched = self.state.touched(before).filter(|_| !is_install);
            noting.settle(touched, self.state.kv().made_at());
        }
        Ok(applied)
    }

    /// Has whoever follows the changes start over: the state is replaced.
    fn lose(&mut self) {
        self.followers.lose();
        self.watches.lose();
    }

    /// Has the disk hold what each version changed, before it holds the state.
    fn store_changes(&self) -> Result<()> {
        Ok(self.recorder.lock().store(&self.state)?)
    }

    /// Whether anything was done to the state yet.
    const fn age(&self) -> Age {
        if self.held.founding.is_some() {
            Age::First
        } else {
            Age::Later
        }
    }

    /// Splits the shard at `index`, an entry its leader stamped with
    /// `moment`, and sows the right half: its state as
    /// of that entry, whose log starts there with `members`, reached at
    /// this shard's peers. A right half in memory waits in the nursery
    /// too, for its replica to take as it is.
    fn split(
        &mut self,
        (index, moment): (Index, Deadline),
        split: &Split,
        members: Members,
    ) -> Result<Applied> {
        // The follower's index holds keys the left half no longer does.
        self.lose();
        let seed = Held::founding(
            self.held.carried.course(),
            index,
            members,
            self.held.peers.clone(),
        )
        .split_off(
            self.state.shard().id(),
            self.held.carried.parted(moment),
            steps::split_off(self.held.footprint, index, split.right()),
        );
        let layout = self.home.layout().clone();
        // A replica in pages forks them for the right half, copying no key.
        let paged = self.state.has_pages();
        let parted = self.state.split_onto(split, || {
            if !paged {
                return Ok(AnyMedium::default());
            }
            // Its scratch is that half's until its seed is written.
            if self.nursery.sowing(split.right()) {
                return Err(Error::from(io::Error::other(
                    "the shard's first state is still being written",
                )));
            }
            paged_at(&layout.seed_scratch(split.right())?)
        })?;
        let (halves, right) = match parted {
            Ok(halved) => halved,
            Err(unsplit) => return Ok(unsplit.into()),
        };
        let id = halves.right().id();
        let origin = Origin::new(halves.left().id(), index);
        let start = if right.has_pages() {
            let lies = Lies::Away(Sown::Scratch);
            let nursery = self.nursery.clone();
            let machine = ShardMachine::new((seed, right), layout.home(id), nursery, lies);
            Start::InPages(machine)
        } else {
            Start::InMemory(Box::new((seed, right)))
        };
        self.nursery
            .sow(&self.home, id, origin, start)
            .map_err(Error::from)?;
        Ok(Applied::Split(halves))
    }

    /// Takes the pages staged in `dir`, whose checkpoint is `held`, in
    /// place of its own.
    fn take_staged(&mut self, held: &Held, dir: &Path) -> Result<()> {
        if dir != self.home.incoming() {
            return Err(Error::from(io::Error::other("pages staged elsewhere")));
        }
        let shard = self.state.shard().id();
        self.lose();
        self.recorder.get_mut().lose();
        drop(mem::take(&mut self.state));
        self.home.take_incoming()?;
        self.lies = Lies::AtHome;
        let (opened, state, _) = ShardStateOn::open(
            keys_at(&self.home)?,
            (Held::default(), empty(shard)),
            reading(&self.home),
            checkpointed,
        )
        .map_err(Error::from)?;
        self.state = state;
        let mut stored = self.snapshots.lock();
        if &opened != held {
            return Err(Error::Snapshot {
                path: self.home.pages(),
                damage: SnapshotDamage::MetaMismatch,
            });
        }
        self.held = opened;
        stored.remove(held.applied, self.imprint())
    }

    /// Takes `state` in place of the applied one, on the medium the
    /// applied one is kept on.
    fn install(&mut self, state: ShardState) -> Result<()> {
        self.lose();
        self.recorder.get_mut().lose();
        drop(mem::take(&mut self.state));
        let (_, installed, _) = ShardStateOn::open(
            keys_at(&self.home)?,
            (self.held.clone(), state),
            reading(&self.home),
            |_, _| false,
        )
        .map_err(Error::from)?;
        self.state = installed;
        Ok(())
    }
}

/// The state of the replica of `shard` at `home` as it stored it: its
/// pages' checkpoint, when it keeps its keys in pages that have one, or
/// else its image in `snapshots`, or else the whole shard, empty.
fn stored(
    home: &Home,
    snapshots: &SnapshotDir,
    shard: ShardId,
) -> Result<(Held, ShardStateOn<AnyMedium>)> {
    let start = snapshots.load(home.release())?;
    let start = start.unwrap_or_else(|| (Held::default(), empty(shard)));
    let (held, state, _) = ShardStateOn::open(keys_at(home)?, start, reading(home), checkpointed)
        .map_err(Error::from)?;
    Ok((held, state))
}

impl Machine for ShardMachine {
    type Output = Applied;
    type Image = ShardImage;
    type Stage = ShardStage;
    type Imaging = ShardImaging;

    fn enter(&mut self, term: Term) {
        self.0.write().entering = Some(term);
    }

    fn change(&mut self, index: Index, members: &Members) {
        let mut inner = self.0.write();
        inner.begin();
        inner.held.change = Some((index, members.clone()));
        inner.end(index);
    }

    fn apply(&mut self, index: Index, command: &[u8]) -> io::Result<Applied> {
        let mut inner = self.0.write();
        inner.begin();
        let applied = inner.apply(index, command).map_err(Error::into_io)?;
        inner.end(index);
        drop(inner);
        Ok(applied)
    }

    /// Applies the write `fast` unless the state holds or withholds it
    /// ([`Gates::pass`]). One it withholds aborts so.
    fn apply_fast(&mut self, index: Index, fast: &Fast) -> io::Result<Applied> {
        let mut inner = self.0.write();
        inner.begin();
        let applied = match inner.held.carried.gates_mut().pass(fast) {
            Passage::Withheld => Applied::Data(Outcome::Aborted(Abort::Withheld)),
            Passage::Held => Applied::Data(Outcome::Committed(inner.state.kv().version())),
            Passage::Applies => {
                let applied = inner.apply(index, fast.command()).map_err(Error::into_io)?;
                inner.held.carried.gates_mut().passed(fast.id(), &applied);
                applied
            }
        };
        inner.end(index);
        drop(inner);
        Ok(applied)
    }

    fn proposed_here(&mut self) {
        let mut inner = self.0.write();
        let (space, id) = (inner.state.shard().space(), inner.state.shard().id());
        inner.announcing.announce(space, id);
    }

    fn withhold(&mut self, index: Index, id: FastId) {
        let mut inner = self.0.write();
        inner.begin();
        inner.held.carried.gates_mut().drop_write(id);
        inner.end(index);
    }

    fn holds(&self, id: FastId) -> bool {
        self.0.read().held.carried.gates().holds(id)
    }

    fn applied(&self) -> Index {
        self.0.read().held.applied
    }

    fn footprint(&self) -> Footprint {
        self.0.read().held.footprint
    }

    fn noted(&self) -> io::Result<Index> {
        let (shard, layout) = {
            let inner = self.0.read();
            (inner.state.shard().id(), inner.home.layout().clone())
        };
        layout.split_through(shard).map_err(Error::into_io)
    }

    fn retained(&mut self, through: Index) {
        let (shard, nursery) = self.splits();
        nursery.retained(shard, through);
    }

    fn relinquish(&mut self) -> io::Result<()> {
        // Its log makes the seeds of its splits again until they are there.
        let (shard, nursery) = self.splits();
        nursery.sown_through(shard, Index::new(u64::MAX))
    }

    fn image(&mut self, at: Index) -> io::Result<ShardImage> {
        let Imaged::At(_, image) = self.hold(at)?.take()? else {
            return Err(io::Error::other("a newer image was kept meanwhile"));
        };
        Ok(image)
    }

    fn hold(&mut self, at: Index) -> io::Result<ShardImaging> {
        // Entries that are no commands, blanks and changes of members,
        // apply to the core alone: the state holds the log up to `at` as
        // long as it applied no command past it.
        let mut inner = self.0.write();
        if inner.held.applied > at {
            return Err(io::Error::other(format!(
                "the state holds the log up to {}, past {at}",
                inner.held.applied
            )));
        }
        if at > inner.held.applied {
            // Blank entries came since.
            inner.held.applied = at;
            inner.held.term = inner.entering.unwrap_or(inner.held.term);
        }
        if inner.left.take_if(|left| *left <= at).is_some() {
            disk::clear_dir(&inner.home.incoming())?;
        }
        // Keys in memory alone are copied in an instant, sharing what
        // neither changes, and cut from the copy without the state's lock.
        let shared = inner.state.share_in_memory();
        let (held, meta) = meta_of(&inner.held);
        let imprint = inner.imprint();
        let started = match shared {
            Some(state) => Started::Shared(Box::new(Frozen { state, held })),
            // Pages that still go elsewhere are checkpointed before they do.
            None if inner.lies != Lies::AtHome => Started::Late,
            None => {
                let begun = inner.state.begin_cut(meta);
                let begun = begun.map_err(|error| Error::from(error).into_io())?;
                Started::Begun(Box::new((held, imprint, begun)))
            }
        };
        drop(inner);
        Ok(ShardImaging {
            machine: self.clone(),
            started,
        })
    }

    fn stage(&mut self, size: u64, at: Index) -> io::Result<ShardStage> {
        let mut inner = self.0.write();
        inner.left = None;
        let home = inner.home.clone();
        if inner.state.has_pages() {
            ShardStage::resumed(home, at)
        } else {
            ShardStage::sized(home, size, at)
        }
    }

    fn upkeep(&mut self) -> Option<Box<dyn Upkeep>> {
        let mut inner = self.0.write();
        // Elsewhere, they are moved before long.
        let at_home = inner.lies == Lies::AtHome;
        let merging = at_home.then(|| inner.state.merging()).flatten();
        drop(inner);
        let of = self.clone();
        let install = move |merged| {
            // No checkpoint is written, nor the directory another's, meanwhile.
            let checkpointing = Arc::clone(&of.0.read().checkpointing);
            let _held = checkpointing.lock();
            ShardStateOn::merged(|| of.0.write(), merged)
        };
        merging.map(|merging| -> Box<dyn Upkeep> { Box::new(Merge::new(merging, install)) })
    }

    fn strain(&mut self) -> Strain {
        Strain::new(self.0.write().state.strain())
    }

    fn restore(&mut self, stage: ShardStage, at: Index) -> io::Result<()> {
        // What is written of the pages it holds goes in its place first.
        let checkpointing = Arc::clone(&self.0.read().checkpointing);
        let _held = checkpointing.lock();
        let (held, taking) = stage.into_parts();
        let held = held
            .filter(|held| held.applied == at)
            .ok_or_else(|| io::Error::other(DecodeError::Invalid))?;
        let mut inner = self.0.write();
        match taking {
            Taking::InMemory(whole) => {
                let kept = whole.ok_or_else(|| io::Error::other(DecodeError::Truncated))?;
                let dir = inner.snapshots.lock().dir.clone();
                let drafted = dir.draft(&held, kept.chunks_after(None))?;
                inner.held = held;
                inner.install(*kept).map_err(Error::into_io)?;
                let imprint = inner.imprint();
                let imaged = inner.snapshots.lock().store(drafted, (at, imprint));
                imaged.map(drop)
            }
            Taking::Pages(staging) => {
                let staged = image::kept(&inner.home.incoming(), staging.finish())?;
                inner
                    .take_staged(&held, staged.dir())
                    .map_err(Error::into_io)
            }
        }
    }
}

/// An image of a shard's state as it was when it was held, taken outside the
/// replica's lock, so the replica goes on applying meanwhile.
#[derive(Debug)]
pub(crate) struct ShardImaging {
    machine: ShardMachine,
    started: Started,
}

/// What an image is taken of.
#[derive(Debug)]
enum Started {
    /// A copy of a state in memory, when it keeps its keys there alone.
    Shared(Box<Frozen>),
    /// A checkpoint of pages that began as the state was held, which says
    /// that.
    Begun(Box<(Held, Imprint, Begun)>),
    /// The state as it is by the time the image is taken.
    Late,
}

/// A copy of a machine's state, as it was when it was held.
#[derive(Debug)]
struct Frozen {
    state: ShardStateOn<AnyMedium>,
    held: Held,
}

/// What `held` says, before the chunks: an image's meta.
fn meta_of(held: &Held) -> (Held, Vec<u8>) {
    let mut prefix = Vec::new();
    held.put(&mut prefix);
    (held.clone(), prefix)
}

impl Imaging for ShardImaging {
    type Image = ShardImage;

    fn take(self) -> io::Result<Imaged<ShardImage>> {
        let Self { machine, started } = self;
        let begun = match started {
            Started::Shared(frozen) => {
                let Frozen { state, held } = *frozen;
                machine.keep_changes()?;
                let imprint = Imprint::of(&state, held.carried.course());
                return machine.store_image((&held, imprint), state.chunks_after(None));
            }
            Started::Begun(begun) => {
                let (held, imprint, begun) = *begun;
                let taken = machine.finish(held.applied, begun)?;
                taken.map(|taken| ((held, imprint), taken))
            }
            Started::Late => None,
        };
        // A state that was split or replaced since is taken as it is now.
        let ((held, imprint), taken) = begun.map_or_else(|| machine.checkpoint(), Ok)?;
        match taken {
            Taken::Chunks(chunks) => {
                machine.store_image((&held, imprint), chunks.into_iter().map(Ok))
            }
            Taken::Checkpoint(checkpoint) => {
                // The pages hold it durably: a stored image is older.
                let snapshots = Arc::clone(&machine.0.read().snapshots);
                snapshots
                    .lock()
                    .remove(held.applied, imprint)
                    .map_err(Error::into_io)?;
                let image = ShardImage::new(&held, Pieces::Checkpoint(checkpoint))?;
                Ok(Imaged::At(held.applied, image))
            }
            other => Err(io::Error::other(format!("{other:?}"))),
        }
    }
}

#[cfg(test)]
mod tests;
