//! One shard's state as the machine of an `oleaph-cft` replica: it applies
//! the shard's orders, keeps the peers its members are reached at, and
//! takes and restores images of itself.
//!
//! Its keys are kept in memory or in pages.
//! An image in memory is the encoded state, stored as the replica's
//! snapshot before the journal drops what it holds; one in pages is their
//! checkpoint, which is durable as it is taken. Either goes out in chunks:
//! first what [`Held`] says, then the state as [`ShardState::chunks_after`] cuts
//! it, so that a follower takes the chunks it holds from its own image.

use std::collections::BTreeMap;
use std::io;
use std::mem;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_cft::{
    Base, Fast, FastId, Image, Imaged, Imaging, Index, Machine, Members, Position, Stage, Term,
};
use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::Swap;
use oleaph_shard::{Applied, ShardId, ShardState, ShardStateOn, Split, Taken};
use oleaph_storage::{
    Abort, AnyMedium, Command, Deadline, Outcome, Restrata, Room, Span, Spans, Version, group,
};
use oleaph_watches::{Noting, Watches};
use parking_lot::{Mutex, RwLock};

use crate::error::{Error, Result, SnapshotDamage};
use crate::keys::{empty, keys_at, paged_at, restrata, sow_pages};
use crate::layout::Home;
use crate::snapshot::codec::Meta;
use crate::snapshot::codec::cut;
use crate::snapshot::staging::Staging;
use crate::snapshot::{Drafted, Pieces, SnapshotDir};
use crate::types::{NodeId, Peer};

use self::feed::Feeds;
pub use self::feed::{Followed, Following, Looked};
pub(crate) use self::gates::{Gates, Passage};
use self::herald::Announcing;
pub use self::herald::Herald;
pub(crate) use self::herald::Heralds;
pub use self::imprint::Footing;
pub(crate) use self::imprint::Imprint;
pub(crate) use self::nursery::{Ground, Nursery};
use super::order::Logged;
use super::pledge::Pledge;

mod feed;
mod gates;
pub(crate) mod herald;
mod imprint;
mod nursery;

/// What a replica's state holds besides its keys: how far it holds the
/// log, where the shard's members are reached and, for the first state of
/// a shard, where its log starts.
///
/// ```text
/// held = applied u64 | count u32 (node u64 | peer)* | 0 | gates
///      | applied u64 | count u32 (node u64 | peer)* | 1 | base | gates
/// ```
///
/// `gates` are the writes on the fast path it applied ([`Gates`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Held {
    applied: Index,
    peers: BTreeMap<NodeId, Peer>,
    /// The first state of a shard, which a split or a founding sowed,
    /// starts its log after this base, which names its first members. A
    /// replica with an empty journal starts from it.
    founding: Option<Base>,
    /// The writes on the fast path it applied, by gateway.
    gates: Gates,
    /// How far its leaders may answer past the shard's clock.
    pledge: Pledge,
}

const UNFOUNDED: u8 = 0;
const FOUNDED: u8 = 1;

/// How many slots, and how many keys, one look for [`Following::Words`] goes
/// through: no command applies meanwhile.
const AT_ONCE: usize = 1024;

impl Held {
    /// The first state of a shard whose log starts after `index`, with the
    /// members `members`, reached at `peers`.
    pub(crate) const fn founding(
        index: Index,
        members: Members,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Self {
        let last = Position::new(index, Term::ZERO);
        Self {
            applied: index,
            peers,
            founding: Some(Base::new(last, Some((index, members)))),
            gates: Gates::new(),
            pledge: Pledge::new(),
        }
    }

    /// As the first state of a shard that a split made of one whose leaders
    /// may answer as `pledge` says.
    fn split_off(self, pledge: Pledge) -> Self {
        Self {
            pledge: pledge.inherited(),
            ..self
        }
    }

    /// How far the state holds the log, the writes on the fast path it
    /// applied, and how far its leaders may answer.
    pub(crate) fn into_applied(self) -> (Index, Gates, Pledge) {
        (self.applied, self.gates, self.pledge)
    }
}

impl Meta for Held {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.applied.get().to_le_bytes());
        let count = u32::try_from(self.peers.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for (id, peer) in &self.peers {
            out.extend_from_slice(&id.get().to_le_bytes());
            peer.encode(out);
        }
        match &self.founding {
            None => out.push(UNFOUNDED),
            Some(base) => {
                out.push(FOUNDED);
                // A base names at most the members a log holds, which an
                // entry held before.
                let _encoded = base.encode(out);
            }
        }
        self.gates.put(out);
        self.pledge.put(out);
    }

