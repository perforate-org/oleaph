//! The state of one shard: its keys, and what it is.

use std::borrow::Cow;
use std::convert::Infallible;
use std::io;
use std::iter;
use std::num::{NonZeroU64, NonZeroUsize};
use std::ops::{ControlFlow, DerefMut, RangeInclusive};
use std::path::Path;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_graph::{
    Answer, Change, Checking, Checkpointed, Deed, Drafted, EdgeIntent, EdgeIntents, Effect,
    Error as GraphError, Keeping, Made, PAGE, Partitions, Past, Removal, Spots, StoredError, Swap,
    Tract, Vgp, Writing,
};
use oleaph_storage::group::{beside, holds_partitions, partitions};
use oleaph_storage::{
    Abort, Adopted, AnyMedium, Call, Chance, Checkpoints, Coming, Command, Cut, Deadline, Entered,
    Fielded, Footprint, Freezing, Gathered, Gathering, Gathers, Hand, Handing, Housing, InMemory,
    Interpreted, Keys, KvStateOn, Lanes, Layering, Medium, Memory, Modules, Noted, Notes, Outcome,
    PagedCheckpoint, PagedError, PagesError, Passage, Piece, Refresh, Restrata, Returning, Shelf,
    Shelved, Shelving, Spans, Stratified, Stretch, Sure as _, TreeError, Trials, Tried, TxnId,
    Uncut, Unhanded, Version, Way, WriteBatch, Writers,
};

/// How many pages of its graph a state lets go of while it is held: writing
/// them takes a fraction of a millisecond.
const SHED_STEP: usize = 64;

/// How many pages of its graph are told where a new checkpoint has them while
/// the state is held: that takes a fraction of a millisecond.
const REST_STEP: usize = 4096;

/// Whether a write would apply to a shard's state as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Admission {
    /// It would.
    Applies,
    /// A key is outside the shard's span.
    Misrouted,
    /// A transaction across shards prepared here holds a key.
    Locked,
    /// Only the apps installed on the shard may write it.
    Guarded,
}

/// A shard's state as the newest checkpoint of the pages its keys are
/// kept in held it: what a snapshot of a replica that keeps them in pages
/// sends, a chunk at a time, while the state goes on.
pub type ShardCheckpoint = ShardStateOn<PagedCheckpoint>;

mod begun;
mod cursor;
mod mark;
mod work;

pub use self::begun::{Begun, Unheld};
use self::begun::{BesideKeys, PagedKeys, Start};
use self::cursor::{Cursor, PAGES, paged};
pub use self::mark::{Mark, Marked};
use self::work::{Paging, Work};
use crate::manifest::Manifest;
use crate::reading::Reading;
use crate::shard::{Halves, Shard, Split};
use crate::sketch::Sketch;

/// What applying an entry to a shard did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// A command applied, or aborted, as [`oleaph_storage::KvState::apply`] decided.
    Data(Outcome),
    /// The shard split: it is now the left half, and the right half is a
    /// new shard.
    Split(Halves),
    /// The entry does not fit the shard as it is now: a command touches a
    /// key outside its span, or a split names another epoch or a key not
    /// strictly inside it, or a command has a form that the shard's level
    /// does not. Nothing changed; this is the shard as it is, for
    /// the sender to route again.
    Misrouted(Shard),
    /// A split found a transaction across shards prepared and not decided
    /// yet, whose keys could straddle the halves. Nothing changed; the
    /// split may apply once the transaction is decided.
    Locked,
}

/// How much of a graph written afresh a command writes, by the vertices and
/// edges looked at: about a millisecond of it, however large the graph is.
const WRITTEN: u32 = 1 << 14;

/// The partitions that are those of `shard`, a run for each of its spans that
/// has some.
fn cover(shard: &Shard) -> Vec<Tract> {
    let runs = shard.keys().iter().filter_map(|span| partitions(&span));
    runs.filter_map(|vgps| Tract::new(*vgps.start(), *vgps.end()))
        .collect()
}

/// Why a split did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsplit {
    /// It does not fit the shard as it is now, see [`Shard::split`].
    Misfit(Shard),
    /// A transaction across shards is prepared and not decided yet, or there
    /// is no room to cut its graph.
    Locked,
}

/// A state taken to be sent: see [`ShardStateOn::cut`].
#[derive(Debug)]
#[non_exhaustive]
pub enum Taken {
    /// Cut into chunks, each with its mark, the head first.
    Chunks(Vec<Marked>),
    /// As a checkpoint of the pages its keys are kept in holds it.
    Checkpoint(Box<ShardCheckpoint>),
}

/// Why a state was not opened from its keys: see [`ShardStateOn::open`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unopened<E> {
    /// The medium failed.
    #[error("the medium failed")]
    Medium(#[source] E),
    /// The checkpoint of the keys does not decode.
    #[error(transparent)]
    Damaged(#[from] DecodeError),
    /// The checkpoint of the keys cannot be read.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// The graph beside them does not open.
    #[error("the graph kept beside the keys does not open")]
    Graph(#[from] io::Error),
}

/// What [`ShardStateOn::open`] opens: the meta of what it opened as of,
/// the state, and, when that is the keys' checkpoint, the state as the
/// checkpoint holds it.
pub type Opened<T, M> = (T, ShardStateOn<M>, Option<Box<ShardCheckpoint>>);

impl From<Unsplit> for Applied {
    fn from(unsplit: Unsplit) -> Self {
        match unsplit {
            Unsplit::Misfit(shard) => Self::Misrouted(shard),
            Unsplit::Locked => Self::Locked,
        }
    }
}

/// One shard's state: the [`Shard`] it is, the [`KvStateOn`] of its
/// keys and the [`Partitions`] of its graph.
///
/// Like a key-value state, it changes only by applying entries in order,
/// and every replica that applies the same entries holds the same state.
/// The span is checked as each entry applies, not as it is proposed, so a
/// command that was routed before a split and applies after it is
/// refused alike everywhere.
///
/// It keeps its keys on a [`Medium`]: [`ShardState`] in memory. Its graph
/// is in memory, in pages that a copy shares, and is sent in chunks of
/// them after the keys.
#[derive(Debug, Clone)]
pub struct ShardStateOn<M> {
    shard: Shard,
    kv: KvStateOn<M>,
    graph: Partitions,
    /// How the graph was since this replica has held it.
    past: Past,
}

impl<M: PartialEq> PartialEq for ShardStateOn<M> {
    /// Whether they are the same state, whatever each still remembers of
    /// how its graph was.
    fn eq(&self, other: &Self) -> bool {
        self.shard == other.shard && self.kv == other.kv && self.graph == other.graph
    }
}

impl<M: Eq> Eq for ShardStateOn<M> {}

/// One shard's state in memory.
pub type ShardState = ShardStateOn<Memory>;

/// One shard's state whose keys are in fields on disk, but for those
/// changed since, or in memory alone.
pub type FieldedShard = ShardStateOn<Fielded>;

impl<'s, M> From<&'s ShardStateOn<M>> for Reading<'s, M> {
    /// What a read sees of `state`.
    fn from(state: &'s ShardStateOn<M>) -> Self {
        Self::new(&state.shard, &state.kv, (&state.graph, &state.past))
    }
}

impl<M: Housing> Housing for ShardStateOn<M> {
    fn house(&mut self, dir: &Path) -> Result<(), PagedError> {
        self.kv.house(dir)
    }

    fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        self.kv.extent(first, last)
    }

    fn shelving(&mut self) -> Option<Shelving> {
        self.kv.shelving()
    }

    fn shelved(&mut self, shelved: &Shelved) {
        self.kv.shelved(shelved);
    }

    fn tidy(&mut self, kept: &[&Shelf]) -> Result<(), PagedError> {
        self.kv.tidy(kept)
    }
}

impl<M: Gathers> Gathers for ShardStateOn<M> {
    fn changed(&self) -> Footprint {
        self.kv.changed()
    }

    fn waiting(&self) -> usize {
        self.kv.waiting()
    }

    fn gathering(&self) -> Option<Gathering> {
        self.kv.gathering()
    }

    fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        self.kv.install(gathered)
    }
}

impl ShardStateOn<AnyMedium> {
    /// A copy as it is now, that shares its keys, see [`KvStateOn::share`],
    /// and the pages of its graph.
    #[must_use]
    pub fn share(&self) -> Self {
        self.on(self.kv.share())
    }

    /// The same, for keys in memory alone: what a snapshot of them is cut
    /// from; see [`KvStateOn::share_in_memory`].
    #[must_use]
    pub fn share_in_memory(&self) -> Option<Self> {
        Some(self.on(self.kv.share_in_memory()?))
    }

