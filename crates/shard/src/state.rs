//! The state of one shard: its keys, and what it is.

use std::borrow::Cow;
use std::convert::Infallible;
use std::io;
use std::ops::{ControlFlow, DerefMut};

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{
    Answer, Change, Drafted, EdgeIntent, EdgeIntents, Effect, Error as GraphError, Finding,
    GraphRead, Keeping, Partitions, Past, Removal, StoredError, Vgp,
};
use oleaph_storage::group::{Slot, Slots, holds_partition};
use oleaph_storage::{
    Abort, AnyMedium, Command, Cut, Deadline, Footprint, Freezing, Hand, Handing, Interpreted,
    Keys, KvStateOn, Layering, Medium, Memory, Noted, Outcome, PagedCheckpoint, PagesError,
    Passage, Piece, Restrata, Span, Spans, Stratified, Sure as _, TreeError, TxnId, Uncut,
    Unhanded, Unsettled, Version, Way, WriteBatch, Writers,
};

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

mod cursor;

use self::cursor::{Cursor, PAGES, paged};
use crate::manifest::Manifest;
use crate::shard::{Halves, Shard, Split};
use crate::sketch::{Look, Sketch};
use crate::weight::Weight;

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
    /// strictly inside it. Nothing changed; this is the shard as it is, for
    /// the sender to route again.
    Misrouted(Shard),
    /// A split found a transaction across shards prepared and not decided
    /// yet, whose keys could straddle the halves. Nothing changed; the
    /// split may apply once the transaction is decided.
    Locked,
}

/// What a command changes in the shard's graph, once its keys applied.
enum Work {
    /// Nothing.
    Nothing,
    /// What a command of the graph alone asks.
    Change(Change),
    /// What a part of a transaction across shards, decided now, holds.
    Edges(EdgeIntents),
    /// The span such a part gives away or takes, and the parts prepared
    /// here that add vertices: the decisions that come along may drop one.
    Hands(Handing, Vec<(TxnId, EdgeIntents)>),
    /// Pages of a partition on its way in.
    Stage(Vec<u8>),
    /// What a call made of the graph as it ran.
    Drafted(Box<Drafted>),
}

/// The partitions that go with the keys of `span`.
fn partitions_in(span: &Span) -> impl Iterator<Item = Vgp> + use<> {
    let slots = Slots::of(span);
    let numbers = slots.map(|slots| slots.first().get()..=slots.last().get());
    numbers.into_iter().flatten().map(Vgp::new)
}

/// Why a split did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsplit {
    /// It does not fit the shard as it is now, see [`Shard::split`].
    Misfit(Shard),
    /// A transaction across shards is prepared and not decided yet.
    Locked,
}

/// Why a state was not cut while entries went on applying: see
/// [`ShardStateOn::cut`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unheld {
    /// A key, value or lock is too long for its prefix.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The pages the keys are kept in were not checkpointed.
    #[error(transparent)]
    Pages(#[from] PagesError),
    /// Their checkpoint cannot be read.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// Their checkpoint's meta does not decode.
    #[error(transparent)]
    Damaged(#[from] DecodeError),
    /// The graph kept beside them was not checkpointed.
    #[error(transparent)]
    Graph(#[from] StoredError),
}

/// Where cutting a state into chunks got to, to cut the chunks after it:
/// see [`ShardStateOn::chunks_after`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mark {
    /// The last key of a chunk of keys.
    Key(Vec<u8>),
    /// The last page of a chunk of the graph's pages.
    Pages(oleaph_graph::Mark),
}

/// A state taken to be sent: see [`ShardStateOn::cut`].
#[derive(Debug)]
#[non_exhaustive]
pub enum Taken {
    /// Cut into chunks, the head first.
    Chunks(Vec<Vec<u8>>),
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
/// them after the keys. A replica that keeps its keys in pages does not
/// keep its graph across a restart yet.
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

/// What a read sees of a shard's state: the shard, its keys and its graph,
/// as they are while the read runs.
#[derive(Debug)]
pub struct Reading<'s, M> {
    shard: &'s Shard,
    kv: &'s KvStateOn<M>,
    graph: &'s Partitions,
    past: &'s Past,
}

impl<M> Clone for Reading<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Reading<'_, M> {}

impl<'s, M> From<&'s ShardStateOn<M>> for Reading<'s, M> {
    /// What a read sees of `state`.
    fn from(state: &'s ShardStateOn<M>) -> Self {
        Self {
            shard: &state.shard,
            kv: &state.kv,
            graph: &state.graph,
            past: &state.past,
        }
    }
}

impl<'s, M> Reading<'s, M> {
    /// The shard, whose keys tell what of its state it answers for: a read
    /// of any other may find what is left of a span the shard gave away,
    /// or the first of one on its way in.
    #[must_use]
    pub const fn shard(self) -> &'s Shard {
        self.shard
    }

    /// The shard's keys.
    #[must_use]
    pub const fn kv(self) -> &'s KvStateOn<M> {
        self.kv
    }

    /// The shard's graph.
    #[must_use]
    pub const fn graph(self) -> &'s Partitions {
        self.graph
    }

    /// Its graph for a call that is tried on it as it is now, and whose
    /// changes come to nothing.
    #[must_use]
    pub fn sketch(self) -> Sketch<'s>
    where
        M: Keys,
    {
        let graph = (self.shard.keys(), self.graph);
        Sketch::new(graph, Vec::new(), self.kv.version())
    }

    /// Its graph as of version `at`, for a call that only reads.
    #[must_use]
    pub const fn look(self, at: Version) -> Look<'s> {
        Look::new((self.shard.keys(), self.graph), self.past, at)
    }

    /// The bytes the shard takes, its keys and its graph.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn footprint(self) -> Result<Footprint, M::Error>
    where
        M: Medium,
    {
        Weight::of(self.kv, self.graph).footprint()
    }

    /// The key to split the shard at so that what it holds, its keys and
    /// its graph, is cut in two halves as nearly even as whole keys and
    /// partitions allow, as [`KvStateOn::middle`] cuts its keys. A partition
    /// stays with the keys of its slot. `None` when no split leaves both
    /// sides something.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn middle(self) -> Result<Option<Vec<u8>>, M::Error>
    where
        M: Medium,
    {
        Weight::of(self.kv, self.graph).middle()
    }

    /// Runs `read` in the graph as of `moment`, as
    /// [`KvStateOn::as_of`] reads the keys.
    ///
    /// # Errors
    ///
    /// The outer error as [`KvStateOn::as_of`] says, and
    /// [`Unsettled::Forgotten`] when this replica has not held the graph
    /// since `moment`: another may have. The inner one as
    /// [`Past::read`] says.
    pub fn graph_as_of(self, moment: Deadline, read: &GraphRead) -> Result<Finding, Unsettled>
    where
        M: Keys,
    {
        let view = self.kv.as_of(moment)?;
        if !self.past.reaches(view.at().get()) {
            return Err(Unsettled::Forgotten);
        }
        Ok(self
            .past
            .read(self.graph, read, |version| view.sees(Version::new(version))))
    }
}