    fn read(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let applied = Index::new(reader.read()?);
        let mut peers = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = NodeId::new(reader.read()?);
            if peers.insert(id, Peer::decode(reader)?).is_some() {
                return Err(DecodeError::Invalid);
            }
        }
        let founding = match reader.read::<u8>()? {
            UNFOUNDED => None,
            FOUNDED => Some(Base::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            applied,
            peers,
            founding,
            gates: Gates::read(reader)?,
            pledge: Pledge::read(reader)?,
        })
    }
}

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
    feeds: Feeds,
    /// What it watches for the nodes that keep answers up to date.
    watches: Arc<Watches>,
    /// What the last command published.
    announcing: Announcing,
    /// The term of the entries from the next one it applies on, if it has
    /// been told since the last.
    entering: Option<Term>,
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
}

impl Stored {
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
        (self.at, self.imprint) = (at, imprint);
        Ok(Imaged::At(at, pieces))
    }

    /// Removes the stored image: the pages' checkpoint that holds the log
    /// up to `at` and says `imprint` takes its place.
    fn remove(&mut self, at: Index, imprint: Imprint) -> Result<()> {
        self.dir.remove()?;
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
        if home.pages().is_dir() {
            // The one in memory does not keep its keys in pages.
            nursery.forget(shard);
        }
        // The journal starts after the first state for good, so a machine
        // opens on the one in memory only once its seed is this home's
        // snapshot: mail may open it before the seed is written.
        let nursed = home.holds_snapshot().then(|| nursery.take(shard)).flatten();
        let (held, state) = match nursed {
            Some(start) => start,
            None => stored(&home, &snapshots, shard)?,
        };
        let snapshots = Arc::new(Mutex::new(Stored {
            dir: snapshots,
            at: held.applied,
            imprint: Imprint::of(&state),
        }));
        Ok(Self(Arc::new(RwLock::new(Inner {
            state,
            held,
            home,
            nursery,
            snapshots,
            feeds: Feeds::default(),
            watches: Arc::default(),
            announcing: Announcing::through(heralds),
            entering: None,
        }))))
    }

    /// Where its splits keep the first states of the shards they make.
    pub(crate) fn nursery(&self) -> Nursery {
        self.0.read().nursery.clone()
    }

    /// What it watches for the nodes that keep answers up to date.
    pub(crate) fn watches(&self) -> Arc<Watches> {
        Arc::clone(&self.0.read().watches)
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

    /// Runs `follow` against the state as this replica has applied it,
    /// with the keys of `following` it changed since who follows those last
    /// did (see [`Followed`]). The state does not change while `follow` runs.
    pub(crate) fn follow<R>(
        &self,
        following: Following,
        follow: impl FnOnce(&ShardStateOn<AnyMedium>, Followed) -> R,
    ) -> R {
        let mut inner = self.0.write();
        let Inner { state, feeds, .. } = &mut *inner;
        let followed = feeds
            .of(following)
            .take(|handed| keys_in(state, handed, following).ok());
        let took = follow(state, followed);
        drop(inner);
        took
    }

    /// Some of the keys of [`Following::Words`] in `span` that the state has as
    /// this replica applied it.
    pub(crate) fn words_in(&self, span: &Span) -> Result<Looked> {
        words_in(&self.0.read().state, span, AT_ONCE)
    }

    /// Stops keeping the keys of `following` it changes, until something
    /// follows them again.
    pub(crate) fn unfollow(&self, following: Following) {
        self.0.write().feeds.of(following).stop();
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

    /// Lets pages of its graph go to `swap`, down to `room` bytes, as
    /// [`ShardStateOn::shed_graph`] does.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    pub(crate) fn shed_graph(&self, swap: &Arc<Swap>, room: u64) -> Result<()> {
        Ok(ShardStateOn::shed_graph(|| self.0.write(), (swap, room))?)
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
        self.0.read().held.pledge
    }

    /// Where the shard's members are reached, as far as it applied.
    pub(crate) fn peers(&self) -> BTreeMap<NodeId, Peer> {
        self.0.read().held.peers.clone()
    }

    /// Where the log of a shard whose first state it holds starts, until
    /// it applies an entry.
    pub(crate) fn founding(&self) -> Option<Base> {
        self.0.read().held.founding.clone()
    }

    /// Stores the image of the state in `chunks`, which `held` is kept
    /// with and which says `imprint`, a chunk at a time. Its chunks are read from its file from then
    /// on, so none stays in memory.
    fn store_image<C: AsRef<[u8]>>(
        &self,
        (held, imprint): (&Held, Imprint),
        chunks: impl IntoIterator<Item = io::Result<C>>,
    ) -> io::Result<Imaged<ShardImage>> {
        // The log this image stands in for sows the seeds of its splits
        // again when it applies again: they must be in place first.
        self.nursery().sown_through(held.applied)?;
        let snapshots = Arc::clone(&self.0.read().snapshots);
        let dir = snapshots.lock().dir.clone();
        let drafted = dir.draft(held, chunks)?;
        let stored = snapshots.lock().store(drafted, (held.applied, imprint))?;
        let (_, meta) = meta_of(held);
        Ok(stored.map(|pieces| ShardImage { meta, pieces }))
    }
}