    /// Whether its keys and its graph have pages, which its snapshots are
    /// checkpoints of.
    #[must_use]
    pub const fn has_pages(&self) -> bool {
        self.kv.has_pages()
    }

    /// Goes on now that `from`, the directory of its pages, was moved to `to`.
    /// No page is being written meanwhile. One without pages stays as it is.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        if let Some(mut checkpoints) = self.kv.checkpoints() {
            checkpoints.moved(from, to);
        }
    }

    /// A copy of all but its keys, over `kv`, a copy of them.
    fn on(&self, kv: KvStateOn<AnyMedium>) -> Self {
        Self {
            shard: self.shard.clone(),
            kv,
            graph: self.graph.clone(),
            past: self.past.clone(),
        }
    }
}

impl<M: Medium + Default> Default for ShardStateOn<M> {
    fn default() -> Self {
        Self::new(Shard::first(), KvStateOn::default())
    }
}

impl<M: Keys> ShardStateOn<M> {
    /// The same state on another medium, as [`KvStateOn::into_medium`]
    /// says.
    pub fn into_medium<N: From<M>>(self) -> ShardStateOn<N> {
        ShardStateOn {
            shard: self.shard,
            kv: self.kv.into_medium(),
            graph: self.graph,
            past: self.past,
        }
    }

