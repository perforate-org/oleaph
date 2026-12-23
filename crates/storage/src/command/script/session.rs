//! A script run one operation at a time: its caller picks each operation
//! from the answers to those before it, as a script written in another
//! language does, and the writes count only once it ends well.

use std::ops::Bound;

use oleaph_graph::{Answer as GraphAnswer, Change, Finding, GlobalVertexId, GraphRead, Place};

use super::asked::{Asked, Published};
use super::graphing::{Bounded, Graphing};
use super::holding::{Holding, Overlay, Unread};
use super::{Left, Op, ran};
use crate::across::Deadline;
use crate::command::body::Access;
use crate::command::outcall::Outcall;
use crate::command::txn::{KeyRange, KvOp, WriteBatch};
use crate::outcome::{Abort, Answer, Failure};

/// Keys with their values, in key order.
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// Operations run at one moment on the keys a [`Holding`] holds.
///
/// Each sees what those before it wrote. [`Script::run`](super::Script::run)
/// runs its operations on one; a caller that picks them as it goes runs
/// them on one of its own.
pub struct Session<'held, H: ?Sized> {
    keys: Overlay<'held, H>,
    now: Deadline,
    asked: Asked,
    burned: u64,
    /// The graph beside the keys, if there is one.
    graph: Option<Bounded<'held>>,
}