/// The keys of `following` in `spans` with a value in `state`, whether or not
/// its shard holds them.
fn keys_in(
    state: &ShardStateOn<AnyMedium>,
    spans: &Spans,
    following: Following,
) -> Result<Vec<Vec<u8>>> {
    let mut keys = Vec::new();
    for span in spans.iter() {
        match following {
            Following::Words => keys.extend(words_in(state, &span, usize::MAX)?.keys),
            Following::Keys => {
                let (start, end) = (Bound::Included(span.start()), span.end().bound());
                for entry in state.kv().range(start, end) {
                    keys.push(entry.map_err(Error::Medium)?.0.into_owned());
                }
            }
        }
    }
    Ok(keys)
}

/// The keys of [`Following::Words`] in `span` with a value in `state`, as far
/// as it gets with a look at `most` partitions and as many keys.
fn words_in(state: &ShardStateOn<AnyMedium>, span: &Span, most: usize) -> Result<Looked> {
    let toward = |key: &[u8]| group::toward_words(key).filter(|from| span.end().is_after(from));
    let mut keys = Vec::new();
    let mut next = toward(span.start());
    for _ in 0..most {
        let Some(from) = next.take() else { break };
        let range = state.kv().range(Bound::Included(&from), span.end().bound());
        for entry in range {
            let key = entry.map_err(Error::Medium)?.0.into_owned();
            if keys.len() >= most {
                return Ok(Looked {
                    keys,
                    next: toward(&key),
                });
            }
            if !group::tells_words(&key) {
                next = toward(&key);
                break;
            }
            keys.push(key);
        }
    }
    Ok(Looked { keys, next })
}

/// Whether a checkpoint is as new as a stored image: always, as a
/// replica that takes a checkpoint removes its stored image after, and
/// one that keeps its keys in pages stores no image.
const fn checkpointed(_kept: &Held, _stored: &Held) -> bool {
    true
}