impl ShardStateOn<AnyMedium> {
    /// A copy as it is now, that shares its keys if they are in memory
    /// alone, see [`KvStateOn::share`], and the pages of its graph.
    #[must_use]
    pub fn share(&self) -> Option<Self> {
        Some(Self {
            shard: self.shard.clone(),
            kv: self.kv.share()?,
            graph: self.graph.clone(),
            past: Past::since(self.kv.version().get()),
        })
    }
}

impl<M: Medium + Default> Default for ShardStateOn<M> {
    fn default() -> Self {
        Self::new(Shard::first(), KvStateOn::default())
    }
}

impl<M: Keys> ShardStateOn<M> {
    /// The shard `shard` holding `kv`, and no graph.
    #[must_use]
    pub fn new(shard: Shard, kv: KvStateOn<M>) -> Self {
        Self {
            shard,
            past: Past::since(kv.version().get()),
            kv,
            graph: Partitions::default(),
        }
    }

    /// A copy in memory, wherever this one keeps its keys, that shares the
    /// pages of its graph.
    ///
    /// # Errors
    ///
    /// When the medium fails to read a key.
    pub fn to_memory(&self) -> Result<ShardState, M::Error> {
        let mut copy = ShardStateOn::new(self.shard.clone(), self.kv.to_memory()?);
        copy.graph = self.graph.clone();
        Ok(copy)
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
        mut noted: impl FnMut(Noted<'_>),
    ) -> Result<Applied, M::Error>
    where
        M: Medium,
    {
        if !command.fits(self.shard.namespace(), self.shard.keys()) {
            return Ok(Applied::Misrouted(self.shard.clone()));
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
            let _moved: Outcome = self
                .kv
                .apply_noting(version, moment, Command::Tick, noted)?;
            return Ok(Applied::Data(Outcome::Aborted(abort)));
        }
        let expected = self.expected();
        // What the command changes in the graph, if it applies.
        let work = if let Command::Graph(change) = &command {
            Work::Change(change.clone())
        } else if let Command::Decide(decide) = &command
            && let Some(held) = self.kv.prepared(decide.id())
        {
            let part = held.part();
            part.hands().map_or_else(
                || Work::Edges(part.edges().clone()),
                |handing| Work::Hands(handing.clone(), self.adding()),
            )
        } else if let Command::Hand(Hand::Stage(_, Piece::Pages(pages))) = &command {
            Work::Stage(pages.clone())
        } else {
            Work::Nothing
        };
        // The keys move to the version, then the graph changes at it.
        let stamp = (version, moment);
        let (work, outcome) = if matches!(
            command,
            Command::Call(_) | Command::Outcalled(_) | Command::Prepare(_) | Command::Ahead(_)
        ) {
            let promised = self.promised().copied().collect();
            let mut sketch = Sketch::new((self.shard.keys(), &self.graph), promised, version);
            let ran = self
                .kv
                .apply_beside(stamp, command, &mut sketch, &mut noted)?;
            (Work::Drafted(Box::new(sketch.into_drafted())), ran)
        } else {
            let outcome = self.kv.apply_noting(version, moment, command, &mut noted)?;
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
            (Work::Change(change), Outcome::Committed(at)) => {
                // A change that failed took back what it made, but may have
                // left a bare ghost: its partitions are noted either way.
                change.vgps().for_each(&mut touched);
                let answer = self.change(at, &change, touched);
                Outcome::Graphed { at, answer }
            }
            (Work::Edges(edges), Outcome::Decided(at)) => {
                self.carry_out(at.version(), &edges);
                edges.vgps().for_each(touched);
                Outcome::Decided(at)
            }
            (Work::Edges(edges), outcome @ Outcome::Aborted(Abort::RolledBack(_))) => {
                self.give_up(&edges, touched);
                outcome
            }
            (Work::Stage(pages), Outcome::Committed(at)) => {
                // Checked as the command was let through.
                let staged = self.graph.stage(&pages);
                staged.into_iter().for_each(touched);
                Outcome::Committed(at)
            }
            (Work::Hands(handing, adding), Outcome::Decided(at)) => {
                partitions_in(handing.span()).for_each(&mut touched);
                self.give_up_dropped(&adding, touched);
                Outcome::Decided(at)
            }
            (Work::Drafted(drafted), outcome @ Outcome::Prepared(_)) => {
                // The numbers kept for the vertices its part adds.
                drafted.vgps().for_each(touched);
                let _unchanged = drafted.adopt_into(&mut self.graph);
                outcome
            }
            (Work::Drafted(drafted), outcome) => {
                // One that failed or aborted made nothing of it.
                if let Outcome::Called {
                    at,
                    reply: Interpreted::Replied(_),
                } = &outcome
                    && !drafted.is_empty()
                {
                    drafted.vgps().for_each(touched);
                    self.adopt(*at, *drafted);
                }
                outcome
            }
            (_, outcome) => outcome,
        }))
    }

    /// What the clock of the shard's keys will show once `command` applies
    /// at `moment` ([`KvStateOn::now_after`]): what it shows now when the
    /// command is not the shard's.
    #[must_use]
    pub fn now_after(&self, moment: Deadline, command: &Command) -> Deadline {
        if command.fits(self.shard.namespace(), self.shard.keys()) {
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
        self.shard = after.unwrap_or_else(|| self.shard.clone());
        if handing.way() == Way::Give {
            for vgp in partitions_in(span) {
                drop(self.graph.release(vgp));
            }
        } else {
            self.graph.land();
            self.past = Past::since(version.get());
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
        let alike = holds.is_ok_and(|manifest| manifest.contents() == handing.contents());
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
            let vgp = self.graph.can_stage(pages);
            let arrival = self.kv.moving().arrival();
            let expected = vgp
                .zip(arrival)
                .is_some_and(|(vgp, arrival)| holds_partition(&Spans::from(arrival.span()), vgp));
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
            .filter_map(|vgp| Slot::new(vgp.get()))
            .find_map(|slot| self.kv.shuts(&slot.start()));
        shut.or_else(|| {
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

    /// Applies `change` to the graph at `version`, telling `touched` each
    /// partition it changed that it does not name: what it answers.
    fn change(&mut self, version: Version, change: &Change, touched: impl FnMut(Vgp)) -> Answer {
        let changed = self.change_graph(change);
        if let Ok(effect) = &changed {
            self.past.note(version.get(), change, effect);
            effect.vgps().for_each(touched);
        }
        let answer = Answer::from(changed.map(|effect| effect.applied()));
        self.past.forget(self.kv.horizon().get());
        answer
    }

    /// Takes in what a call made of the graph, at `version`.
    fn adopt(&mut self, version: Version, drafted: Drafted) {
        for (change, effect) in drafted.adopt_into(&mut self.graph) {
            self.past.note(version.get(), &change, &effect);
        }
        self.past.forget(self.kv.horizon().get());
    }

    /// Carries out `edges`, of a part that committed, at `version`.
    fn carry_out(&mut self, version: Version, edges: &EdgeIntents) {
        for vertex in edges.additions() {
            // Its number was kept as the part was prepared.
            if let Ok(effect) = self.graph.fill(vertex) {
                let bare = Change::AddNode {
                    vgp: vertex.vgp(),
                    labels: Vec::new(),
                };
                self.past.note(version.get(), &bare, &effect);
            }
        }
        for removal in edges.removals() {
            // Checked as the part was prepared too.
            if let Ok(effect) = self.graph.remove(removal) {
                self.past.note_removal(version.get(), &effect);
            }
        }
        for edge in edges.iter() {
            // Checked as the part was prepared, with room for it beside every
            // edge promised, and nothing in its way since: only a graph that
            // is damaged refuses it now.
            if let Ok(effect) = self.graph.carry_out(edge) {
                self.past.note_edge(version.get(), edge, &effect);
            }
        }
        for owned in edges.owned() {
            // Checked as the part was prepared too.
            if let Ok(effect) = self.graph.make(owned) {
                self.past.note(version.get(), owned, &effect);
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
        let Some(halves) = self.shard.split(split) else {
            return Ok(Err(Unsplit::Misfit(self.shard.clone())));
        };
        if self.kv.is_locked() || self.kv.moving().is_expecting() {
            return Ok(Err(Unsplit::Locked));
        }
        self.graph.turn_back();
        let kv = self.kv.split_off(split.at(), into)?;
        // A partition goes with the half its slot's keys begin in.
        let (graph, past) = halves
            .right()
            .keys()
            .iter()
            .find_map(|span| Slots::of(&span))
            .map_or_else(
                || (Partitions::default(), Past::since(kv.version().get())),
                |slots| {
                    let first = Vgp::new(slots.first().get());
                    (self.graph.split_off(first), self.past.split_off(first))
                },
            );
        self.shard = halves.left().clone();
        let right = Self {
            shard: halves.right().clone(),
            kv,
            graph,
            past,
        };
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
    /// chunk after the one it ends. Each comes with its [`Mark`], `None`
    /// for the head, to cut the chunks after it again. An error, when a
    /// key, a value or a lock is too long for its prefix or the medium
    /// fails, ends them.
    pub fn chunks_after(
        &self,
        after: Option<&Mark>,
    ) -> impl Iterator<Item = io::Result<(Vec<u8>, Option<Mark>)>> + '_ {
        let head = after.is_none().then(|| self.head());
        let (mut last, pages) = match after {
            None => (Some(None), None),
            Some(Mark::Key(key)) => (Some(Some(key.clone())), None),
            Some(Mark::Pages(mark)) => (None, Some(*mark)),
        };
        // `last` is `None` once the keys are cut, or were before `after`.
        let keys = std::iter::from_fn(move || {
            let from = last.as_ref()?;
            match self.kv.chunk_after(Cut::DEFAULT, from.as_deref()) {
                Ok(Some((chunk, key))) => {
                    last = Some(Some(key.clone()));
                    Some(Ok((chunk, Some(Mark::Key(key)))))
                }
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            }
        });
        let most = usize::try_from(self.kv.most_chunks()).unwrap_or(usize::MAX);
        let graph = self
            .pages_after(pages)
            .map(|(chunk, mark)| Ok((chunk, Some(Mark::Pages(mark)))));
        head.map(|head| head.map(|head| (head, None)))
            .into_iter()
            .chain(keys.take(most))
            .chain(graph)
            .scan(false, |failed, chunk| {
                (!*failed).then(|| {
                    *failed = chunk.is_err();
                    chunk
                })
            })
    }

    /// The chunks of the graph's pages alone, after `after`, as
    /// [`ShardStateOn::chunks_after`] cuts them after the keys.
    fn pages_after(
        &self,
        mut after: Option<oleaph_graph::Mark>,
    ) -> impl Iterator<Item = (Vec<u8>, oleaph_graph::Mark)> + '_ {
        // No more than the graph holds, whatever the marks say.
        let most = usize::try_from(self.graph.chunk_count()).unwrap_or(usize::MAX);
        std::iter::from_fn(move || {
            let (chunk, mark) = self.graph.chunk_after(after)?;
            after = Some(mark);
            Some((paged(&chunk), mark))
        })
        .take(most)
    }

    /// Takes the state as it is, to be sent while entries go on applying.
    ///
    /// When its keys are kept in pages, they are checkpointed as of now,
    /// and the checkpoint is what comes back: the pages are written
    /// outside the lock that `lock` takes on what keeps the state, and
    /// the checkpoint is made the newest under it. Else the state is held
    /// as it is and cut into the chunks [`ShardState::chunks_after`] cuts, a
    /// chunk at a time, each under the lock alone, so entries apply
    /// between chunks; when the shard splits or the state is replaced
    /// meanwhile, it is held and cut again.
    ///
    /// `taken` runs under the lock each time the state is taken. The first
    /// of what it returns comes back with the state; the second begins
    /// the checkpoint's meta, and the head of the chunks ends it, as
    /// [`ShardStateOn::open`] reads it.
    ///
    /// # Errors
    ///
    /// When a key, a value or a lock is too long for its prefix, or the
    /// pages fail to be checkpointed: one that failed to be written stays
    /// frozen, and no later one counts until the keys are opened again.
    pub fn cut<G, T>(
        mut lock: impl FnMut() -> G,
        mut taken: impl FnMut(&G::Target) -> (T, Vec<u8>),
    ) -> Result<(T, Taken), Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        loop {
            let mut guard = lock();
            let (kept, meta) = taken(&guard);
            let most = guard.as_mut().most_chunks();
            let start = guard.as_mut().start(meta)?;
            drop(guard);
            let cursor = match start {
                Start::Frozen(freezing, head, graph) => {
                    let mut checkpoint = Self::checkpoint(&mut lock, freezing, &head)?;
                    checkpoint.graph = *graph;
                    return Ok((kept, Taken::Checkpoint(Box::new(checkpoint))));
                }
                Start::Held(cursor) => cursor,
            };
            let mut chunks = Vec::new();
            let keep = |chunk| {
                chunks.push(chunk);
                Ok(())
            };
            if Self::drain(cursor, &mut lock, most, keep)?.is_break() {
                return Ok((kept, Taken::Chunks(chunks)));
            }
        }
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
            let drained = Self::drain(cursor, &mut lock, most, |chunk| put(&mut kept, chunk))?;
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
        mut put: impl FnMut(Vec<u8>) -> io::Result<()>,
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
    fn next_chunk(&mut self, cursor: &mut Cursor) -> Result<Option<Vec<u8>>, Uncut>
    where
        M: Medium,
    {
        cursor.next_chunk(&self.shard, &mut self.kv)
    }

    /// How many chunks the state is cut into at most: its head, one a key,
    /// its graph's pages, and the end.
    fn most_chunks(&self) -> u64
    where
        M: Medium,
    {
        self.kv
            .most_chunks()
            .saturating_add(self.graph.chunk_count())
            .saturating_add(2)
    }

    /// Starts taking the state as it is: sets the pages of its keys
    /// aside, if they are kept in pages, as a checkpoint whose meta is
    /// `meta` then the head; else holds it.
    ///
    /// # Errors
    ///
    /// When a lock is too long for its prefix, or the last checkpoint
    /// frozen was never made the newest: [`PagesError::Stale`].
    fn start(&mut self, mut meta: Vec<u8>) -> Result<Start, Unheld>
    where
        M: Medium,
    {
        let head = self.head()?;
        let Some(mut checkpoints) = self.kv.checkpoints().map_err(io::Error::other)? else {
            return Ok(Start::Held(self.hold()?));
        };
        meta.extend_from_slice(&head);
        let freezing = checkpoints
            .freeze(meta, &self.graph)?
            .ok_or(PagesError::Stale)?;
        Ok(Start::Frozen(freezing, head, Box::new(self.graph.clone())))
    }

    /// Writes `freezing` outside the lock and makes it the newest
    /// checkpoint, durably, under the lock `lock` takes, then holds it as
    /// the state whose head is `head`. Folds the pages' files once enough
    /// piled up.
    ///
    /// # Errors
    ///
    /// When the pages cannot be written; the last checkpoint then stays
    /// the newest.
    fn checkpoint<G>(
        lock: &mut impl FnMut() -> G,
        freezing: Freezing,
        head: &[u8],
    ) -> Result<ShardCheckpoint, Unheld>
    where
        M: Medium,
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let written = freezing.write()?;
        let mut guard = lock();
        let kv = &mut guard.as_mut().kv;
        let mut checkpoints = kv
            .checkpoints()
            .map_err(io::Error::other)?
            .ok_or(PagesError::Stale)?;
        checkpoints.install(written)?;
        let merging = checkpoints.merging();
        let keys = kv.checkpointed_keys()?.ok_or(PagesError::Stale)?;
        drop(guard);
        let checkpoint = ShardStateOn::reopen(&mut Reader::new(head), keys)?;
        let Some(merging) = merging else {
            return Ok(checkpoint);
        };
        let merged = merging.write()?;
        let mut again = lock();
        if let Some(mut folding) = again.as_mut().kv.checkpoints().map_err(io::Error::other)? {
            folding.install_merge(merged)?;
        }
        drop(again);
        Ok(checkpoint)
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
        let tail = head.rest();
        let mut keys = keys;
        let graph = keys
            .read_graph()
            .map_err(Unopened::Medium)?
            .unwrap_or_default();
        let pinned = keys
            .checkpointed_keys()?
            .map(|pinned| {
                let mut pinned =
                    ShardStateOn::reopen(&mut Reader::new(tail), PagedCheckpoint::new(pinned))?;
                pinned.graph = graph.clone();
                Ok::<_, DecodeError>(Box::new(pinned))
            })
            .transpose()?;
        let mut opened = Self::reopen(&mut Reader::new(tail), keys)?;
        opened.graph = graph;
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
        let mut chunks = chunks.into_iter();
        let head = chunks.next().ok_or(DecodeError::Truncated)?;
        let mut state = Self::reopen(&mut Reader::new(head), M::default())?;
        let mut last = None;
        for chunk in chunks {
            last = Some(state.take_chunk(chunk, last.as_ref()).sure()?);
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
        if let Some(pages) = chunk.strip_prefix(PAGES.as_slice()) {
            return Ok(self.take_pages(pages).map(Mark::Pages));
        }
        let after = match after {
            None => None,
            Some(Mark::Key(key)) => Some(key.as_slice()),
            Some(Mark::Pages(_)) => return Ok(Err(DecodeError::Invalid)),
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

    /// Puts a chunk of the graph's pages in, as [`Self::take_chunk`] does.
    fn take_pages(&mut self, pages: &[u8]) -> Result<oleaph_graph::Mark, DecodeError> {
        let held = self.shard.keys();
        self.graph.take_chunk(pages, |vgp| {
            if holds_partition(held, vgp) {
                return Some(Keeping::Held);
            }
            let arriving = Spans::from(self.kv.moving().arrival()?.span());
            holds_partition(&arriving, vgp).then_some(Keeping::Arriving)
        })
    }
}

/// How taking a state began: see [`ShardStateOn::cut`].
#[derive(Debug)]
enum Start {
    /// Its pages set aside, with its head chunk and its graph as of then.
    Frozen(Freezing, Vec<u8>, Box<Partitions>),
    /// Held in memory, to be cut.
    Held(Cursor),
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_storage::Sure as _;
    use std::sync::Arc;

    use oleaph_storage::{
        Abort, AppName, Body, Call, Calling, Command, Deadline, Decide, Decision, Draft, End,
        Incoming, Install, Interpret, Interpreted, KvState, Language, Library, Lives, Memory,
        Method, Noted, Op, Outcome, Prepare, Primary, Response, Span, Stamp, TxnId, Uncut,
        Unsettled, Version, When, WriteBatch, Writers, interpret_with,
    };

    use lara_graph::{Direction, EdgeLabel};
    use oleaph_graph::{
        Answer, Applied as GraphApplied, Change, Ends, Found, GlobalVertexId, GraphRead, Neighbors,
        Vgp,
    };

    use super::{
        Admission, Applied, Cursor, Mark, Reading, ShardState, ShardStateOn, Taken, Unsplit,
    };
    use crate::id::{Epoch, NamespaceId, ShardId};
    use crate::shard::{Shard, Split};

    fn put(key: &str) -> Command {
        Command::Kv(WriteBatch::new().put(key, "v"))
    }

    /// `state` cut into chunks, from its head.
    fn chunks(state: &ShardState) -> Vec<Vec<u8>> {
        state
            .chunks_after(None)
            .map(|chunk| chunk.unwrap().0)
            .collect()
    }

    /// `state` cut into chunks and put back together.
    fn reassembled(state: &ShardState) -> Result<ShardState, DecodeError> {
        let chunks = chunks(state);
        ShardState::assemble(chunks.iter().map(Vec::as_slice))
    }

    /// The chunks of the state `cursor` holds, cut one at a time.
    /// Stops after the head and a chunk a key, so a cutter that never ends
    /// does not fill memory.
    fn cut_held(state: &mut ShardState, cursor: &mut Cursor) -> Result<Vec<Vec<u8>>, Uncut> {
        let most = state.kv().keys().count().saturating_add(2);
        std::iter::from_fn(|| state.next_chunk(cursor).transpose())
            .take(most)
            .collect()
    }

    /// What keeps a state, as a replica's machine does.
    struct Machine(ShardState);

    impl AsMut<ShardState> for Machine {
        fn as_mut(&mut self) -> &mut ShardState {
            &mut self.0
        }
    }

    #[test]
    fn a_shared_state_holds_the_shard_and_its_keys() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let any = ShardStateOn::new(state.shard().clone(), state.kv().clone().into_medium());
        let shared = any.share().unwrap();
        assert_eq!(shared.shard(), state.shard());
        assert_eq!(
            shared.kv().get(b"apple").unwrap().as_deref(),
            Some(&b"v"[..])
        );
    }

    #[test]
    fn a_held_state_is_cut_with_its_graph_as_it_was_held() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let _vertex = vertex(&mut state, 2, 5);
        let chunks = chunks(&state);
        assert_eq!(chunks.len(), 3, "its head, its keys and its pages");
        let mut cursor = state.hold().unwrap();
        let mut cut = Vec::new();
        cut.push(state.next_chunk(&mut cursor).unwrap().unwrap());
        // The graph changes while the state is cut: the cut does not.
        let _later = vertex(&mut state, 3, 7);
        cut.extend(cut_held(&mut state, &mut cursor).unwrap());
        assert_eq!(cut, chunks, "as it was when held");
        assert_eq!(
            ShardState::assemble(cut.iter().map(Vec::as_slice))
                .unwrap()
                .graph()
                .held()
                .collect::<Vec<_>>(),
            [Vgp::new(5)]
        );
    }

    #[test]
    fn a_state_of_many_chunks_is_cut_into_them_all() {
        let mut state = ShardState::default();
        for (version, key) in (1..).zip(0..48_u8) {
            let batch = WriteBatch::new().put(vec![key], vec![key; 64 << 10]);
            let _applied = state
                .apply(Version::new(version), Command::Kv(batch))
                .sure();
        }
        let chunks = chunks(&state);
        assert!(chunks.len() > 2, "its head and several: {}", chunks.len());
        let machine = std::cell::RefCell::new(Machine(state));
        let ((), taken) = ShardState::cut(|| machine.borrow_mut(), |_| ((), Vec::new())).unwrap();
        assert!(
            matches!(&taken, Taken::Chunks(cut) if *cut == chunks),
            "cut as it cuts: {taken:?}"
        );
        let copied = ShardState::copy(
            || machine.borrow_mut(),
            |_| Vec::new(),
            |copied, chunk| {
                copied.push(chunk);
                Ok(())
            },
        );
        assert_eq!(copied.unwrap(), chunks, "copied as it cuts");
    }

    #[test]
    fn a_state_that_splits_while_it_is_copied_is_copied_again() {
        let mut state = ShardState::default();
        for (version, key) in (1..).zip(["apple", "zebra"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        let machine = std::cell::RefCell::new(Machine(state));
        let mut takes = 0;
        let copied = ShardState::copy(
            || machine.borrow_mut(),
            |_| {
                takes += 1;
                Vec::new()
            },
            |copied, chunk| {
                copied.push(chunk);
                // It splits once: no split of the same epoch applies after.
                let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
                let mut machine = machine.borrow_mut();
                let _split = machine.0.split(&split, Memory::default()).sure();
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(takes, 2, "begun again");
        assert_eq!(copied, chunks(&machine.borrow().0), "the half it is now");
        let failed = ShardState::copy(
            || machine.borrow_mut(),
            |_| (),
            |(), _| Err(std::io::Error::other("full")),
        );
        assert!(failed.is_err(), "nowhere to put it");
    }

    #[test]
    fn a_held_state_cuts_as_it_was_while_entries_apply() {
        let mut state = ShardState::default();
        for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        let then = state.clone();
        let mut cursor = state.hold().unwrap();
        let mut chunks = chunks(&then).into_iter();
        assert_eq!(
            state.next_chunk(&mut cursor).unwrap(),
            chunks.next(),
            "the head as it was"
        );
        for (version, key) in (4..).zip(["apple", "date"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        assert_eq!(
            cut_held(&mut state, &mut cursor).unwrap(),
            chunks.collect::<Vec<_>>(),
            "the keys as they were"
        );
        assert_eq!(state.next_chunk(&mut cursor).unwrap(), None, "done");
    }

    #[test]
    fn a_state_held_again_moves_the_first_hold_on() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let mut first = state.hold().unwrap();
        assert!(state.next_chunk(&mut first).unwrap().is_some(), "its head");
        let _later = state.apply(Version::new(2), put("banana")).sure();
        let mut second = state.hold().unwrap();
        assert!(
            matches!(state.next_chunk(&mut first), Err(Uncut::Moved)),
            "the first"
        );
        assert_eq!(
            cut_held(&mut state, &mut second).unwrap(),
            chunks(&state),
            "the second cuts"
        );
    }

    #[test]
    fn a_split_or_a_new_state_moves_a_held_state_on() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let mut cursor = state.hold().unwrap();
        assert!(state.next_chunk(&mut cursor).unwrap().is_some(), "its head");
        let mut replaced = ShardState::default();
        assert!(
            matches!(replaced.next_chunk(&mut cursor), Err(Uncut::Moved)),
            "replaced"
        );
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state.split(&split, Memory::default()).sure().unwrap();
        assert!(
            matches!(state.next_chunk(&mut cursor), Err(Uncut::Moved)),
            "split"
        );
    }

    /// The key `change` noted.
    fn change_key(change: Noted<'_>) -> Vec<u8> {
        match change {
            Noted::Key(key, _) => key.to_vec(),
            other @ (Noted::Txn(_) | _) => panic!("a key: {other:?}"),
        }
    }

    #[test]
    fn applying_notes_the_keys_it_writes_and_no_others() {
        let mut state = ShardState::default();
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state.split(&split, Memory::default()).sure().unwrap();
        let mut noted = Vec::new();
        let applied = state
            .apply_noting(Version::new(1), Deadline::new(0), put("apple"), |change| {
                noted.push(change_key(change));
            })
            .sure();
        assert_eq!(
            applied,
            Applied::Data(Outcome::Committed(Version::new(1))),
            "applied"
        );
        assert_eq!(noted, [b"apple".to_vec()], "the key it wrote");
        noted.clear();
        let misrouted = state
            .apply_noting(Version::new(2), Deadline::new(0), put("melon"), |change| {
                noted.push(change_key(change));
            })
            .sure();
        assert!(
            matches!(misrouted, Applied::Misrouted(_)),
            "outside the span"
        );
        assert!(noted.is_empty(), "nothing written, nothing noted");
    }

    #[test]
    fn a_split_hands_the_right_half_over() {
        let mut state = ShardState::default();
        for (version, key) in (1..).zip(["apple", "melon", "zucchini"]) {
            let applied = state.apply(Version::new(version), put(key)).sure();
            assert_eq!(
                applied,
                Applied::Data(Outcome::Committed(Version::new(version))),
                "{key}"
            );
        }
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (halves, right) = state.split(&split, Memory::default()).sure().unwrap();
        assert_eq!(state.shard(), halves.left(), "left");
        assert_eq!(right.shard(), halves.right(), "right");
        assert_eq!(state.kv().iter().count(), 1, "left keys");
        assert_eq!(right.kv().iter().count(), 2, "right keys");
        assert_eq!(right.kv().version(), Version::new(3), "same version");
        assert_eq!(
            state.split(&split, Memory::default()).sure(),
            Err(Unsplit::Misfit(halves.left().clone())),
            "a stale split"
        );
        assert_eq!(
            state.apply(Version::new(4), put("melon")).sure(),
            Applied::Misrouted(halves.left().clone()),
            "a key it gave away"
        );
        assert_eq!(state.kv().version(), Version::new(3), "nothing applied");
        assert_eq!(reassembled(&state), Ok(state.clone()), "left roundtrips");
        assert_eq!(reassembled(&right), Ok(right), "right roundtrips");
    }

    /// A vertex added to `vgp` of `state` at `version`.
    fn vertex(state: &mut ShardState, version: u64, vgp: u16) -> GlobalVertexId {
        let applied = state
            .apply(
                Version::new(version),
                Command::Graph(Change::AddNode {
                    vgp: Vgp::new(vgp),
                    labels: Vec::new(),
                }),
            )
            .sure();
        let Applied::Data(Outcome::Graphed {
            answer: Answer::Applied(GraphApplied::Added(vertex)),
            ..
        }) = applied
        else {
            panic!("a vertex is added: {applied:?}");
        };
        vertex
    }

    #[test]
    fn a_copy_in_memory_holds_the_graph_too() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let _vertex = vertex(&mut state, 2, 1);
        assert_eq!(state.to_memory().sure(), state);
    }

    #[test]
    fn states_that_differ_in_one_part_are_not_the_same() {
        let state = ShardState::default();
        let mut graph = state.clone();
        let _low = vertex(&mut graph, 1, 1);
        let mut keys = state.clone();
        let _applied = keys.apply(Version::new(1), put("apple")).sure();
        // The graph's change moved its keys to a version too.
        let moved = ShardState {
            graph: oleaph_graph::Partitions::default(),
            ..graph.clone()
        };
        assert_ne!(graph, moved, "another graph");
        assert_ne!(keys, state, "other keys");
        let mut shard = state.clone();
        shard.shard = Shard::whole(NamespaceId::new(7), ShardId::new(3));
        assert_ne!(shard, state, "another shard");
        // What it remembers of its graph is no part of it.
        let forgot = ShardState {
            past: oleaph_graph::Past::since(1),
            ..graph.clone()
        };
        assert_eq!(forgot, graph);
    }

    #[test]
    fn a_graph_changes_at_its_version_and_its_partitions_split_by_slot() {
        let mut state = ShardState::default();
        let (low, high) = (vertex(&mut state, 1, 1), vertex(&mut state, 2, 9000));
        let follows = EdgeLabel::new(0);
        let edge = Command::Graph(Change::AddEdge(Ends::new(low, follows, high)));
        assert_eq!(
            state.apply(Version::new(3), edge).sure(),
            Applied::Data(Outcome::Graphed {
                at: Version::new(3),
                answer: Answer::Applied(GraphApplied::Linked),
            })
        );
        assert_eq!(state.kv().version(), Version::new(3), "the keys moved on");
        let missing = GlobalVertexId::new(Vgp::new(1), lara_graph::NodeId::new(7));
        let refused = Command::Graph(Change::AddEdge(Ends::new(low, follows, missing)));
        assert!(
            matches!(
                state.apply(Version::new(4), refused).sure(),
                Applied::Data(Outcome::Graphed {
                    answer: Answer::Refused(_),
                    ..
                })
            ),
            "a refused change still takes its version"
        );
        assert_eq!(state.kv().version(), Version::new(4));

        let slot = oleaph_storage::group::Slot::new(8192).unwrap();
        let split = Split::new(slot.start().to_vec(), ShardId::new(2), Epoch::ZERO);
        let (_halves, right) = state.split(&split, Memory::default()).sure().unwrap();
        assert_eq!(state.graph().held().collect::<Vec<_>>(), [Vgp::new(1)]);
        assert_eq!(right.graph().held().collect::<Vec<_>>(), [Vgp::new(9000)]);
        assert_eq!(
            state
                .graph()
                .neighbors(low, follows, Direction::Outgoing)
                .unwrap(),
            [high],
            "the half that leaves stays on the left"
        );
        assert_eq!(
            right
                .graph()
                .neighbors(high, follows, Direction::Incoming)
                .unwrap(),
            [low],
            "the half that enters goes right"
        );
        let elsewhere = Command::Graph(Change::AddNode {
            vgp: Vgp::new(9000),
            labels: Vec::new(),
        });
        assert!(
            matches!(
                state.apply(Version::new(5), elsewhere).sure(),
                Applied::Misrouted(_)
            ),
            "a partition it gave away"
        );
        let any = ShardStateOn::new(state.shard().clone(), state.kv().clone().into_medium());
        let mut graphed = any.share().unwrap();
        assert!(
            graphed.graph().held().next().is_none(),
            "a new state has no graph"
        );
        graphed.graph = state.graph().clone();
        assert_eq!(
            graphed.share().unwrap().graph(),
            state.graph(),
            "a copy shares the graph"
        );
    }

    #[test]
    fn a_graph_reads_as_of_a_moment_while_its_replica_held_it() {
        let mut state = ShardState::default();
        let (low, high) = (vertex(&mut state, 1, 1), vertex(&mut state, 2, 9000));
        let follows = EdgeLabel::new(0);
        let apply = |on: &mut ShardState, version, moment, command| {
            let version = Version::new(version);
            let applied = on.apply_noting(version, Deadline::new(moment), command, |_| {});
            assert!(matches!(applied.sure(), Applied::Data(_)), "at {version}");
        };
        let ends = Ends::new(low, follows, high);
        apply(&mut state, 3, 20, Command::Graph(Change::AddEdge(ends)));
        apply(&mut state, 4, 30, Command::Graph(Change::RemoveEdge(ends)));
        apply(&mut state, 5, 40, put("a"));
        let as_of = |on: &ShardState, moment, read| {
            Reading::from(on).graph_as_of(Deadline::new(moment), &GraphRead::Neighbors(read))
        };
        let found = |found| Ok(Ok(Found::Neighbors(found)));
        let out = Neighbors::new(low, follows, Direction::Outgoing);
        assert_eq!(as_of(&state, 19, out), found(vec![]), "before the edge");
        assert_eq!(as_of(&state, 20, out), found(vec![high]), "with it");
        assert_eq!(as_of(&state, 30, out), found(vec![]), "once removed");
        let closed = Deadline::new(39);
        assert_eq!(as_of(&state, 40, out), Err(Unsettled::Open { closed }));

        let chunks = state.chunks_after(None).collect::<Result<Vec<_>, _>>();
        let chunks = chunks.unwrap();
        let restored =
            ShardState::assemble(chunks.iter().map(|(chunk, _)| chunk.as_slice())).unwrap();
        assert_eq!(restored, state, "the past is no part of the state");
        let forgotten = Err(Unsettled::Forgotten);
        assert_eq!(as_of(&restored, 20, out), forgotten, "before it began");
        let mut restored = restored;
        apply(&mut restored, 6, 50, put("a"));
        assert_eq!(as_of(&restored, 40, out), found(vec![]), "since");

        let slot = oleaph_storage::group::Slot::new(8192).unwrap();
        let split = Split::new(slot.start().to_vec(), ShardId::new(2), Epoch::ZERO);
        let halves = state.split(&split, Memory::default());
        let (_halves, right) = halves.sure().unwrap();
        assert_eq!(as_of(&state, 20, out), found(vec![high]), "the left half");
        let into = Neighbors::new(high, follows, Direction::Incoming);
        assert_eq!(as_of(&right, 20, into), found(vec![low]), "the right");
    }

    /// A handler that puts `1` at the key its request's body names, as
    /// the key is.
    struct Putting;

    impl Interpret for Putting {
        fn interpret(
            &self,
            _body: Body<'_>,
            _call: &Call,
            _session: &mut Calling<'_, '_>,
        ) -> Interpreted {
            Interpreted::Failed(b"a handler only".to_vec())
        }

        fn register(&self, _code: &[u8]) -> Result<Library, String> {
            Err("no libraries".to_owned())
        }

        fn visit(
            &self,
            _body: Body<'_>,
            _call: &Call,
            incoming: Incoming,
            session: &mut Calling<'_, '_>,
        ) -> Result<Response, Vec<u8>> {
            let (_, _, _, key) = incoming.into_parts();
            let put = Op::Put {
                key,
                value: b"1".to_vec(),
                when: When::Always,
                lives: Lives::AsBefore,
            };
            match session.run(&put) {
                Ok(Ok(_)) => Ok(Response::new(204, Vec::new(), Vec::new())),
                Ok(Err(_)) | Err(_) => Err(b"refused".to_vec()),
            }
        }
    }

    /// A shard of `span` that installed a handler that puts what its
    /// request names as the app `notes`, granted `grants`.
    fn handling(span: Span, grants: &str) -> ShardState {
        let _given = interpret_with(Language::Wasm, Arc::new(Putting));
        let shard = Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO);
        let mut state = ShardStateOn::new(shard, KvState::default().into_medium());
        let notes: AppName = "notes".parse().unwrap();
        let installs = [
            Install::App {
                app: notes.clone(),
                body: b"putting".to_vec(),
            },
            Install::Grants {
                app: notes,
                grants: grants.parse().unwrap(),
            },
        ];
        for (version, install) in (1..).zip(installs) {
            let _installed = state
                .apply(Version::new(version), Command::Install(install))
                .sure();
        }
        state
    }

    /// The call of the handler of `notes` with a request to put `key`.
    fn putting(key: &str) -> Command {
        let incoming = Incoming::new(Method::Post, "/", Vec::new(), key.as_bytes().to_vec());
        Command::Call(Call::web("notes".parse().unwrap(), &incoming).unwrap())
    }

    #[test]
    fn a_handler_reaches_the_keys_its_grants_open_on_its_shard() {
        let mut state = handling(Span::FULL, "write:objects/");
        let applied = state.apply(Version::new(3), putting("objects/a")).sure();
        assert!(
            matches!(applied, Applied::Data(Outcome::Called { .. })),
            "{applied:?}"
        );
        assert_eq!(
            state.kv().get(b"objects/a").unwrap().as_deref(),
            Some(&b"1"[..])
        );
        assert_eq!(
            state.apply(Version::new(4), putting("users/a")).sure(),
            Applied::Data(Outcome::Aborted(Abort::Undeclared(b"users/a".to_vec()))),
            "no grant opens it"
        );
        let left = Span::new(Vec::new(), End::Before(b"objects/b".to_vec())).unwrap();
        let mut split = handling(left, "write:objects/");
        assert_eq!(
            split.apply(Version::new(3), putting("objects/a")).sure(),
            Applied::Data(Outcome::Aborted(Abort::Undeclared(b"objects/a".to_vec()))),
            "the grant's keys lie partly on another shard"
        );
    }

    #[test]
    fn a_write_is_admitted_inside_the_span_and_clear_of_locks() {
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let mut state = ShardState::new(
            Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO),
            KvState::default(),
        );
        let write = |key: &str| WriteBatch::new().put(key, "v");
        assert_eq!(state.admits(&write("apple")), Admission::Applies);
        assert_eq!(state.admits(&write("zucchini")), Admission::Misrouted);
        let mut draft = Draft::new(state.kv().version());
        draft.put("apple", "v");
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "apple"),
            Deadline::new(0),
            draft.into_part(NamespaceId::DEFAULT),
        );
        let _prepared = state
            .apply(Version::new(1), Command::Prepare(prepare.unwrap()))
            .sure();
        assert_eq!(state.admits(&write("apple")), Admission::Locked);
        assert_eq!(state.admits(&write("banana")), Admission::Applies);
        assert_eq!(
            state
                .apply(Version::new(2), Command::Kv(write("apple")))
                .sure(),
            Applied::Data(Outcome::Aborted(
                state.kv().blocks(&write("apple")).unwrap()
            )),
            "as it applies"
        );
    }

    #[test]
    fn a_write_is_not_admitted_where_only_apps_write() {
        let mut state = ShardState::default();
        let write = WriteBatch::new().put("apple", "v");
        let _guarded = state
            .apply(
                Version::new(1),
                Command::Install(Install::Writers(Writers::Apps)),
            )
            .sure();
        assert_eq!(state.admits(&write), Admission::Guarded);
        assert_eq!(
            state.apply(Version::new(2), Command::Kv(write)).sure(),
            Applied::Data(Outcome::Aborted(Abort::Guarded)),
            "as it applies"
        );
    }

    #[test]
    fn a_split_waits_for_a_prepared_transaction() {
        let mut state = ShardState::default();
        let mut draft = Draft::new(state.kv().version());
        draft.put("zucchini", "v");
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "zucchini"),
            Deadline::new(0),
            draft.into_part(NamespaceId::DEFAULT),
        );
        let prepare = Command::Prepare(prepare.unwrap());
        let prepared = state.apply(Version::new(1), prepare).sure();
        assert_eq!(
            prepared,
            Applied::Data(Outcome::Prepared(Stamp::new(
                Version::new(1),
                Deadline::new(0)
            ))),
            "prepared"
        );
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        assert_eq!(
            state.split(&split, Memory::default()).sure(),
            Err(Unsplit::Locked),
            "locked"
        );
        assert_eq!(state.shard(), &Shard::first(), "unchanged");
        let decide = Command::Decide(Decide::new(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "zucchini"),
            Deadline::new(0),
            Decision::Commit(Deadline::new(0)),
        ));
        let _committed = state.apply(Version::new(2), decide).sure();
        let (_halves, right) = state.split(&split, Memory::default()).sure().unwrap();
        assert!(
            right.kv().get(b"zucchini").sure().is_some(),
            "split once decided"
        );
        assert_eq!(
            Applied::from(Unsplit::Locked),
            Applied::Locked,
            "an entry that waits"
        );
    }

    #[test]
    fn a_state_with_a_key_outside_its_span_does_not_decode() {
        let mut kv = KvState::default();
        let _outcome = kv.apply(Version::new(1), put("z")).sure();
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let state = ShardState::new(
            Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO),
            kv,
        );
        assert_eq!(reassembled(&state), Err(DecodeError::Invalid), "outside");
        let mut straddling = state.kv().clone();
        let _inside = straddling.apply(Version::new(2), put("a")).sure();
        let state = ShardState::new(state.shard().clone(), straddling);
        assert_eq!(
            reassembled(&state),
            Err(DecodeError::Invalid),
            "the first key inside, the last outside"
        );
    }

    #[test]
    fn a_state_put_back_together_from_its_chunks_is_the_same() {
        let mut state = ShardState::default();
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state.split(&split, Memory::default()).sure().unwrap();
        for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        assert_eq!(reassembled(&state), Ok(state), "the same");
    }

    /// Chunks cut again after a chunk's last key go on as they were cut
    /// the first time, and end where they ended.
    #[test]
    fn chunks_cut_after_a_chunk_go_on_as_they_were() {
        let mut state = ShardState::default();
        let write = (0_u32..8000).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [5; 1024])
        });
        let _put = state.apply(Version::new(1), Command::Kv(write)).sure();
        let (_, _) = (vertex(&mut state, 2, 5), vertex(&mut state, 3, 9));
        let cut: Vec<(Vec<u8>, Option<Mark>)> =
            state.chunks_after(None).map(Result::unwrap).collect();
        assert!(
            cut.len() > 5,
            "the head, several chunks of keys, two of pages"
        );
        assert!(
            matches!(cut.last(), Some((_, Some(Mark::Pages(_))))),
            "the pages come last"
        );
        assert_eq!(reassembled(&state), Ok(state.clone()), "and come back");
        assert_eq!(
            cut.iter()
                .map(|(chunk, _)| chunk.clone())
                .collect::<Vec<_>>(),
            chunks(&state),
            "as chunks_after cuts them"
        );
        assert_eq!(cut.first().map(|(_, last)| last), Some(&None), "the head");
        for (at, (_, last)) in cut.iter().enumerate().skip(1) {
            let next: Vec<_> = state
                .chunks_after(last.as_ref())
                .map(Result::unwrap)
                .collect();
            assert_eq!(next, cut[at + 1..], "after chunk {at}");
        }
    }
}