impl<H: ?Sized> std::fmt::Debug for Session<'_, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl<'held, H: Holding + ?Sized> Session<'held, H> {
    /// Operations at `now` on the keys `holding` holds, as of the version
    /// before them, with their lifetimes.
    pub const fn new(now: Deadline, holding: &'held mut H) -> Self {
        Self {
            keys: Overlay::new(holding),
            now,
            asked: Asked::nothing(),
            burned: 0,
            graph: None,
        }
    }

    /// The session, which reaches `graph` too, as `access` says.
    #[must_use]
    pub(crate) fn beside(
        mut self,
        graph: &'held mut (dyn Graphing + Send + 'held),
        access: Option<Access>,
    ) -> Self {
        self.graph = Some(Bounded::new(graph, access));
        self
    }

    /// Runs `read` in the graph after the changes made so far: what it
    /// finds, or why it does not.
    ///
    /// # Errors
    ///
    /// [`Unread::Ungraphed`] when the call cannot go on.
    pub fn read_graph(&mut self, read: &GraphRead) -> Result<Finding, Unread> {
        self.graphed()?.read(read)
    }

    /// Runs each of `reads` as [`Session::read_graph`] does: what each finds,
    /// in their order. One call of this for many reads costs a call across
    /// shards one wait, and not one for each.
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`].
    pub fn read_graph_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Unread> {
        self.graphed()?.read_each(reads)
    }

    /// Makes `change` to the graph after those made so far: what the graph
    /// answers. It applies with the session's writes.
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`].
    pub fn change_graph(&mut self, change: Change) -> Result<GraphAnswer, Unread> {
        self.graphed()?.make(change)
    }

    /// Where a vertex goes whose edges will lead to or from `near`.
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`].
    pub fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Unread> {
        self.graphed()?.place(near)
    }

    fn graphed(&mut self) -> Result<&mut Bounded<'held>, Unread> {
        self.graph.as_mut().ok_or(Unread::Ungraphed)
    }

    /// Runs `op` after those run before: its answer, or why it cannot
    /// run. A failed operation writes nothing, and the caller decides
    /// whether the session goes on.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn run(&mut self, op: &Op) -> Result<Result<Answer, Failure>, H::Error> {
        self.keys.save();
        let ran = ran(op, &mut self.keys, self.now);
        self.settle(&ran);
        ran
    }

    /// Runs `ops` in order after those run before, all or none: what
    /// each answered, or why one cannot run, and then none wrote.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read, and then none wrote.
    pub fn run_all(&mut self, ops: &[Op]) -> Result<Result<Vec<Answer>, Failure>, H::Error> {
        self.keys.save();
        let ran = self.steps(ops);
        self.settle(&ran);
        ran
    }

    /// Keeps the writes since the keys were saved when they `ran` well,
    /// or undoes them.
    fn settle<T, E>(&mut self, ran: &Result<Result<T, Failure>, E>) {
        if matches!(ran, Ok(Ok(_))) {
            self.keys.keep();
        } else {
            self.keys.undo();
        }
    }

    /// Runs `ops` in order: those before one that fails keep what they
    /// wrote.
    pub(super) fn steps(&mut self, ops: &[Op]) -> Result<Result<Vec<Answer>, Failure>, H::Error> {
        let mut answers = Vec::with_capacity(ops.len());
        for op in ops {
            match ran(op, &mut self.keys, self.now)? {
                Ok(answer) => answers.push(answer),
                Err(failure) => return Ok(Err(failure)),
            }
        }
        Ok(Ok(answers))
    }

    /// Applies `batch` after the operations run before.
    pub fn write(&mut self, batch: WriteBatch) {
        for op in batch.into_ops() {
            match op {
                KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => self.keys.leave(&key, Left::Set(value, lifetime)),
                KvOp::Delete { key } => self.keys.leave(&key, Left::Removed),
            }
        }
    }

    /// The value `key` holds now, if it lives.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn value(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, H::Error> {
        Ok(self
            .keys
            .held(key)?
            .and_then(|(value, lifetime)| lifetime.lives_at(self.now).then_some(value)))
    }

    /// How many keys between `start` and `end` hold a value now, as the
    /// operations count them: [`Holding::keys_between`] decides whether
    /// one whose lifetime ended counts.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn count(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, H::Error> {
        self.keys.count(&KeyRange::new(start, end))
    }

    /// The key at `index`, from zero, among those between `start` and
    /// `end` that hold a value now, counted as [`Session::count`] counts.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn nth(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, H::Error> {
        Ok(self.keys.nths(&KeyRange::new(start, end), [index])?.pop())
    }

    /// The first `take` keys between `start` and `end` that hold a value
    /// now, in order, as [`Session::count`] counts them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn keys(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        let mut keys = self.keys.keys_between(&KeyRange::new(start, end))?;
        keys.truncate(usize::try_from(take).unwrap_or(usize::MAX));
        Ok(keys)
    }

    /// The keys between `start` and `end` that live now, in order, with
    /// their values: as the operations run so far left them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn entries(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Entries, H::Error> {
        let range = KeyRange::new(start, end);
        let mut entries = Vec::new();
        for key in self.keys.keys_between(&range)? {
            if let Some((value, lifetime)) = self.keys.held(&key)?
                && lifetime.lives_at(self.now)
            {
                entries.push((key, value));
            }
        }
        Ok(entries)
    }

    /// The moment its operations run at.
    #[must_use]
    pub const fn now(&self) -> Deadline {
        self.now
    }

    /// Whether the operations run so far wrote any key.
    #[must_use]
    pub fn has_written(&self) -> bool {
        self.keys.has_written()
    }

    /// Undoes what the operations run so far wrote: those run next see
    /// the keys as the session began with them.
    pub fn forget(&mut self) {
        self.keys.forget();
    }

    /// What the operations run so far wrote.
    #[must_use]
    pub fn into_batch(self) -> WriteBatch {
        self.keys.into_batch()
    }

    /// Asks for `outcall` once the session's writes apply.
    pub fn call_out(&mut self, outcall: Outcall) {
        self.asked.call_out(outcall);
    }

    /// Asks to publish `published` once the session's writes apply.
    pub fn publish(&mut self, published: Published) {
        self.asked.publish(published);
    }

    /// Counts `fuel` burned by the interpreter that runs the session.
    pub const fn burn(&mut self, fuel: u64) {
        self.burned = self.burned.saturating_add(fuel);
    }

    /// The fuel the interpreter that runs the session burned so far.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned
    }

    /// What the operations run so far wrote, what else was asked for, and
    /// why the call cannot go on, if it reached for a graph it may not.
    #[must_use]
    pub(crate) fn into_parts(self) -> (WriteBatch, Asked, Option<Abort>) {
        let stopped = self.graph.and_then(Bounded::into_stopped);
        (self.keys.into_batch(), self.asked, stopped)
    }
}