impl Inner {
    /// The next entry begins.
    fn begin(&mut self) {
        self.announcing.begin();
        if let Some(term) = self.entering.take() {
            self.held.pledge.enter(term);
        }
    }

    /// The entry at `index` is applied: what every replica refuses alike,
    /// it refused.
    fn end(&mut self, index: Index) {
        self.held.applied = index;
        self.held.founding = None;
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
        let order = Logged::decode(order).map_err(|error| Error::Io(io::Error::other(error)))?;
        let applied = match order {
            Logged::Command(moment, command) => self.command(index, moment, command)?,
            Logged::Split(split, members) => self.split(index, &split, members)?,
            Logged::Meet(id, peer) => {
                let _former = self.held.peers.insert(id, peer);
                unchanged
            }
            Logged::Pledge(moment) => {
                self.held.pledge.raise(moment);
                unchanged
            }
        };
        Ok(applied)
    }

    /// Applies `command` at `index`, which was logged at `moment`.
    fn command(&mut self, index: Index, moment: Deadline, command: Command) -> Result<Applied> {
        let (version, before) = (Version::new(index.get()), self.state.kv().version());
        let moment = self.held.pledge.applies_at(moment);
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
        (version, moment): (Version, Deadline),
        command: Command,
        (mut noting, before): (Option<Noting<'_>>, Version),
    ) -> Result<Applied> {
        let is_install = matches!(command, Command::Install(_));
        let (feeds, announcing) = (&mut self.feeds, &mut self.announcing);
        let applied = self
            .state
            .apply_noting(version, moment, command, |noted| {
                feeds.noted(noted);
                announcing.noted(noted);
                if let Some(noting) = &mut noting {
                    noting.noted(noted);
                }
            })
            .map_err(Error::Medium)?;
        if let Some(noting) = noting {
            // What an app answers changes with the app, and nothing noted tells.
            let touched = self.state.touched(before).filter(|_| !is_install);
            noting.settle(touched, self.state.kv().made_at());
        }
        Ok(applied)
    }

    /// Has whoever follows the changes start over: the state is replaced.
    fn lose(&mut self) {
        self.feeds.lose();
        self.watches.lose();
    }

    /// Splits the shard at `index` and sows the right half: its state as
    /// of that entry, whose log starts there with `members`, reached at
    /// this shard's peers. A right half in memory waits in the nursery
    /// too, for its replica to take as it is.
    fn split(&mut self, index: Index, split: &Split, members: Members) -> Result<Applied> {
        // The follower's index holds keys the left half no longer does.
        self.lose();
        let seed =
            Held::founding(index, members, self.held.peers.clone()).split_off(self.held.pledge);
        let layout = self.home.layout().clone();
        // A replica in pages forks them for the right half, copying no key.
        let scratch = self
            .home
            .pages()
            .is_dir()
            .then(|| layout.seed_scratch(split.right()))
            .transpose()?;
        let into = match &scratch {
            Some(dir) => paged_at(dir)?,
            None => AnyMedium::default(),
        };
        let (halves, right) = match self.state.split(split, into).map_err(Error::Medium)? {
            Ok(split) => split,
            Err(unsplit) => return Ok(unsplit.into()),
        };
        if scratch.is_some() {
            sow_pages(right, &seed)?;
            layout.sow_pages(halves.right().id())?;
        } else {
            let id = halves.right().id();
            self.nursery
                .sow(&self.home, id, index, (seed, right))
                .map_err(Error::from)?;
        }
        Ok(Applied::Split(halves))
    }

    /// Takes the pages staged in `dir`, whose checkpoint is `held`, in
    /// place of its own.
    fn take_staged(&mut self, held: &Held, dir: &std::path::Path) -> Result<()> {
        if dir != self.home.incoming() {
            return Err(Error::from(io::Error::other("pages staged elsewhere")));
        }
        let shard = self.state.shard().id();
        self.lose();
        drop(mem::take(&mut self.state));
        self.home.take_incoming()?;
        let (opened, state, _) = ShardStateOn::open(
            keys_at(&self.home)?,
            (Held::default(), empty(shard)),
            Held::read,
            checkpointed,
        )
        .map_err(Error::from)?;
        self.state = state;
        let mut stored = self.snapshots.lock();
        if &opened != held {
            return Err(stored.dir.damaged(SnapshotDamage::MetaMismatch));
        }
        self.held = opened;
        stored.remove(held.applied, Imprint::of(&self.state))
    }

    /// Takes `state` in place of the applied one, on the medium the
    /// applied one is kept on.
    fn install(&mut self, state: ShardState) -> Result<()> {
        self.lose();
        drop(mem::take(&mut self.state));
        let (_, installed, _) = ShardStateOn::open(
            keys_at(&self.home)?,
            (self.held.clone(), state),
            Held::read,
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
    let start = match snapshots.load()? {
        Some(bytes) => bytes
            .decode::<Held>()
            .map_err(|damage| snapshots.damaged(damage))?,
        None => (Held::default(), empty(shard)),
    };
    let (held, state, _) =
        ShardStateOn::open(keys_at(home)?, start, Held::read, checkpointed).map_err(Error::from)?;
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
        let applied = match inner.held.gates.pass(fast) {
            Passage::Withheld => Applied::Data(Outcome::Aborted(Abort::Withheld)),
            Passage::Held => Applied::Data(Outcome::Committed(inner.state.kv().version())),
            Passage::Applies => {
                let applied = inner.apply(index, fast.command()).map_err(Error::into_io)?;
                inner.held.gates.passed(fast.id(), &applied);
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
        inner.held.gates.drop_write(id);
        inner.end(index);
    }

    fn holds(&self, id: FastId) -> bool {
        self.0.read().held.gates.holds(id)
    }

    fn applied(&self) -> Index {
        self.0.read().held.applied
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
        inner.held.applied = at;
        // Keys in memory alone are copied in an instant, sharing what
        // neither changes, and cut from the copy without the state's lock.
        let shared = inner.state.share_in_memory().map(|state| Frozen {
            state,
            held: inner.held.clone(),
        });
        drop(inner);
        Ok(ShardImaging {
            machine: self.clone(),
            shared,
        })
    }

    fn stage(&mut self) -> io::Result<ShardStage> {
        let inner = self.0.read();
        let taking = if inner.home.pages().is_dir() {
            Taking::IntoPages(inner.home.incoming())
        } else {
            Taking::InMemory(Vec::new())
        };
        Ok(ShardStage { held: None, taking })
    }

    fn restore(&mut self, stage: ShardStage, at: Index) -> io::Result<()> {
        let held = stage
            .held
            .filter(|held| held.applied == at)
            .ok_or_else(|| io::Error::other(DecodeError::Invalid))?;
        let mut inner = self.0.write();
        match stage.taking {
            Taking::InMemory(chunks) => {
                let assembled = ShardState::assemble(chunks.iter().map(Vec::as_slice))
                    .map_err(io::Error::other)?;
                inner.held = held.clone();
                inner.install(assembled).map_err(Error::into_io)?;
                let imprint = Imprint::of(&inner.state);
                let mut stored = inner.snapshots.lock();
                let drafted = stored.dir.draft(&held, chunks.iter().map(Ok))?;
                let imaged = stored.store(drafted, (at, imprint));
                drop(stored);
                imaged.map(drop)
            }
            Taking::Pages(staging) => {
                let staged = staging.finish().map_err(Error::into_io)?;
                inner
                    .take_staged(&held, staged.dir())
                    .map_err(Error::into_io)
            }
            Taking::IntoPages(_) => Err(io::Error::other(DecodeError::Truncated)),
        }
    }
}

/// An image of a shard's state, taken outside the replica's lock: the
/// state is held at a version, whose keys writes after it forget nothing
/// of, and cut a chunk at a time, each under the state's lock, so the
/// replica goes on applying meanwhile.
#[derive(Debug)]
pub(crate) struct ShardImaging {
    machine: ShardMachine,
    /// A copy of its state in memory, when it keeps its keys there alone.
    shared: Option<Frozen>,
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
        let Self { machine, shared } = self;
        if let Some(Frozen { state, held }) = shared {
            return machine.store_image((&held, Imprint::of(&state)), cut(&state));
        }
        // A split while it cuts starts it again, after the split.
        let says = |inner: &Inner| {
            let (held, meta) = meta_of(&inner.held);
            ((held, Imprint::of(&inner.state)), meta)
        };
        let ((held, imprint), taken) = ShardStateOn::cut(|| machine.0.write(), says)
            .map_err(|error| Error::from(error).into_io())?;
        match taken {
            Taken::Chunks(chunks) => {
                machine.store_image((&held, imprint), chunks.into_iter().map(Ok))
            }
            Taken::Checkpoint(checkpoint) => {
                machine.nursery().sown_through(held.applied)?;
                // The pages hold it durably: a stored image is older.
                let snapshots = Arc::clone(&machine.0.read().snapshots);
                snapshots
                    .lock()
                    .remove(held.applied, imprint)
                    .map_err(Error::into_io)?;
                let pieces = Pieces::checkpoint(&checkpoint, &mut |_| ())?;
                let (_, meta) = meta_of(&held);
                Ok(Imaged::At(held.applied, ShardImage { meta, pieces }))
            }
            other => Err(io::Error::other(format!("{other:?}"))),
        }
    }
}

/// An image of a shard's state: what [`Held`] says, then the state's
/// chunks.
#[derive(Debug)]
pub(crate) struct ShardImage {
    meta: Vec<u8>,
    pieces: Pieces,
}

impl Image for ShardImage {
    fn count(&self) -> u32 {
        u32::try_from(self.pieces.count().saturating_add(1)).unwrap_or(u32::MAX)
    }

    fn chunk(&self, index: u32) -> io::Result<Option<Vec<u8>>> {
        let Some(at) = usize::try_from(index).ok() else {
            return Ok(None);
        };
        at.checked_sub(1).map_or_else(
            || Ok(Some(self.meta.clone())),
            |part| self.pieces.part(part),
        )
    }
}

/// A leader's image, as it comes in.
#[derive(Debug)]
pub(crate) struct ShardStage {
    /// What the image says, from its first chunk.
    held: Option<Held>,
    taking: Taking,
}

/// Where the chunks of the state go.
#[derive(Debug)]
enum Taking {
    /// Into memory.
    InMemory(Vec<Vec<u8>>),
    /// Into new pages in this directory, once the meta is in.
    IntoPages(std::path::PathBuf),
    /// Into these new pages.
    Pages(Box<Staging<Held>>),
}

impl Stage for ShardStage {
    fn put(&mut self, chunk: &[u8]) -> io::Result<()> {
        if self.held.is_none() {
            let mut reader = Reader::new(chunk);
            let held = Held::read(&mut reader).map_err(io::Error::other)?;
            reader.finish().map_err(io::Error::other)?;
            if let Taking::IntoPages(dir) = &self.taking {
                let staging = Staging::open(dir.clone(), held.clone()).map_err(Error::into_io)?;
                self.taking = Taking::Pages(Box::new(staging));
            }
            self.held = Some(held);
            return Ok(());
        }
        match &mut self.taking {
            Taking::InMemory(chunks) => {
                chunks.push(chunk.to_vec());
                Ok(())
            }
            Taking::Pages(staging) => staging.take(chunk).map_err(Error::into_io),
            Taking::IntoPages(_) => Err(io::Error::other(DecodeError::Invalid)),
        }
    }
}

#[cfg(test)]
mod tests;