    /// The state of `head`, as [`ShardStateOn::head`] wrote it, over `keys`,
    /// which hold its keys, with the graph of `pages`, as
    /// [`ShardStateOn::pages`] cut it.
    ///
    /// # Errors
    ///
    /// When the head or a chunk of the pages does not decode, or the pages
    /// end early.
    pub fn over<'c>(
        keys: M,
        head: &[u8],
        pages: impl IntoIterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut state = Self::reopen(&mut Reader::new(head), keys)?;
        for chunk in pages {
            let framed = chunk.strip_prefix(PAGES.as_slice());
            let _mark = state.take_pages(framed.ok_or(DecodeError::Invalid)?, Checking::Whole)?;
        }
        if state.graph.is_assembling() {
            return Err(DecodeError::Truncated);
        }
        Ok(state)
    }

    /// The state of `head`, as [`ShardStateOn::head`] wrote it, over `keys`,
    /// which hold its keys, with the graph `graph`.
    ///
    /// # Errors
    ///
    /// When the head does not decode.
    pub fn beside(keys: M, head: &[u8], graph: Partitions) -> Result<Self, DecodeError> {
        let mut state = Self::reopen(&mut Reader::new(head), keys)?;
        state.hold_graph(graph);
        Ok(state)
    }

    /// The chunks of its graph's pages, those [`ShardState::chunks_after`]
    /// cuts after the keys.
    pub fn pages(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.pages_after(None).map(|(chunk, _)| chunk)
    }

    /// The shard `shard` holding `kv`, and no graph.
    #[must_use]
    pub fn new(shard: Shard, kv: KvStateOn<M>) -> Self {
        let mut graph = Partitions::default();
        graph.cover(cover(&shard));
        Self {
            shard,
            past: Past::since(kv.version().get()),
            kv,
            graph,
        }
    }

    /// Has `graph` be its graph.
    fn hold_graph(&mut self, graph: Partitions) {
        self.graph = graph;
        self.graph.cover(cover(&self.shard));
    }

    /// Has it be the state of `shard`, and its graph have the partitions that
    /// are its.
    fn go_on_as(&mut self, shard: Shard) {
        self.graph.cover(cover(&shard));
        self.shard = shard;
    }

    /// The same state, as that of `shard`, which holds the same keys: of
    /// another space, say, that starts from this one's.
    #[must_use]
    pub fn renamed(self, shard: Shard) -> Option<Self> {
        (self.shard.keys() == shard.keys()).then_some(Self { shard, ..self })
    }

    /// A copy in memory, wherever this one keeps its keys, that shares the
    /// pages of its graph.
    ///
    /// # Errors
    ///
    /// When the medium fails to read a key.
    pub fn to_memory(&self) -> Result<ShardState, M::Error> {
        let mut copy = ShardStateOn::new(self.shard.clone(), self.kv.to_memory()?);
        copy.hold_graph(self.graph.clone());
        Ok(copy)
    }

    /// This state, which gets the bodies of its apps from `source`: see
    /// [`KvStateOn::reading_from`].
    #[must_use]
    pub fn reading_from(self, source: Arc<dyn Modules>) -> Self {
        let kv = self.kv.reading_from(source);
        Self { kv, ..self }
    }

    /// What the shard is.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// Its keys.
    #[must_use]
    pub const fn kv(&self) -> &KvStateOn<M> {
        &self.kv
    }

    /// Its graph.
    #[must_use]
    pub const fn graph(&self) -> &Partitions {
        &self.graph
    }

    /// Whether a write of `batch` would apply to the state as it is now:
    /// not when a key is outside the shard's span, when a transaction
    /// across shards prepared here holds one, nor when only apps may write
    /// the shard. Only an entry that splits the shard, prepares a
    /// transaction or installs apps changes that.
    #[must_use]
    pub fn admits(&self, batch: &WriteBatch) -> Admission {
        if !batch.fits(self.shard.keys()) {
            Admission::Misrouted
        } else if self.kv.writers() == Writers::Apps {
            Admission::Guarded
        } else if self.kv.blocks(batch).is_some() {
            Admission::Locked
        } else {
            Admission::Applies
        }
    }

    /// Applies `command` at `version`, which must be above the state's
    /// version, if everything it touches is in the shard's span.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply(&mut self, version: Version, command: Command) -> Result<Applied, M::Error>
    where
        M: Medium,
    {
        self.apply_noting(version, self.kv.now(), command, |_| {})
    }

    /// What `command`, which touches keys outside the shard's span, comes
    /// to: a call may deliver a message the shard took before, across
    /// shards or before it split.
    fn misrouted(&self, command: &Command) -> Applied {
        let recalled = self.kv.recalled(command).map(Applied::Data);
        recalled.unwrap_or_else(|| Applied::Misrouted(self.shard.clone()))
    }

    /// Applies `command` as [`ShardState::apply`] does, at `moment` on
    /// the clock the shard's commands carry, telling `noted` of every key
    /// whose versions it changes, as
    /// [`oleaph_storage::KvState::apply_noting`] does.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply_noting(
        &mut self,
        version: Version,
        moment: Deadline,
        command: Command,
        noted: impl FnMut(Noted<'_>),
    ) -> Result<Applied, M::Error>
    where
        M: Medium,
    {
        self.apply_drawing((version, moment), (command, Chance::Call), noted)
    }

    /// Applies `command` as [`ShardState::apply_noting`] does: the random values
    /// that a call draws are made of `chance`.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply_drawing(
        &mut self,
        stamp: (Version, Deadline),
        (command, chance): (Command, Chance),
        mut noted: impl FnMut(Noted<'_>),
    ) -> Result<Applied, M::Error>
    where
        M: Medium,
    {
        let applied = self.apply_tried(stamp, (command, None, chance), &mut noted)?;
        self.forget_owed(noted)?;
        Ok(applied)
    }

    /// Forgets the versions of its keys that no read can see any more, as
    /// [`oleaph_storage::KvState::forget_owed`] does.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn forget_owed(&mut self, noted: impl FnMut(Noted<'_>)) -> Result<(), M::Error>
    where
        M: Medium,
    {
        self.kv.forget_owed(noted)
    }

    /// Applies `command` as [`ShardState::apply_noting`] does, but owes
    /// what it is to forget of the keys the command does not write until
    /// [`ShardState::forget_owed`].
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply_owing(
        &mut self,
        stamp: (Version, Deadline),
        command: Command,
        noted: impl FnMut(Noted<'_>),
    ) -> Result<Applied, M::Error>
    where
        M: Medium,
    {
        self.apply_tried(stamp, (command, None, Chance::Call), noted)
    }

    /// Applies `command` as [`ShardState::apply_owing`] does: a call that was
    /// `tried` ([`ShardState::try_call`]) does not run again if that still
    /// tells what it comes to, and the random values that a call draws are made
    /// of `chance`.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply_tried(
        &mut self,
        stamp: (Version, Deadline),
        (command, tried, chance): (Command, Option<Tried>, Chance),
        mut noted: impl FnMut(Noted<'_>),
    ) -> Result<Applied, M::Error>
    where
        M: Medium,
    {
        let version = stamp.0;
        if !command.fits(self.shard.space(), self.shard.keys()) {
            return Ok(self.misrouted(&command));
        }
        // A call of an app's HTTP handler reaches what its grants open here.
        let command = if let Command::Call(call) = &command
            && let Cow::Owned(opened) = self.kv.opened(call, self.shard.keys())
        {
            Command::Call(opened)
        } else {
            command
        };
        if let Some(abort) = self.refuses(&command)? {
            // Nothing changes, but the clock moves on to the command's.
            let _moved: Outcome = self.kv.apply_owing(stamp, Command::Tick, noted)?;
            return Ok(Applied::Data(Outcome::Aborted(abort)));
        }
        let expected = self.expected();
        let work = self.work(&command);
        // The keys move to the version, then the graph changes at it.
        let (work, outcome) = if runs_apps(&command) {
            let promised = self.promised().copied().collect();
            let mut sketch = Sketch::new((self.shard.keys(), &self.graph), promised, version);
            let ran =
                self.kv
                    .apply_tried(stamp, (command, tried, chance), &mut sketch, &mut noted)?;
            (work.drafted(sketch.into_drafted()), ran)
        } else {
            let outcome = self.kv.apply_owing(stamp, command, &mut noted)?;
            (work, outcome)
        };
        if let (Work::Hands(handing, _), Outcome::Decided(at)) = (&work, &outcome) {
            self.change_hands(at.version(), handing);
        } else if self.expected() != expected {
            // It was dropped, and what was staged with it.
            self.graph.turn_back();
        }
        let mut touched = |vgp| noted(Noted::Partition(vgp));
        Ok(Applied::Data(match (work, outcome) {
            (Work::Change(asked), Outcome::Committed(at)) => {
                // A change that failed took back what it made, but may have
                // left a bare ghost: its partitions are noted either way.
                asked.vgps().for_each(&mut touched);
                let answer = self.change(at, &asked, &mut noted);
                Outcome::Graphed { at, answer }
            }
            (Work::Edges(edges), Outcome::Decided(at)) => {
                edges.vgps().for_each(touched);
                self.carry_out(at.version(), &edges, &mut noted);
                Outcome::Decided(at)
            }
            (Work::Whole(drafted, edges), Outcome::Decided(at)) => {
                // The numbers of the vertices it adds, then all it changes.
                let _numbered = drafted.adopt_into(&mut self.graph);
                edges.vgps().for_each(touched);
                self.carry_out(at.version(), &edges, &mut noted);
                Outcome::Decided(at)
            }
            (Work::Edges(edges), outcome @ Outcome::Aborted(Abort::RolledBack(_))) => {
                self.give_up(&edges, touched);
                outcome
            }
            (Work::Pages(paging), Outcome::Committed(at)) => {
                self.page(paging, touched);
                Outcome::Committed(at)
            }
            (Work::Hands(handing, adding), Outcome::Decided(at)) => {
                // One that went is no partition of the shard's to tell of.
                let came = self.graph.held().map(Tract::first);
                let came = came.filter(|vgp| handing.span().contains(&beside(*vgp)));
                came.for_each(&mut touched);
                self.give_up_dropped(&adding, touched);
                Outcome::Decided(at)
            }
            (Work::Drafted(drafted), outcome @ Outcome::Prepared { .. }) => {
                // The numbers kept for the vertices its part adds.
                drafted.vgps().for_each(touched);
                let _unchanged = drafted.adopt_into(&mut self.graph);
                outcome
            }
            (Work::Drafted(drafted), outcome) => {
                // One that failed or aborted made nothing of it.
                let made = if let Outcome::Called {
                    at,
                    reply: Interpreted::Replied(_),
                    ..
                } = &outcome
                {
                    Some(at.version())
                } else if let Outcome::Committed(at) = &outcome {
                    // An app was set up.
                    Some(*at)
                } else {
                    None
                };
                if let Some(at) = made.filter(|_| !drafted.is_empty()) {
                    drafted.vgps().for_each(touched);
                    self.adopt(at, *drafted, &mut noted);
                }
                outcome
            }
            (_, outcome) => outcome,
        }))
    }

    /// Runs `call` in `trials`, those of the calls that run before their turn
    /// on the keys of this shard ([`KvStateOn::trials`]): `None` when what it
    /// comes to is not to be told before.
    pub fn try_call(&self, trials: &Trials<&KvStateOn<M>>, call: &Call) -> Option<Tried>
    where
        M: Medium + Sync,
        KvStateOn<M>: Sync,
    {
        let fits = call.fits(self.shard.keys());
        fits.then(|| trials.try_call(call, self.shard.keys()))
            .flatten()
    }

    /// Applies what is `coming`, commands [of keys](Command::is_of_keys) and
    /// calls that [may](ShardState::may_apart), each at its version, which grow
    /// from above the state's, and at `moment`, in up to `hands` threads: to
    /// the same end as [`ShardState::apply_owing`] of each in turn. It is
    /// `None`, and nothing changed, when one of the calls strayed, see
    /// [`KvStateOn::apply_tried_apart`].
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply_apart<N: Notes>(
        &mut self,
        moment: Deadline,
        coming: Vec<(Version, Coming)>,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<Option<Vec<Applied>>, M::Error>
    where
        M: Lanes + Clone,
    {
        let mut applied = Vec::with_capacity(coming.len());
        let mut own = Vec::with_capacity(coming.len());
        for (version, one) in coming {
            let fits = |command: &Command| command.fits(self.shard.space(), self.shard.keys());
            let strayed = one.command().filter(|command| !fits(command));
            let strayed = strayed.map(|command| self.misrouted(command));
            if strayed.is_none() {
                own.push((version, one));
            }
            applied.push(strayed);
        }
        let outcomes = self.kv.apply_tried_apart(moment, own, hands, notes)?;
        Ok(outcomes.map(|outcomes| {
            let mut outcomes = outcomes.into_iter().map(Applied::Data);
            let applied = applied.into_iter();
            applied
                .filter_map(|one| one.or_else(|| outcomes.next()))
                .collect()
        }))
    }

    /// Whether `call`, which was `tried`, may apply beside others as
    /// [`ShardState::apply_apart`] does, whatever those before it do, if calls
    /// are to draw of the chance in their turn.
    pub fn may_apart(&self, call: &Call, tried: (&Tried, Chance)) -> bool
    where
        M: Lanes,
    {
        let opened = self.kv.opened(call, self.shard.keys());
        call.fits(self.shard.keys()) && self.kv.may_apart(&opened, tried)
    }

    /// Forgets versions as [`ShardState::forget_owed`] does, in up to `hands`
    /// threads.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn forget_apart<N: Notes>(
        &mut self,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<(), M::Error>
    where
        M: Lanes,
    {
        self.kv.forget_apart(hands, notes)
    }

    /// What `command` changes in the graph, if it applies.
    fn work(&self, command: &Command) -> Work {
        if let Command::Graph(change) = command {
            Work::Change(change.clone())
        } else if let Command::Decide(decide) = command
            && let Some(held) = self.kv.prepared(decide.id())
        {
            let part = held.part();
            part.hands().map_or_else(
                || Work::Edges(part.edges().clone()),
                |handing| Work::Hands(handing.clone(), self.adding()),
            )
        } else if let Command::Whole(whole) = command
            && self.kv.is_new(whole.prepare())
        {
            Work::Edges(whole.prepare().part().edges().clone())
        } else if let Command::Hand(Hand::Stage(_, Piece::Pages(pages))) = command {
            Work::Pages(Paging::Stage(pages.clone()))
        } else if let Command::Hand(Hand::Apart(passage)) = command {
            Work::Pages(Paging::Apart(passage.span().clone()))
        } else if *command == Command::Hand(Hand::Sweep) {
            Work::Pages(Paging::Write)
        } else {
            Work::Nothing
        }
    }

    /// What the clock of the shard's keys will show once `command` applies
    /// at `moment` ([`KvStateOn::now_after`]): what it shows now when the
    /// command is not the shard's.
    #[must_use]
    pub fn now_after(&self, moment: Deadline, command: &Command) -> Deadline {
        if command.fits(self.shard.space(), self.shard.keys()) {
            self.kv.now_after(moment, command)
        } else {
            self.kv.now()
        }
    }

    /// The handover that brings the span on its way in, if one is.
    fn expected(&self) -> Option<TxnId> {
        self.kv.moving().arrival().map(Passage::id)
    }

    /// Gives the span of `handing` away, or takes it, at `version`: the
    /// keys are where they go already.
    fn change_hands(&mut self, version: Version, handing: &Handing) {
        let span = handing.span();
        // Checked as the part was prepared: the shard has a next epoch, and
        // nothing changed what it holds since.
        let after = match handing.way() {
            Way::Give => self.shard.giving(span),
            Way::Take => self.shard.taking(span),
        };
        self.go_on_as(after.unwrap_or_else(|| self.shard.clone()));
        if handing.way() == Way::Give {
            if let Some(vgps) = partitions(span) {
                // The part named what they hold, so no graph has others too:
                // none is to be made.
                self.graph.release(&vgps).unwrap_or_default();
            }
        } else {
            self.graph.land();
            self.past = Past::since(version.get());
        }
    }

    /// Makes `paging`, telling `touched` where.
    fn page(&mut self, paging: Paging, mut touched: impl FnMut(Vgp)) {
        match paging {
            Paging::Stage(pages) => {
                // Checked as the command was let through.
                let staged = self.graph.stage(&pages);
                staged.into_iter().map(Tract::first).for_each(touched);
            }
            Paging::Apart(span) => {
                if let Some(vgps) = partitions(&span) {
                    // One there is no room for is tried again.
                    self.graph.cut_out(&vgps).unwrap_or_default();
                    self.write_on(&vgps, &mut touched);
                }
            }
            Paging::Write => self.write_on(&Tract::EVERY.vgps(), touched),
        }
    }

    /// Goes a little further with a graph written afresh that has some of
    /// `vgps`, if there is one, telling `touched` of it.
    fn write_on(&mut self, vgps: &RangeInclusive<Vgp>, mut touched: impl FnMut(Vgp)) {
        let writing = self.graph.writing().find(|tract| tract.overlaps(vgps));
        if let Some(first) = writing.map(Tract::first) {
            // Only a graph that is damaged does not go on.
            let _writing: Option<Writing> = self.graph.write(first, WRITTEN).ok();
            touched(first);
        }
    }

    /// Why the shard does not take its part `handing` as things stand: it
    /// does not hold, or did not stage, what the part says.
    fn unhanded(&self, handing: &Handing) -> Result<Option<Unhanded>, M::Error> {
        let span = handing.span();
        let (after, lands) = match handing.way() {
            Way::Give => (self.shard.giving(span), true),
            Way::Take => (self.shard.taking(span), self.graph.can_land()),
        };
        if after.is_none() {
            return Ok(Some(Unhanded::Unfit));
        }
        let holds = Manifest::of((&self.kv, &self.graph), span)?;
        let holds = holds.ok().flatten();
        let alike = holds.is_some_and(|manifest| manifest.contents() == handing.contents());
        Ok((!(lands && alike)).then_some(Unhanded::Unlike))
    }

    /// Why the shard does not take `command` as things stand: a part
    /// prepared here is in the way of the change it makes to the graph, or
    /// it stages or hands over what the shard does not find as it says.
    ///
    /// What a part of a transaction reads and changes of the graph is looked
    /// at as it is prepared, see [`Sketch`].
    fn refuses(&self, command: &Command) -> Result<Option<Abort>, M::Error> {
        if let Command::Graph(change) = command {
            return Ok(self.blocks(change));
        }
        if let Command::Hand(Hand::Stage(_, Piece::Pages(pages))) = command {
            let tract = self.graph.can_stage(pages);
            let arrival = self.kv.moving().arrival();
            let expected = tract.zip(arrival).is_some_and(|(tract, arrival)| {
                holds_partitions(&Spans::from(arrival.span()), &tract.vgps())
            });
            return Ok((!expected).then(|| Unhanded::Unexpected.into()));
        }
        let Command::Prepare(prepare) = command else {
            return Ok(None);
        };
        if !self.kv.is_new(prepare) {
            return Ok(None);
        }
        if let Some(handing) = prepare.part().hands()
            && let Some(why) = self.unhanded(handing)?
        {
            return Ok(Some(why.into()));
        }
        Ok(None)
    }

    /// What a part prepared here has in the way of `change`.
    fn blocks(&self, change: &Change) -> Option<Abort> {
        // One the graph refuses to remove changes nothing.
        let removal = if let Change::RemoveNode(vertex) = change {
            self.graph.removal_of(*vertex).ok()
        } else {
            None
        };
        let beyond = removal.iter().flat_map(Removal::vgps);
        let shut = change
            .vgps()
            .chain(beyond)
            .find_map(|vgp| self.kv.shuts(&beside(vgp)));
        shut.or_else(|| self.kv.blocks_addition(change))
            .or_else(|| {
                let changes = EdgeIntents::of(change);
                let changes = changes.or_else(|| removal.map(EdgeIntents::from))?;
                self.kv.blocks_edges(&changes)
            })
    }

    /// The parts prepared here that add vertices.
    fn adding(&self) -> Vec<(TxnId, EdgeIntents)> {
        let parts = self.kv.pending();
        let parts = parts.map(|prepare| (prepare.id(), prepare.part().edges()));
        parts
            .filter(|(_, edges)| edges.additions().next().is_some())
            .map(|(id, edges)| (id, edges.clone()))
            .collect()
    }

    /// The changes to edges of the parts prepared here.
    fn promised(&self) -> impl Iterator<Item = &EdgeIntent> {
        self.kv
            .pending()
            .flat_map(|prepare| prepare.part().edges().iter())
    }

    /// Makes `change` to the graph, unless it is of an edge that takes the
    /// room of one promised, or carries a value of another type.
    fn change_graph(&mut self, change: &Change) -> Result<Effect, GraphError> {
        let promised: Vec<EdgeIntent> = self.promised().copied().collect();
        self.graph.make_beside(change, &promised)
    }

    /// Keeps that this was `made` of the graph at `version`, and tells `noted`.
    fn made(past: &mut Past, version: Version, made: Made<'_>, noted: &mut impl FnMut(Noted<'_>)) {
        past.note(version.get(), made);
        noted(Noted::Graphed(made));
    }

    /// Applies `change` to the graph at `version`, telling `noted` of it and of
    /// each partition it changed that it does not name: what it answers.
    fn change(
        &mut self,
        version: Version,
        change: &Change,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Answer {
        let changed = self.change_graph(change);
        if let Ok(effect) = &changed {
            Self::made(&mut self.past, version, Made::change(change, effect), noted);
            effect.vgps().for_each(|vgp| noted(Noted::Partition(vgp)));
        }
        let answer = Answer::from(changed.map(|effect| effect.applied()));
        self.past.forget(self.kv.horizon().get());
        answer
    }

    /// Where in the graph what applied past `version` shows; `None` when this
    /// replica does not know all of it.
    #[must_use]
    pub fn touched(&self, version: Version) -> Option<impl Iterator<Item = Spots>> {
        self.past.spots(&self.graph, version.get())
    }

    /// What the versions past `version` did to the graph, in an order to do it
    /// in elsewhere; `None` when this replica does not know all of it.
    #[must_use]
    pub fn deeds(&self, version: Version) -> Option<Vec<Deed>> {
        self.past.deeds(&self.graph, version.get())
    }

    /// Takes in what a call made of the graph, at `version`, telling `noted`.
    fn adopt(&mut self, version: Version, drafted: Drafted, noted: &mut impl FnMut(Noted<'_>)) {
        for (change, effect) in drafted.adopt_into(&mut self.graph) {
            Self::made(
                &mut self.past,
                version,
                Made::change(&change, &effect),
                noted,
            );
        }
        self.past.forget(self.kv.horizon().get());
    }

    /// Carries out `edges`, of a part that committed, at `version`, telling
    /// `noted` what it does.
    fn carry_out(
        &mut self,
        version: Version,
        edges: &EdgeIntents,
        noted: &mut impl FnMut(Noted<'_>),
    ) {
        for vertex in edges.additions() {
            // Its number was kept as the part was prepared.
            if let Ok(effect) = self.graph.fill(vertex) {
                let bare = Change::AddNode {
                    vgp: vertex.vgp(),
                    labels: Vec::new(),
                };
                Self::made(&mut self.past, version, Made::change(&bare, &effect), noted);
            }
        }
        for removal in edges.removals() {
            // Checked as the part was prepared too.
            if let Ok(effect) = self.graph.remove(removal) {
                Self::made(&mut self.past, version, Made::removal(&effect), noted);
            }
        }
        // Checked as the part was prepared, with room for each edge beside
        // every one promised, and nothing in its way since: only a graph that
        // is damaged refuses one now.
        let past = &mut self.past;
        self.graph.carry_out_edges(edges, |edge, effect| {
            Self::made(past, version, Made::edge(edge, effect), noted);
        });
        for owned in edges.owned() {
            // Checked as the part was prepared too.
            if let Ok(effect) = self.graph.make(owned) {
                Self::made(&mut self.past, version, Made::change(owned, &effect), noted);
            }
        }
        self.past.forget(self.kv.horizon().get());
    }

    /// Gives up the numbers kept for the parts of `adding` not prepared here
    /// any more, telling `touched` where.
    fn give_up_dropped(&mut self, adding: &[(TxnId, EdgeIntents)], mut touched: impl FnMut(Vgp)) {
        for (id, edges) in adding {
            if self.kv.prepared(*id).is_none() {
                self.give_up(edges, &mut touched);
            }
        }
    }

    /// Gives up the numbers kept for the vertices `edges`, of a part that
    /// aborted, would have added, telling `touched` where.
    fn give_up(&mut self, edges: &EdgeIntents, mut touched: impl FnMut(Vgp)) {
        for vertex in edges.additions() {
            touched(vertex.vgp());
            // Only a graph that is damaged lost one.
            self.graph.give_up(vertex).unwrap_or_default();
        }
    }

    /// As [`KvStateOn::inherit`].
    pub(crate) fn inherit(&mut self, giver: &Self)
    where
        M: Medium,
    {
        self.kv.inherit(&giver.kv);
    }

    /// Splits the shard as `split` asks: this state keeps the left half
    /// and the right half comes back, at the same version, on `into`, which
    /// keeps no keys.
    ///
    /// The inner error is when the split does not apply to this shard as it
    /// is now, see [`Shard::split`], or a transaction across shards is
    /// prepared here; nothing changes.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::split_off`] says.
    pub fn split(
        &mut self,
        split: &Split,
        into: M,
    ) -> Result<Result<(Halves, Self), Unsplit>, M::Error>
    where
        M: Medium,
    {
        self.split_onto(split, || Ok(into))
    }

    /// As [`Self::split`], on the medium that `into` makes, which is asked
    /// for only once nothing refuses the split: making it may touch what an
    /// earlier split made.
    ///
    /// # Errors
    ///
    /// When `into` fails, or the medium does.
    pub fn split_onto<E: From<M::Error>>(
        &mut self,
        split: &Split,
        into: impl FnOnce() -> Result<M, E>,
    ) -> Result<Result<(Halves, Self), Unsplit>, E>
    where
        M: Medium,
    {
        let Some(halves) = self.shard.split(split) else {
            return Ok(Err(Unsplit::Misfit(self.shard.clone())));
        };
        if self.kv.is_locked() || self.kv.moving().is_expecting() {
            return Ok(Err(Unsplit::Locked));
        }
        // A partition goes with the half that has the keys beside it.
        let first = cover(halves.right()).first().map(|run| run.first());
        if first.is_some_and(|first| self.graph.cut(first).is_err()) {
            return Ok(Err(Unsplit::Locked));
        }
        let into = into()?;
        self.graph.turn_back();
        let kv = self.kv.split_off(split.at(), into)?;
        let mut right = Self::new(halves.right().clone(), kv);
        if let Some(first) = first {
            // It is cut there, so nothing is to be made for it.
            right.hold_graph(self.graph.split_off(first).unwrap_or_default());
            right.past = self.past.split_off(first);
        }
        self.go_on_as(halves.left().clone());
        Ok(Ok((halves, right)))
    }

    /// The state in chunks, each cut as it is taken, so the state is
    /// never in memory whole: first its head, `shard | kv head` as
    /// [`Shard::encode`] and [`oleaph_storage::KvState::encode_head`] write
    /// them, then its keys as [`oleaph_storage::KvState::chunks`] cuts them
    /// by [`Cut::DEFAULT`], then its graph's pages, each chunk `0 u64 |`
    /// then as [`Partitions::chunk_after`] cuts it. A key range or a run of
    /// pages that does not change keeps its chunk, so a replica that holds
    /// an older state fetches only the chunks it lacks.
    ///
    /// They start from the head when `after` is `None`, else from the
    /// chunk after the one it ends. Each comes with its [`Mark`], to cut the
    /// chunks after it again. An error, when a key, a value or a lock is too
    /// long for its prefix or the medium fails, ends them.
    pub fn chunks_after(
        &self,
        after: Option<&Mark>,
    ) -> impl Iterator<Item = io::Result<Marked>> + '_ {
        // No more than it holds, whatever the marks say.
        let most = usize::try_from(self.most_chunks()).unwrap_or(usize::MAX);
        let mut after = Some(after.cloned());
        iter::from_fn(move || {
            let cut = self.chunk_in(after.take()?.as_ref(), None).transpose()?;
            after = cut.as_ref().ok().map(|(_, mark)| Some(mark.clone()));
            Some(cut)
        })
        .take(most)
    }

    /// The first chunk after `after`, or of all, with its mark: `None` when
    /// there is none before `until`, or the end. It ends there at the latest:
    /// but for that, it is the one [`Self::chunks_after`] cuts.
    ///
    /// # Errors
    ///
    /// When a key, a value or a lock is too long for its prefix or the medium
    /// fails.
    pub fn chunk_in(
        &self,
        after: Option<&Mark>,
        until: Option<&Mark>,
    ) -> io::Result<Option<Marked>> {
        let pages = match after {
            None => return Ok(Some((self.head()?, Mark::Head))),
            Some(Mark::Pages(mark)) => Some(*mark),
            Some(Mark::Keys) => None,
            Some(keys @ (Mark::Head | Mark::Key(_))) => {
                let span = (key_of(Some(keys)), key_of(until));
                if let Some((chunk, last)) = self.kv.chunk_after(Cut::DEFAULT, span)? {
                    return Ok(Some((chunk, Mark::Key(last))));
                }
                None
            }
        };
        let chunk = self.pages_after(pages).next();
        let chunk = chunk.map(|(chunk, mark)| (chunk, Mark::Pages(mark)));
        Ok(chunk.filter(|(_, mark)| until.is_none_or(|until| mark <= until)))
    }

    /// Up to `count` marks, in order, that part it into spans of about the same
    /// size, but none much smaller than `least` bytes; the graph's pages are a
    /// span of their own. It goes down the tree of the keys, and reads
    /// none of them.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn parts(&self, count: u64, least: NonZeroU64) -> Result<Vec<Mark>, M::Error> {
        let pages = (self.graph.chunk_count() > 0).then_some(Mark::Keys);
        let keys = self.kv.footprint()?.bytes();
        let most = count.saturating_sub(u64::from(pages.is_some()));
        let spans = keys
            .checked_div(least.get())
            .unwrap_or(0)
            .clamp(1, most.saturating_add(1));
        let each = keys.div_ceil(spans.max(1)).max(1);
        let mut parts = Vec::new();
        for part in 1..spans {
            let key = self.kv.reaching(each.saturating_mul(part))?;
            parts.extend(key.map(|key| Mark::Key(key.into_owned())));
        }
        parts.dedup();
        parts.extend(pages);
        Ok(parts)
    }

    /// The chunks of the graph's pages alone, after `after`, as
    /// [`ShardStateOn::chunks_after`] cuts them after the keys.
    fn pages_after(
        &self,
        mut after: Option<oleaph_graph::Mark>,
    ) -> impl Iterator<Item = (Vec<u8>, oleaph_graph::Mark)> + '_ {
        // No more than the graph holds, whatever the marks say.
        let most = usize::try_from(self.graph.chunk_count()).unwrap_or(usize::MAX);
        iter::from_fn(move || {
            let (chunk, mark) = self.graph.chunk_after(after)?;
            after = Some(mark);
            Some((paged(&chunk), mark))
        })
        .take(most)
    }

    /// Takes the state as it is, to be sent while entries go on applying.
    ///
    /// When its keys are kept in pages, they are checkpointed, and the
    /// checkpoint is what comes back: a copy of what changed of the keys and
    /// `taken` go together under the lock that `lock` takes on what keeps
    /// the state; the copy goes into the pages outside it, which are set
    /// aside under it, written outside it, and made the newest checkpoint
    /// under it, so that entries apply meanwhile. Else the state is held
    /// as it is and cut into the chunks [`ShardState::chunks_after`] cuts, a
    /// chunk at a time, each under the lock alone, so entries apply
    /// between chunks; when the shard splits or the state is replaced
    /// meanwhile, it is held and cut again.
    ///
    /// `taken` runs under the lock each time the state is taken. The first
    /// of what it returns comes back with the state; the second begins
    /// the checkpoint's meta, and the head of the chunks ends it, as
    /// [`ShardStateOn::open`] reads it. Where it returns `None`, the state is
    /// not to be taken as it is, nothing of it is, and `None` comes back.
    ///
    /// # Errors
    ///
    /// When a key, a value or a lock is too long for its prefix, or the
    /// pages fail to be checkpointed: what could not be written goes into the
    /// next one.
    pub fn cut<G, T>(
        mut lock: impl FnMut() -> G,
        mut taken: impl FnMut(&G::Target) -> Option<(T, Vec<u8>)>,
    ) -> Result<Option<(T, Taken)>, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        loop {
            let mut guard = lock();
            let Some((kept, meta)) = taken(&guard) else {
                return Ok(None);
            };
            let begun = guard.as_mut().begin_cut(meta)?;
            drop(guard);
            if let Some(whole) = Self::finish_cut(&mut lock, begun)? {
                return Ok(Some((kept, whole)));
            }
        }
    }

    /// Begins to take the state as it is now, as [`ShardStateOn::cut`] does
    /// under the lock, for [`ShardStateOn::finish_cut`] to go on with. `meta`
    /// begins the checkpoint's meta. No other begins until that is done.
    ///
    /// # Errors
    ///
    /// As [`ShardStateOn::cut`].
    pub fn begin_cut(&mut self, meta: Vec<u8>) -> Result<Begun, Unheld>
    where
        M: Medium,
    {
        let most = self.most_chunks();
        let start = self.start(meta)?;
        Ok(Begun::new(start, most))
    }

    /// The state as it was when `begun`, taken outside the lock that `lock`
    /// takes while entries go on applying. `None` when it was split or
    /// replaced since.
    ///
    /// # Errors
    ///
    /// As [`ShardStateOn::cut`].
    pub fn finish_cut<G>(mut lock: impl FnMut() -> G, begun: Begun) -> Result<Option<Taken>, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let (start, most) = begun.into_parts();
        Ok(match start {
            Start::Paged(keys, beside) => {
                Self::paged(&mut lock, keys, *beside)?.map(Taken::Checkpoint)
            }
            Start::Held(cursor) => Self::chunks(&mut lock, *cursor, most)?.map(Taken::Chunks),
        })
    }

    /// The checkpoint of `keys` and `beside`: the keys go into the pages outside the
    /// lock that `lock` takes. `None` when the state was split or replaced
    /// before they had.
    ///
    /// # Errors
    ///
    /// When the pages cannot keep a key, or fail to be checkpointed.
    fn paged<G>(
        lock: &mut impl FnMut() -> G,
        keys: PagedKeys,
        beside: BesideKeys,
    ) -> Result<Option<Box<ShardStateOn<PagedCheckpoint>>>, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let freezing = match keys {
            PagedKeys::Frozen(freezing) => *freezing,
            PagedKeys::Refreshing(refresh) => {
                let Some(freezing) = Self::refreshed(lock, *refresh, &beside)? else {
                    return Ok(None);
                };
                freezing
            }
        };
        let checkpoint = Self::checkpoint(lock, freezing, beside)?;
        Ok(Some(Box::new(checkpoint)))
    }

    /// The pages with what `refresh` puts into them, set aside to be written
    /// with `beside`. `None` when the state was split or replaced before.
    ///
    /// What the pages were before is let go of outside the lock.
    ///
    /// # Errors
    ///
    /// When the pages cannot keep a key, or be set aside.
    fn refreshed<G>(
        lock: &mut impl FnMut() -> G,
        refresh: Refresh,
        beside: &BesideKeys,
    ) -> Result<Option<Freezing>, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let mut refreshed = refresh.run().map_err(io::Error::other)?;
        loop {
            let mut guard = lock();
            let kv = &mut guard.as_mut().kv;
            let adopted = kv.adopt(refreshed).map_err(io::Error::other)?;
            let freezing = match &adopted {
                Adopted::Taken(_) => Some(beside.freeze(kv)?),
                Adopted::Behind(_) | Adopted::Stale(_) => None,
            };
            drop(guard);
            match adopted {
                Adopted::Behind(trailing) => refreshed = trailing.run(),
                Adopted::Taken(_) | Adopted::Stale(_) => return Ok(freezing),
            }
        }
    }

    /// Every chunk from `cursor` on, at most `most`, cut as
    /// [`Self::drain`] does. `None` when the state must be held again
    /// first.
    fn chunks<G>(
        lock: &mut impl FnMut() -> G,
        cursor: Cursor,
        most: u64,
    ) -> io::Result<Option<Vec<Marked>>>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let mut chunks = Vec::new();
        let drained = Self::drain(cursor, lock, most, |chunk| {
            chunks.push(chunk);
            Ok(())
        })?;
        Ok(drained.is_break().then_some(chunks))
    }

    /// Gives the chunks [`ShardState::chunks_after`] cuts of the state as it
    /// is to `put`, one at a time, while entries go on applying, wherever
    /// its keys are kept: unlike [`ShardStateOn::cut`] it checkpoints no
    /// pages, and holds one chunk in memory.
    ///
    /// `taken` runs under the lock as the state is held; `put` gets what it
    /// gave with each chunk, outside the lock, and it comes back at the
    /// end. When the shard splits or the state is replaced meanwhile, both
    /// begin again.
    ///
    /// # Errors
    ///
    /// When a key, a value or a lock is too long for its prefix, the medium
    /// fails, or `put` does.
    pub fn copy<G, T>(
        mut lock: impl FnMut() -> G,
        mut taken: impl FnMut(&G::Target) -> T,
        mut put: impl FnMut(&mut T, Vec<u8>) -> io::Result<()>,
    ) -> io::Result<T>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        loop {
            let mut guard = lock();
            let mut kept = taken(&guard);
            let most = guard.as_mut().most_chunks();
            let cursor = guard.as_mut().hold()?;
            drop(guard);
            let drained = Self::drain(cursor, &mut lock, most, |(chunk, _)| put(&mut kept, chunk))?;
            if drained.is_break() {
                return Ok(kept);
            }
        }
    }

    /// Cuts every chunk from `cursor` on, at most `most`, each under the
    /// lock `lock` takes alone, and gives it to `put` outside:
    /// [`ControlFlow::Break`] after the last, and
    /// [`ControlFlow::Continue`] when the state must be held again first.
    fn drain<G>(
        mut cursor: Cursor,
        lock: &mut impl FnMut() -> G,
        most: u64,
        mut put: impl FnMut(Marked) -> io::Result<()>,
    ) -> io::Result<ControlFlow<()>>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        for _ in 0..most {
            let chunk = lock().as_mut().next_chunk(&mut cursor);
            match chunk {
                Ok(Some(chunk)) => put(chunk)?,
                Ok(None) => return Ok(ControlFlow::Break(())),
                Err(Uncut::Moved) => return Ok(ControlFlow::Continue(())),
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::Error::other("the chunks of a state did not end"))
    }

    /// The chunk `cursor` is at: see [`Cursor::next_chunk`].
    fn next_chunk(&mut self, cursor: &mut Cursor) -> Result<Option<Marked>, Uncut>
    where
        M: Medium,
    {
        cursor.next_chunk(&self.shard, &mut self.kv)
    }

    /// How many chunks the state is cut into at most: its head, one a key,
    /// its graph's pages, and the end.
    fn most_chunks(&self) -> u64 {
        self.kv
            .most_chunks()
            .saturating_add(self.graph.chunk_count())
            .saturating_add(2)
    }

    /// Starts taking the state as it is: holds it, or when its keys are
    /// kept in pages takes what a checkpoint of them needs, whose meta is
    /// `meta`, what follows from its keys and the head.
    ///
    /// # Errors
    ///
    /// When a lock is too long for its prefix, or the last checkpoint
    /// frozen was never made the newest: [`PagesError::Stale`].
    fn start(&mut self, mut meta: Vec<u8>) -> Result<Start, Unheld>
    where
        M: Medium,
    {
        if self.kv.checkpoints().is_none() {
            return Ok(Start::Held(Box::new(self.hold()?)));
        }
        let mut found = Vec::new();
        self.kv.encode_found(&mut found)?;
        put_bytes(&mut meta, &found)?;
        let head = self.head()?;
        meta.extend_from_slice(&head);
        let graph = self.graph.clone();
        let beside = BesideKeys::new(meta, head, graph);
        let keys = match self.kv.refresh() {
            Some(refresh) => PagedKeys::Refreshing(Box::new(refresh)),
            None => PagedKeys::Frozen(Box::new(beside.freeze(&mut self.kv)?)),
        };
        Ok(Start::Paged(keys, Box::new(beside)))
    }

    /// Writes `freezing` and makes it the newest checkpoint, durably, then
    /// holds it as the state whose head is `head`. Folds the pages' files once
    /// enough piled up. The lock that `lock` takes is held for what is told
    /// the state alone, and never while a file is written.
    ///
    /// # Errors
    ///
    /// When the files cannot be written, or the checkpoint does not open as
    /// a state; or when its graph does not open again. What was not written
    /// goes into the next checkpoint.
    fn checkpoint<G>(
        lock: &mut impl FnMut() -> G,
        freezing: Freezing,
        beside: BesideKeys,
    ) -> Result<ShardCheckpoint, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let (keys, resting) = Self::written(lock, freezing).inspect_err(|_| {
            if let Some(mut checkpoints) = lock().as_mut().kv.checkpoints() {
                checkpoints.thaw();
            }
        })?;
        let (head, mut graph) = beside.into_state();
        // Who reads the checkpoint reads each page once, from its files.
        resting.rest_alone(&mut graph)?;
        Self::rest(lock, resting)?;
        let mut checkpoint = ShardStateOn::reopen(&mut Reader::new(&head), keys)?;
        checkpoint.hold_graph(graph);
        Self::fold(lock)?;
        Ok(checkpoint)
    }

    /// Writes `freezing` and makes it the newest checkpoint: its keys, and
    /// the pages of its graph.
    ///
    /// # Errors
    ///
    /// When a file cannot be written: the checkpoint is then to be thawed.
    fn written<G>(
        lock: &mut impl FnMut() -> G,
        freezing: Freezing,
    ) -> Result<(PagedCheckpoint, Checkpointed), Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let written = freezing.write()?;
        let naming = Self::checkpoints(lock, |now| now.naming(written))?;
        let named = naming.write()?;
        let told = Self::checkpoints(lock, |now| Ok((now.named(named)?, now.resting())));
        let (parting, resting) = told?;
        let parted = parting.write()?;
        Self::checkpoints(lock, |now| now.parted(parted))?;
        let keys = lock().as_mut().kv.checkpointed_keys()?;
        Ok((keys.ok_or(PagesError::Stale)?, resting))
    }

    /// Merges the files of its pages, if enough piled up.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written, or its graph does not open
    /// again.
    fn fold<G>(lock: &mut impl FnMut() -> G) -> Result<(), Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let Some(merging) = Self::checkpoints(lock, |now| Ok(now.merging()))? else {
            return Ok(());
        };
        let merged = merging.write()?;
        let folding = Self::checkpoints(lock, |now| now.folding(merged))?;
        let folded = folding.write()?;
        let told = Self::checkpoints(lock, |now| Ok((now.folded(folded)?, now.resting())));
        let (unlisted, resting) = told?;
        unlisted.remove()?;
        Self::rest(lock, resting)
    }

    /// Has the pages of its graph be found in the files `resting` holds open,
    /// a few at a time under the lock.
    ///
    /// # Errors
    ///
    /// When the graph does not open again.
    fn rest<G>(lock: &mut impl FnMut() -> G, mut resting: Checkpointed) -> Result<(), Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        while resting
            .rest_some(&mut lock().as_mut().graph, REST_STEP)?
            .is_continue()
        {}
        Ok(())
    }

    /// Tells the checkpoints of its pages something, under the lock alone.
    ///
    /// # Errors
    ///
    /// When it has none any more, or `tell` fails.
    fn checkpoints<G, T>(
        lock: &mut impl FnMut() -> G,
        tell: impl FnOnce(&mut Checkpoints<'_>) -> Result<T, StoredError>,
    ) -> Result<T, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let mut guard = lock();
        let mut checkpoints = guard.as_mut().kv.checkpoints().ok_or(PagesError::Stale)?;
        Ok(tell(&mut checkpoints)?)
    }

    /// The state whose head chunk is the rest of `head`, over `keys` that
    /// kept its keys: a checkpoint of them, as of that head.
    ///
    /// # Errors
    ///
    /// When the head does not decode, or holds more.
    fn reopen(head: &mut Reader<'_>, keys: M) -> Result<Self, DecodeError> {
        let shard = Shard::decode(head)?;
        let kv = KvStateOn::reopen(head, keys)?;
        let rest = std::mem::replace(head, Reader::new(&[]));
        rest.finish()?;
        Ok(Self::new(shard, kv))
    }

    /// The state whose keys are kept in `keys`: as of their checkpoint,
    /// when they have one and `fresh` finds its meta, as `read` reads it,
    /// as new as `start`'s, with the checkpoint held, to be sent as it
    /// is; else `start`, put in them.
    ///
    /// # Errors
    ///
    /// When the checkpoint cannot be read or does not decode, or `keys`
    /// cannot keep `start`.
    pub fn open<T>(
        keys: M,
        start: (T, ShardState),
        read: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
        fresh: impl FnOnce(&T, &T) -> bool,
    ) -> Result<Opened<T, M>, Unopened<M::Error>>
    where
        M: Medium,
    {
        let (meta, state) = start;
        let Some(checkpoint) = keys.checkpointed().map(<[u8]>::to_vec) else {
            return Self::refilled(keys, meta, state);
        };
        let mut head = Reader::new(&checkpoint);
        let kept = read(&mut head)?;
        if !fresh(&kept, &meta) {
            return Self::refilled(keys, meta, state);
        }
        let found = head.bytes()?;
        let tail = head.rest();
        let mut keys = keys;
        let graph = keys.read_graph().map_err(Unopened::Medium)?;
        let mut graph = graph.unwrap_or_default();
        let mut resting = graph.clone();
        if let Some(checkpoints) = keys.checkpoints() {
            checkpoints.resting().rest(&mut graph)?;
            checkpoints.resting().rest_alone(&mut resting)?;
        }
        let pinned = keys
            .checkpointed_keys()?
            .map(|pinned| {
                let mut pinned =
                    ShardStateOn::reopen(&mut Reader::new(tail), PagedCheckpoint::new(pinned))?;
                pinned.hold_graph(resting);
                Ok::<_, DecodeError>(Box::new(pinned))
            })
            .transpose()?;
        let mut opened = Self::reopen(&mut Reader::new(tail), keys)?;
        opened.kv.remember(&mut Reader::new(found))?;
        opened.hold_graph(graph);
        Ok((kept, opened, pinned))
    }

    /// `state` as of `meta`, its keys kept in `keys`.
    fn refilled<T>(keys: M, meta: T, state: ShardState) -> Result<Opened<T, M>, Unopened<M::Error>>
    where
        M: Medium,
    {
        let kv = KvStateOn::on(keys, state.kv.retention());
        let mut kept = Self::new(state.shard.clone(), kv);
        kept.refill(state).map_err(Unopened::Medium)?;
        Ok((meta, kept, None))
    }

    /// Holds the state as it is now, to be cut a chunk at a time by
    /// [`Cursor::next_chunk`] while entries go on applying: the same chunks
    /// [`ShardState::chunks_after`] cuts now. The state keeps what a read of
    /// this version sees until the last chunk is cut, the shard splits or
    /// the state is held again.
    ///
    /// # Errors
    ///
    /// When a lock is too long for its prefix.
    fn hold(&mut self) -> io::Result<Cursor>
    where
        M: Medium,
    {
        let head = self.head()?;
        Ok(Cursor::hold(&self.shard, head, &mut self.kv, &self.graph))
    }

    /// Moves keys a step towards where `layering` says they go, as
    /// [`KvStateOn::restrata`] does.
    ///
    /// # Errors
    ///
    /// When the medium fails; the keys then read as they did.
    pub fn restrata(&mut self, layering: Layering<'_>) -> Result<Restrata, M::Error>
    where
        M: Stratified,
    {
        self.kv.restrata(layering)
    }

    /// The keys that memory is to hold next, as [`KvStateOn::returning`] gives
    /// them.
    pub fn returning(&mut self, layering: Layering<'_>) -> Option<Returning>
    where
        M: Stratified,
    {
        self.kv.returning(layering)
    }

    /// Has memory hold what was read ahead, as [`KvStateOn::enter`] does.
    pub fn enter(&mut self, stretch: Stretch) -> Entered
    where
        M: Stratified,
    {
        self.kv.enter(stretch)
    }

    /// How many bytes of its graph it holds in memory.
    #[must_use]
    pub fn graph_in_memory(&self) -> u64 {
        self.graph.resident()
    }

    /// Lets go from memory of pages of the graph of the state that `lock`
    /// guards, of those not looked at since the last call, until they take no
    /// more than `room` bytes: they go to `swap`, and come back once they are
    /// looked at. It locks the state anew for each few of them, and reads as
    /// before.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    pub fn shed_graph<G>(
        mut lock: impl FnMut() -> G,
        (swap, room): (&Arc<Swap>, u64),
    ) -> io::Result<()>
    where
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        // Reads at the same time take some back: it takes no more steps for
        // those.
        let over = lock().as_mut().graph_in_memory().saturating_sub(room);
        let pages = over.div_ceil(u64::try_from(PAGE).unwrap_or(u64::MAX));
        for _ in 0..pages.div_ceil(u64::try_from(SHED_STEP).unwrap_or(u64::MAX)) {
            let shed = lock().as_mut().graph.shed(swap, room, SHED_STEP)?;
            if shed == 0 {
                break;
            }
        }
        Ok(())
    }

    /// How many bytes it holds in memory: see [`KvStateOn::in_memory`].
    pub fn in_memory(&self) -> InMemory
    where
        M: Stratified,
    {
        self.kv.in_memory()
    }

    /// The head chunk, the first [`ShardState::chunks_after`] cuts: `shard | kv
    /// head`.
    ///
    /// # Errors
    ///
    /// When a lock is too long for its prefix.
    pub fn head(&self) -> io::Result<Vec<u8>> {
        let mut head = Vec::new();
        self.shard.encode(&mut head)?;
        self.kv.encode_head(&mut head)?;
        Ok(head)
    }

    /// Takes what `state` holds in place of what this one does, on this
    /// one's medium: a snapshot's state, into a store; see
    /// [`KvStateOn::refill`].
    ///
    /// # Errors
    ///
    /// When the medium fails.
    fn refill(&mut self, state: ShardState) -> Result<(), M::Error>
    where
        M: Medium,
    {
        self.kv.refill(state.kv)?;
        self.shard = state.shard;
        self.graph = state.graph;
        self.past = Past::since(self.kv.version().get());
        Ok(())
    }

    /// Puts a state back together from its chunks in order, as
    /// [`ShardState::chunks_after`] cut them. Each chunk must be read whole.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when there is no head, as
    /// [`oleaph_storage::KvState::assemble`], and [`DecodeError::Invalid`] when a key, or a
    /// prepared transaction's part, lies outside the span.
    pub fn assemble<'c>(chunks: impl IntoIterator<Item = &'c [u8]>) -> Result<Self, DecodeError>
    where
        M: Medium<Error = Infallible> + Default,
    {
        Self::assembled(chunks, Checking::Whole)
    }

    /// As [`Self::assemble`], of chunks that this very software cut, and that
    /// a checksum says are as they were: its graph is not checked whole
    /// again, which takes several times as long as the rest.
    ///
    /// # Errors
    ///
    /// Those of [`Self::assemble`].
    pub fn assemble_kept(
        chunks: impl IntoIterator<Item = impl AsRef<[u8]>>,
    ) -> Result<Self, DecodeError>
    where
        M: Medium<Error = Infallible> + Default,
    {
        Self::assembled(chunks, Checking::Header)
    }

    /// The state of `chunks`, its graph checked as `checking` says.
    fn assembled(
        chunks: impl IntoIterator<Item = impl AsRef<[u8]>>,
        checking: Checking,
    ) -> Result<Self, DecodeError>
    where
        M: Medium<Error = Infallible> + Default,
    {
        let mut chunks = chunks.into_iter();
        let head = chunks.next().ok_or(DecodeError::Truncated)?;
        let mut state = Self::reopen(&mut Reader::new(head.as_ref()), M::default())?;
        let mut last = None;
        for chunk in chunks {
            last = Some(state.take(chunk.as_ref(), last.as_ref(), checking).sure()?);
        }
        if state.graph.is_assembling() {
            return Err(DecodeError::Truncated);
        }
        Ok(state)
    }

    /// Puts the chunk `chunk`, as [`ShardState::chunks_after`] cut it,
    /// into the state, past `after`, the mark of the chunk put in before
    /// it: a state put back together a chunk at a time, from one that
    /// holds its head alone, as [`ShardState::assemble`] does. Hands back
    /// its mark. A partition of the graph is put in once its last page is,
    /// opened and checked whole.
    ///
    /// # Errors
    ///
    /// The outer error when the medium fails. The inner one,
    /// [`DecodeError`], as [`KvStateOn::take_chunk`] and
    /// [`Partitions::take_chunk`], when a key lies outside the span
    /// or the shard does not hold a partition, or keys come after pages;
    /// the chunks it put in before stay.
    pub fn take_chunk(
        &mut self,
        chunk: &[u8],
        after: Option<&Mark>,
    ) -> Result<Result<Mark, DecodeError>, M::Error>
    where
        M: Medium,
    {
        self.take(chunk, after, Checking::Whole)
    }

    /// As [`Self::take_chunk`], a graph being checked as `checking` says.
    fn take(
        &mut self,
        chunk: &[u8],
        after: Option<&Mark>,
        checking: Checking,
    ) -> Result<Result<Mark, DecodeError>, M::Error>
    where
        M: Medium,
    {
        if let Some(pages) = chunk.strip_prefix(PAGES.as_slice()) {
            return Ok(self.take_pages(pages, checking).map(Mark::Pages));
        }
        let after = match after {
            None | Some(Mark::Head) => None,
            Some(Mark::Key(key)) => Some(key.as_slice()),
            Some(Mark::Keys | Mark::Pages(_)) => return Ok(Err(DecodeError::Invalid)),
        };
        let keys = match self.kv.take_chunk(Reader::new(chunk), after)? {
            Ok(keys) => keys,
            Err(error) => return Ok(Err(error)),
        };
        let (held, strays) = (self.shard.keys(), self.kv.moving().strays());
        let kept = |key| held.contains(key) || strays.contains(key);
        if !(kept(keys.start()) && kept(keys.end())) {
            return Ok(Err(DecodeError::Invalid));
        }
        Ok(Ok(Mark::Key(keys.into_inner().1)))
    }

    /// Puts the chunk `chunk` in after `after`, which ends at `end`, in place of
    /// the keys it has between them: the chunks of a state may come in any
    /// order, but for the graph's pages, which come in theirs. They come from
    /// one whose entries this state applies as they are, over a channel that
    /// lets nothing change them: as in [`Self::assemble_kept`], its graph is not
    /// checked whole again.
    ///
    /// # Errors
    ///
    /// Those of [`Self::take_chunk`], and [`DecodeError::Invalid`] when the
    /// chunk does not end at `end`.
    pub fn put_chunk(
        &mut self,
        (after, end): (&Mark, &Mark),
        chunk: &[u8],
    ) -> Result<Result<(), DecodeError>, M::Error>
    where
        M: Medium,
    {
        self.clear(after, Some(end))?;
        let taken = self.take(chunk, Some(after), Checking::Header)?;
        Ok(taken.and_then(|mark| (mark == *end).then_some(()).ok_or(DecodeError::Invalid)))
    }

    /// Removes the keys it has after `after` up to `until`, or to the last.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn clear(&mut self, after: &Mark, until: Option<&Mark>) -> Result<(), M::Error>
    where
        M: Medium,
    {
        match after {
            Mark::Head | Mark::Key(_) => self.kv.clear(key_of(Some(after)), key_of(until)),
            Mark::Keys | Mark::Pages(_) => Ok(()),
        }
    }

    /// Its keys under another head, one [`Self::head`] gave, of a version no
    /// older than its own; without a graph.
    ///
    /// # Errors
    ///
    /// When the head does not decode.
    pub fn under(self, head: &[u8]) -> Result<Self, DecodeError> {
        Self::beside(self.kv.into_keys(), head, Partitions::default())
    }

    /// Puts a chunk of the graph's pages in, as [`Self::take_chunk`] does.
    fn take_pages(
        &mut self,
        pages: &[u8],
        checking: Checking,
    ) -> Result<oleaph_graph::Mark, DecodeError> {
        let held = self.shard.keys();
        self.graph.take_chunk(pages, checking, |tract| {
            let vgps = tract.vgps();
            if holds_partitions(held, &vgps) {
                return Some(Keeping::Held);
            }
            let arriving = Spans::from(self.kv.moving().arrival()?.span());
            holds_partitions(&arriving, &vgps).then_some(Keeping::Arriving)
        })
    }
}

/// The key `mark` is at, if it is at one.
fn key_of(mark: Option<&Mark>) -> Option<&[u8]> {
    match mark {
        Some(Mark::Key(key)) => Some(key),
        None | Some(Mark::Head | Mark::Keys | Mark::Pages(_)) => None,
    }
}

/// Whether `command` may have an app run, which drafts changes of the graph.
const fn runs_apps(command: &Command) -> bool {
    matches!(
        command,
        Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Mailed(_)
            | Command::Prepare(_)
            | Command::Whole(_)
            | Command::Ahead(_)
    )
}

#[cfg(test)]
mod tests;
