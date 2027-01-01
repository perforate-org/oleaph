//! A script run one operation at a time: its caller picks each operation
//! from the answers to those before it, as a script written in another
//! language does, and the writes count only once it ends well.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

use lara_graph::NodeLabel;
use oleaph_codec::Order;
use oleaph_graph::{Answer as GraphAnswer, Change, Finding, GlobalVertexId, GraphRead, Place};
use oleaph_logs::Lines;

use super::asked::{Asked, Published};
use super::beside::Beside;
use super::graphing::{Bounded, Graphing};
use super::holding::{Entries, Holding, Unread};
use super::overlay::Overlay;
use super::quota::Quota;
use super::seek::{Hit, Searched, Seek};
use super::worked::{Recalled, Worked};
use super::{Left, Op, ran};
use crate::across::Deadline;
use crate::command::body::Access;
use crate::command::outcall::Outcall;
use crate::command::outcall::awaited::{UNSENT, Wanted};
use crate::command::txn::{KeyRange, KvOp, WriteBatch};
use crate::outcome::{Abort, Answer, Failure};
use crate::span::Window;

/// The values of keys, in the order of the keys, where they hold any.
type Values = Vec<Option<Vec<u8>>>;

/// What a session leaves: what it wrote, what else it asked for, what it did
/// beside the graph, why it cannot go on, if it cannot, what its program
/// printed, and the requests whose answers it awaits.
type Ended = (
    WriteBatch,
    Asked,
    Beside,
    Option<Abort>,
    Lines,
    Option<Wanted>,
);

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
    /// What the program that the interpreter runs printed.
    printed: Lines,
    /// The graph beside the keys, if there is one.
    graph: Option<Bounded<'held>>,
    beside: Beside,
    /// The index of the shard, where the call may search it.
    index: &'held Searched,
    /// Where results of the call are kept, if anywhere.
    worked: &'held Worked,
    /// The toll before each result that the call works out now.
    tolls: Vec<u64>,
    /// The requests whose answers it awaits, if it stopped for some.
    wanted: Option<Wanted>,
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
            printed: Lines::NONE,
            graph: None,
            beside: Beside::NONE,
            index: &Searched::NONE,
            worked: &Worked::NOWHERE,
            tolls: Vec::new(),
            wanted: None,
        }
    }

    /// What `seek` finds in the index of the shard, which may tell of its
    /// keys as they were a moment before the session, and none of what the
    /// session wrote: `None` when the session has no index.
    #[must_use]
    pub fn seek(&self, seek: &Seek) -> Option<Vec<Hit>> {
        self.index.seek(seek)
    }

    /// The same, whose results `worked` keeps.
    #[must_use]
    pub(crate) fn keeping(self, worked: &'held Worked) -> Self {
        Self { worked, ..self }
    }

    /// The result that is kept for `question`, or that the call is to work it
    /// out now.
    ///
    /// # Errors
    ///
    /// When the call runs away from its shards, and nobody looked yet whether
    /// it is kept.
    pub fn recall(&mut self, question: &[u8]) -> Result<Recalled, H::Error> {
        let Some(working) = self.worked.working() else {
            return self.keys.result(question);
        };
        let recalled = working.recall(question);
        if recalled == Recalled::Begun {
            self.tolls.push(self.keys.toll());
        }
        Ok(recalled)
    }

    /// Ends the work on the result for `question`, which [began](Recalled::Begun)
    /// last: `worked` is the result, and the fuel that was burned for it, or
    /// `None` when there is none to keep. What the session moved meanwhile is no
    /// part of its [`toll`](Session::toll).
    pub fn end_work(&mut self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>) {
        let moved = self.keys.toll();
        let before = self.tolls.pop().unwrap_or(moved);
        self.keys.reset_toll(before);
        let moved = moved.saturating_sub(before);
        let worked = worked.map(|(result, burned)| (result, burned.saturating_add(moved)));
        if let Some(working) = self.worked.working() {
            working.end(question, worked);
        }
    }

    /// The session, which reaches `graph` too, as `access` says, and searches
    /// `index`.
    #[must_use]
    pub(crate) fn beside(
        mut self,
        graph: &'held mut (dyn Graphing + Send + 'held),
        access: Option<Access>,
        index: &'held Searched,
    ) -> Self {
        self.graph = Some(Bounded::new(graph, access));
        self.index = index;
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

    /// Runs each of `reads` as [`Session::read_graph_each`] does: `None`
    /// when they find more than `most` edges between them.
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`].
    pub fn read_graph_within(
        &mut self,
        reads: &[GraphRead],
        most: usize,
    ) -> Result<Option<Vec<Finding>>, Unread> {
        self.graphed()?.read_within(reads, most)
    }

    /// The vertices after the changes made so far, ascending: those that
    /// carry `label`, or all of them without one. `None` when they are more
    /// than one reads, [`MOST_LISTED`](super::graphing::MOST_LISTED).
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`].
    pub fn list_graph(
        &mut self,
        label: Option<NodeLabel>,
    ) -> Result<Option<Vec<GlobalVertexId>>, Unread> {
        self.graphed()?.list(label)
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

    /// What each of `keys` holds, in their order, after
    /// [`Session::write_beside`]: keys that the space keeps beside its
    /// graph, whom the call may read as far as it may read the graph. They
    /// cost a call across shards one wait, as those of
    /// [`Session::read_graph_each`] do.
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`], and when the keys cannot be read.
    pub fn read_beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>, H::Error>
    where
        H::Error: From<Unread>,
    {
        self.graphed()?.beside(keys)?;
        let held = self.keys.beside(&self.beside.unwritten(keys))?;
        let held = held.into_iter();
        let held = held.map(|held| held.map(|(value, _lasting)| value));
        Ok(self.beside.over(keys, held))
    }

    /// The entries that each of `windows` asks for, in its order: keys as
    /// those of [`Session::read_beside`], read as they are. `None` when it
    /// takes more than `most` that there were before the session.
    ///
    /// # Errors
    ///
    /// As [`Session::read_beside`].
    pub fn windows_beside(
        &mut self,
        windows: &[Window],
        most: usize,
    ) -> Result<Option<Vec<Entries>>, H::Error>
    where
        H::Error: From<Unread>,
    {
        self.graphed()?.windows(windows)?;
        let asked: Vec<_> = windows.iter().map(|of| self.beside.widened(of)).collect();
        let Some(held) = self.keys.windows(&asked, most)? else {
            return Ok(None);
        };
        let each = windows.iter().zip(&asked).zip(held);
        let over = each
            .map(|((window, widened), before)| self.beside.over_window(window, widened, before));
        Ok(Some(over.collect()))
    }

    /// Has each key of `writes` hold its value, or nothing: keys that the
    /// space keeps beside its graph, whom the call may write as far as
    /// it may change the graph. They apply with the session's writes.
    ///
    /// # Errors
    ///
    /// As [`Session::read_graph`].
    pub fn write_beside(
        &mut self,
        writes: impl IntoIterator<Item = (Vec<u8>, Option<Vec<u8>>)>,
    ) -> Result<(), Unread> {
        let writes: BTreeMap<_, _> = writes.into_iter().collect();
        let keys: Vec<_> = writes.keys().cloned().collect();
        self.graphed()?.beside_changed(&keys)?;
        self.beside.write(writes);
        Ok(())
    }

    /// Has the call come to nothing, for `why`: what it did to the graph so
    /// far is a part of what it was to do. Whoever interprets it hands the
    /// error on.
    pub fn stop(&mut self, why: Abort) -> Unread {
        match self.graphed() {
            Ok(graph) => graph.stop(why),
            Err(unread) => unread,
        }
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
        self.run_within(ops, Quota::MOST)
    }

    /// Runs `ops` as [`Session::run_all`] does, where their answers may
    /// carry no more than `quota`: [`Failure::TooMuch`] when they come to
    /// more, and then none wrote.
    ///
    /// # Errors
    ///
    /// As [`Session::run_all`].
    pub fn run_within(
        &mut self,
        ops: &[Op],
        quota: Quota,
    ) -> Result<Result<Vec<Answer>, Failure>, H::Error> {
        self.keys.save();
        let ran = self.steps(ops, quota);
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

    /// Runs `ops` in order, whose answers are to fit `quota`: those before
    /// one that fails keep what they wrote.
    pub(super) fn steps(
        &mut self,
        ops: &[Op],
        quota: Quota,
    ) -> Result<Result<Vec<Answer>, Failure>, H::Error> {
        let mut answers = quota.gather();
        for op in ops {
            match ran(op, &mut self.keys, self.now)? {
                Ok(answer) => answers.add(answer.carries(), || answer),
                Err(failure) => return Ok(Err(failure)),
            }
        }
        Ok(answers.all())
    }

    /// Applies `batch` after the operations run before.
    pub fn write(&mut self, batch: WriteBatch) {
        for op in batch.into_ops() {
            match op {
                KvOp::Put { key, value, ends } => {
                    let lifetime = ends.counted_from(self.now);
                    self.keys.leave(&key, Left::Set(value, lifetime));
                }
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

    /// The `take` keys after the first `skip` between `start` and `end` that
    /// hold a value now, in order, as [`Session::count`] counts them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn keys(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        self.keys.some(&KeyRange::new(start, end), skip, take)
    }

    /// The first `take` keys between two bounds, in `order`, that hold a
    /// value now, as [`Session::count`] counts them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn first(
        &mut self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        self.keys.first_in(order, &KeyRange::new(start, end), take)
    }

    /// The keys between `start` and `end` that live now, in order, with
    /// their values: as the operations run so far left them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn entries(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Entries, H::Error> {
        let mut entries = Vec::new();
        self.each_entry((start, end), |key, value| entries.push((key, value)))?;
        Ok(entries)
    }

    /// The same, or [`Failure::TooMuch`] when keys and values come to more
    /// than `quota`.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn entries_within(
        &mut self,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        quota: Quota,
    ) -> Result<Result<Entries, Failure>, H::Error> {
        let mut entries = quota.gather();
        self.each_entry(range, |key, value| {
            entries.add(key.len().saturating_add(value.len()), || (key, value));
        })?;
        Ok(entries.all())
    }

    /// The values of `keys`, in their order, or [`Failure::TooMuch`] when
    /// they come to more than `quota`.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn values_within(
        &mut self,
        keys: &[Vec<u8>],
        quota: Quota,
    ) -> Result<Result<Values, Failure>, H::Error> {
        let mut values = quota.gather();
        for key in keys {
            let value = self.value(key)?;
            values.add(value.as_ref().map_or(0, Vec::len), || value);
        }
        Ok(values.all())
    }

    /// Hands `each` the keys of a range that live now, in order, with their
    /// values.
    fn each_entry(
        &mut self,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        mut each: impl FnMut(Vec<u8>, Vec<u8>),
    ) -> Result<(), H::Error> {
        for key in self.keys.keys_between(&KeyRange::new(start, end))? {
            if let Some((value, lifetime)) = self.keys.held(&key)?
                && lifetime.lives_at(self.now)
            {
                each(key, value);
            }
        }
        Ok(())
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

    /// What the session moved so far, as the instructions that would take
    /// about as long: a byte of a value it read or wrote counts as one, and a
    /// key it came to in a range as a hundred. An interpreter that meters what
    /// it runs counts this in, as its own instructions do not show it. It is
    /// the same wherever the session runs on the same keys.
    #[must_use]
    pub const fn toll(&self) -> u64 {
        self.keys.toll()
    }

    /// Counts a run of the program that the interpreter runs on the session,
    /// whatever it came to: the `fuel` it burned, and the lines it `printed`
    /// for whoever looks after it, which are no part of what the session
    /// comes to.
    pub fn ran(&mut self, fuel: u64, printed: Lines) {
        self.burned = self.burned.saturating_add(fuel);
        self.printed = printed;
    }

    /// Stops for the answers to `wanted`: the call comes to nothing now, and is
    /// made again with them. This is why it fails where nobody sends them.
    pub fn want(&mut self, wanted: Wanted) -> Vec<u8> {
        self.wanted = Some(wanted);
        UNSENT.to_vec()
    }

    /// The fuel the session burned so far: what the interpreter that runs it
    /// did, and its [`toll`](Session::toll).
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned.saturating_add(self.toll())
    }

    /// What the operations run so far leave: the call cannot go on if it
    /// reached for a graph it may not.
    #[must_use]
    pub(crate) fn into_parts(self) -> Ended {
        let stopped = self.graph.and_then(Bounded::into_stopped);
        let batch = self.keys.into_batch();
        let (asked, printed) = (self.asked, self.printed);
        (batch, asked, self.beside, stopped, printed, self.wanted)
    }
}
