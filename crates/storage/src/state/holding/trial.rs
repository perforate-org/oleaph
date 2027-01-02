//! The calls of a state that run before their turn, in threads of their own.
//!
//! What a call comes to follows from the call, its moment, what the shard
//! keeps for it and what it finds in the keys. So a shard may run a call
//! before those ahead of it applied, on the keys as it expects them, and
//! note what it found. In the call's turn it looks whether all of that is
//! still so: then the call came to what it would come to now, and need not
//! run again. Else it runs as if it never had.
//!
//! Block-STM ([arXiv 2203.06871](https://arxiv.org/abs/2203.06871)) runs the
//! transactions of a block so. As a call declares the keys it touches,
//! whoever has several run can tell which are likely to meet, and has those
//! wait for one another: each then finds what the one before it left.

use std::collections::BTreeMap;
use std::ops::{Bound, RangeBounds};
use std::sync::{Arc, PoisonError, RwLock};

use lara_graph::NodeLabel;
use oleaph_codec::Order;
use oleaph_graph::{Answer, Change, Finding, GlobalVertexId, GraphRead, Place, Touched};
use oleaph_logs::Entry;

use crate::across::Deadline;
use crate::command::body::Chance;
use crate::command::call::Call;
use crate::command::kept::running::{Kept, Ran, Tracing};
use crate::command::script::graphing::{Graphing, Graphless};
use crate::command::script::{Held, Holding};
use crate::command::txn::{KvOp, WriteBatch};
use crate::outcome::{Abort, Interpreted};
use crate::span::{Span, Spans};
use crate::state::{KvStateOn, Medium};

/// A call that ran before its turn, with all that went into what it came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tried {
    call: Call,
    now: Deadline,
    kept: Kept,
    /// The keys its shard held, if it may be told: one that may reach for the
    /// graph is, where it reads beside that.
    held: Option<Spans>,
    /// What it found in the keys, in the order it asked.
    found: Vec<Found>,
    ran: Ran,
}

/// A question about the keys, and what they answered.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    /// What a key holds.
    Held(Vec<u8>, Option<Held>),
    /// The keys of a stretch that hold a value, after some and at most some.
    Some(Stretch, (u64, u64), Vec<Vec<u8>>),
    /// The first of them in an order, at most some.
    First(Stretch, (Order, u64), Vec<Vec<u8>>),
    /// The one at an index among them.
    Nth(Stretch, u64, Option<Vec<u8>>),
    /// How many they are.
    Count(Stretch, u64),
}

/// The keys from one bound to another.
type Stretch = (Bound<Vec<u8>>, Bound<Vec<u8>>);

/// A [`Stretch`] of someone else.
type Lent<'keys> = (Bound<&'keys [u8]>, Bound<&'keys [u8]>);

/// `stretch`, borrowed.
fn lent((start, end): &Stretch) -> Lent<'_> {
    (
        start.as_ref().map(Vec::as_slice),
        end.as_ref().map(Vec::as_slice),
    )
}

impl Found {
    /// The keys it is of: `None` for a stretch that holds none.
    fn of(&self) -> Option<Of<'_>> {
        let stretch = match self {
            Self::Held(key, _) => return Some(Of::Key(key)),
            Self::Some(stretch, ..)
            | Self::First(stretch, ..)
            | Self::Nth(stretch, ..)
            | Self::Count(stretch, _) => stretch,
        };
        let (start, end) = lent(stretch);
        Span::between(start, end).map(Of::Span)
    }

    /// Whether `holding` still answers so.
    fn stands<H: Holding>(&self, holding: &mut H) -> Result<bool, H::Error> {
        Ok(match self {
            Self::Held(key, held) => holding.held(key)? == *held,
            Self::Some(stretch, (skip, take), keys) => {
                let (start, end) = lent(stretch);
                holding.some_between(start, end, *skip, *take)? == *keys
            }
            Self::First(stretch, (order, take), keys) => {
                holding.first_between(*order, lent(stretch), *take)? == *keys
            }
            Self::Nth(stretch, index, key) => {
                let (start, end) = lent(stretch);
                holding.nth_between(start, end, *index)? == *key
            }
            Self::Count(stretch, count) => {
                let (start, end) = lent(stretch);
                holding.count_between(start, end)? == *count
            }
        })
    }
}

impl Tried {
    /// The fuel the interpreter burned running it.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.ran.burned()
    }

    /// What it came to where it ran: what it touched too, if the calls there
    /// were [traced](Trials::tracing).
    #[must_use]
    pub const fn ran(&self) -> &Ran {
        &self.ran
    }

    /// What `call` comes to at `now` with `kept` on `holding`, of a shard
    /// whose keys are `held`, as far as is known there, if that is the call
    /// that was tried, and it would find what it found: `None` when it is to
    /// run.
    ///
    /// # Errors
    ///
    /// When `holding` fails.
    pub(crate) fn come_to<H: Holding>(
        self,
        (call, now): (&Call, Deadline),
        kept: &Kept,
        (holding, held): (&mut H, Option<&Spans>),
    ) -> Result<Option<Ran>, H::Error> {
        if self.call != *call || (self.held.is_some() && self.held.as_ref() != held) {
            return Ok(None);
        }
        if self.now != now || !self.kept.is(kept) {
            return Ok(None);
        }
        for found in &self.found {
            if !found.stands(holding)? {
                return Ok(None);
            }
        }
        Ok(Some(self.ran))
    }

    /// Whether `call` is the one that was tried, all that it does shows in its
    /// reply and in the keys it writes, and nothing but keys makes that come to
    /// something else where calls draw of `chance`. What a shard gave a call to
    /// draw of is kept beside the keys.
    pub(super) fn is_of_keys(&self, call: &Call, chance: Chance) -> bool {
        let is_plain = call.place().is_none() && call.cause().is_none() && call.duty().is_none();
        let is_plain = is_plain && call.draw().is_none();
        let draws_so = self.chance() == call.chance_or(chance);
        is_plain && draws_so && self.held.is_none() && self.ran.is_of_keys() && self.call == *call
    }

    /// Whether `holding` still answers as it did, of the keys that are
    /// `asked` for.
    pub(super) fn stands_on<H: Holding>(
        &self,
        holding: &mut H,
        asked: impl Fn(&Of<'_>) -> bool,
    ) -> Result<bool, H::Error> {
        for found in &self.found {
            if found.of().is_none_or(|of| asked(&of)) && !found.stands(holding)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The call, and what it came to if it was with `kept` and at `now`.
    pub(super) fn ran_with(&self, kept: &Kept, now: Deadline) -> Option<(&Call, Ran)> {
        let same = self.now == now && self.kept.is(kept);
        same.then(|| (&self.call, self.ran.clone()))
    }

    /// The call.
    pub(super) const fn call(&self) -> &Call {
        &self.call
    }

    /// What the random values it drew were made of.
    pub(super) const fn chance(&self) -> Chance {
        self.kept.chance()
    }

    /// What it replied.
    #[must_use]
    pub const fn reply(&self) -> &Interpreted {
        self.ran.reply()
    }

    /// What is to be logged of the call once it applied, if anything.
    #[must_use]
    pub fn logged(&self) -> Option<&Entry> {
        self.ran.logged()
    }

    /// What it writes.
    pub(super) fn writes(&self) -> &[KvOp] {
        self.ran.written().map_or(&[], WriteBatch::ops)
    }

    /// The keys that it found something of, and the stretches of them.
    pub(super) fn reads(&self) -> impl Iterator<Item = Of<'_>> {
        self.found.iter().filter_map(Found::of)
    }
}

/// Of which keys a call found something.
pub(super) enum Of<'found> {
    Key(&'found [u8]),
    Span(Span),
}

/// Calls that run before their turn, side by side: each finds the keys as a
/// state holds them, with what those that ran before it here wrote.
#[derive(Debug)]
pub struct Trials<H> {
    holding: H,
    now: Deadline,
    chance: Chance,
    /// What calls that are to apply before all of them wrote.
    before: Left,
    /// What the calls wrote, last.
    written: Written,
    tracing: Tracing,
}

/// What calls that ran before their turn wrote, each key's last, for those
/// whose turn comes after to find.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Left(Arc<BTreeMap<Vec<u8>, Option<Held>>>);

impl Left {
    /// The same, with what was `written` after it.
    #[must_use]
    pub fn then(mut self, written: Self) -> Self {
        if self.0.is_empty() {
            return written;
        }
        if !written.0.is_empty() {
            let written = Arc::unwrap_or_clone(written.0);
            Arc::make_mut(&mut self.0).extend(written);
        }
        self
    }
}

/// Why a call does not run before its turn: what it is to find is not known
/// yet, or cannot be read.
#[derive(Debug)]
struct Untold;

impl<H: Holding + Copy + Send> Trials<H> {
    /// For calls that run at `now` on `holding`, once what is `before` them
    /// was written, and draw of `chance`.
    const fn new(holding: H, (now, chance): (Deadline, Chance), before: Left) -> Self {
        Self {
            holding,
            now,
            chance,
            before,
            written: RwLock::new(BTreeMap::new()),
            tracing: Tracing::Untold,
        }
    }

    /// The same, where each call tells what it touched.
    #[must_use]
    pub fn tracing(self) -> Self {
        let tracing = Tracing::Told;
        Self { tracing, ..self }
    }

    /// Where the calls run on.
    const fn holding(&self) -> H {
        self.holding
    }

    /// Runs `call` with `kept`, whose body has to be kept, on the shard whose
    /// keys are `held`: `None` when it may
    /// come to something else in its turn, whatever the calls that did not run
    /// here before it do.
    fn run(&self, (call, kept): (Call, Kept), held: &Spans) -> Option<Tried>
    where
        H: Sync,
    {
        let now = self.now;
        let mut asking = Asking {
            holding: self.holding,
            before: &self.before,
            written: &self.written,
            found: Vec::new(),
        };
        let mut graph = Unmet::new(held);
        let ran = kept.run_beside(&call, now, (&mut asking, &mut graph));
        let found = asking.found;
        let ran = ran.ok()?.ok().filter(|_| graph.stopped.is_none())?;
        if let Some(writes) = ran.written().filter(|writes| !writes.is_empty()) {
            let mut written = self.written.write().unwrap_or_else(PoisonError::into_inner);
            for op in writes.ops() {
                let left = match op {
                    KvOp::Put { value, ends, .. } => Some((value.clone(), ends.counted_from(now))),
                    KvOp::Delete { .. } => None,
                };
                let _before = written.insert(op.key().to_vec(), left);
            }
        }
        Some(Tried {
            call,
            now,
            held: kept.granted().map(|_access| held.clone()),
            kept,
            found,
            ran,
        })
    }
}

impl<M: Medium + Sync> KvStateOn<M>
where
    Self: Sync,
{
    /// To run calls at `moment` on the keys as they are, before their turn, with
    /// random values made of `chance`: nothing changes.
    pub fn trials(&self, at: (Deadline, Chance)) -> Trials<&Self> {
        self.trials_after(at, Left::default())
    }

    /// The same on the keys as they are once what is `before` was written.
    pub fn trials_after(
        &self,
        (moment, chance): (Deadline, Chance),
        before: Left,
    ) -> Trials<&Self> {
        Trials::new(self, (self.clock.now().max(moment), chance), before)
    }
}

impl<M: Medium + Sync> Trials<&KvStateOn<M>>
where
    KvStateOn<M>: Sync,
{
    /// What the calls that ran here wrote.
    pub fn into_left(self) -> Left {
        let written = self.written.into_inner();
        Left(Arc::new(written.unwrap_or_else(PoisonError::into_inner)))
    }

    /// Runs `call`, as it runs on the shard of the state, whose keys are
    /// `held`, on what the calls that ran here before left: what
    /// [`KvStateOn::apply_tried`] takes with it, or `None` when it is not to
    /// be told before the call's turn. One that brings its body, or whose
    /// body lies among the keys, waits for that, as does one that
    /// [nothing tells apart](Call::is_like_another): its turn does.
    pub fn try_call(&self, call: &Call, held: &Spans) -> Option<Tried> {
        if !call.is_beside() || call.body().is_some() || call.is_like_another() {
            return None;
        }
        let state = self.holding();
        let kept = state.resolve(call, state.now()).ok()?.ok()?;
        let kept = kept.drawing_from(call.chance_or(self.chance));
        let kept = match self.tracing {
            Tracing::Told => kept.tracing(),
            Tracing::Untold => kept,
        };
        let opened = state.opened(call, held).into_owned();
        self.run((opened, kept), held)
    }
}

/// What calls that ran here wrote, over the keys they found.
type Written = RwLock<BTreeMap<Vec<u8>, Option<Held>>>;

/// The keys as a call finds them, and what it found.
struct Asking<'trials, H> {
    holding: H,
    before: &'trials Left,
    written: &'trials Written,
    found: Vec<Found>,
}

impl<H> Asking<'_, H> {
    /// The keys of `stretch`, unless a call before wrote some of them.
    fn among(&self, (start, end): Lent<'_>) -> Result<Stretch, Untold> {
        let written = self.written.read().unwrap_or_else(PoisonError::into_inner);
        if written
            .keys()
            .chain(self.before.0.keys())
            .any(|key| RangeBounds::<[u8]>::contains(&(start, end), key.as_slice()))
        {
            return Err(Untold);
        }
        drop(written);
        Ok((start.map(<[u8]>::to_vec), end.map(<[u8]>::to_vec)))
    }
}

impl<H: Holding> Holding for Asking<'_, H> {
    type Error = Untold;

    fn held(&mut self, key: &[u8]) -> Result<Option<Held>, Untold> {
        let written = self.written.read().unwrap_or_else(PoisonError::into_inner);
        let wrote = written.get(key).cloned();
        drop(written);
        let held = match wrote.or_else(|| self.before.0.get(key).cloned()) {
            Some(wrote) => wrote,
            None => self.holding.held(key).map_err(|_unread| Untold)?,
        };
        self.found.push(Found::Held(key.to_vec(), held.clone()));
        Ok(held)
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Untold> {
        self.some_between(start, end, 0, u64::MAX)
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, Untold> {
        let stretch = self.among((start, end))?;
        let key = self.holding.nth_between(start, end, index);
        let key = key.map_err(|_unread| Untold)?;
        self.found.push(Found::Nth(stretch, index, key.clone()));
        Ok(key)
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, Untold> {
        let stretch = self.among((start, end))?;
        let count = self.holding.count_between(start, end);
        let count = count.map_err(|_unread| Untold)?;
        self.found.push(Found::Count(stretch, count));
        Ok(count)
    }

    fn first_between(
        &mut self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Untold> {
        let stretch = self.among((start, end))?;
        let keys = self.holding.first_between(order, (start, end), take);
        let keys = keys.map_err(|_unread| Untold)?;
        self.found
            .push(Found::First(stretch, (order, take), keys.clone()));
        Ok(keys)
    }

    fn some_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Untold> {
        let stretch = self.among((start, end))?;
        let keys = self.holding.some_between(start, end, skip, take);
        let keys = keys.map_err(|_unread| Untold)?;
        self.found
            .push(Found::Some(stretch, (skip, take), keys.clone()));
        Ok(keys)
    }
}

/// A graph that is there in the call's turn alone: one that reaches for it
/// is to run then.
#[derive(Debug)]
struct Unmet<'shard> {
    /// The keys of the shard.
    held: &'shard Spans,
    /// Why a call that reached for the graph stopped.
    stopped: Option<Abort>,
}

impl<'shard> Unmet<'shard> {
    /// The graph of a shard whose keys are `held`.
    const fn new(held: &'shard Spans) -> Self {
        Self {
            held,
            stopped: None,
        }
    }

    fn stop<T>(&mut self) -> Result<T, Abort> {
        Err(self.stopped.insert(Abort::Ungraphed).clone())
    }
}

impl Graphing for Unmet<'_> {
    fn read(&mut self, _read: &GraphRead) -> Result<Finding, Abort> {
        self.stop()
    }

    fn list(&mut self, _label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        self.stop()
    }

    fn make(&mut self, _change: Change) -> Result<Answer, Abort> {
        self.stop()
    }

    fn place(&mut self, _near: &[GlobalVertexId]) -> Result<Place, Abort> {
        self.stop()
    }

    fn touched(&self) -> &Touched {
        Graphless.touched()
    }

    fn keys(&self) -> Option<&Spans> {
        Some(self.held)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound::{Excluded, Included, Unbounded};
    use std::sync::RwLock;

    use oleaph_codec::Order;

    use super::{Asking, Found, Left, Unmet};
    use crate::command::Command;
    use crate::command::script::Holding as _;
    use crate::command::script::graphing::Graphing as _;
    use crate::command::txn::WriteBatch;
    use crate::outcome::Abort;
    use crate::span::Spans;
    use crate::state::KvState;
    use crate::version::Version;

    fn holding(keys: &[&str]) -> KvState {
        let mut state = KvState::default();
        for (version, key) in (1..).zip(keys) {
            let put = Command::Kv(WriteBatch::new().put(*key, "1"));
            let _put = state.apply(Version::new(version), put).unwrap();
        }
        state
    }

    /// Each question about a stretch stands until its own answer changes.
    #[test]
    fn what_was_found_stands_while_it_is_answered_so() {
        let state = holding(&["b", "c", "e"]);
        let written = RwLock::new(BTreeMap::new());
        let mut asking = Asking {
            holding: &state,
            before: &Left::default(),
            written: &written,
            found: Vec::new(),
        };
        let (start, end) = (Included(b"b".as_slice()), Excluded(b"e".as_slice()));
        assert_eq!(asking.count_between(start, end).unwrap(), 2);
        assert_eq!(
            asking.nth_between(start, end, 0).unwrap(),
            Some(b"b".to_vec())
        );
        assert_eq!(asking.some_between(start, end, 1, 1).unwrap(), [b"c"]);
        assert_eq!(asking.keys_between(Unbounded, end).unwrap(), [b"b", b"c"]);
        let last = asking.first_between(Order::Descending, (start, end), 1);
        assert_eq!(last.unwrap(), [b"c"]);
        let found = asking.found;
        let stand = |keys: &[&str]| {
            let other = holding(keys);
            let stand = found.iter().map(|found| found.stands(&mut &other).unwrap());
            stand.collect::<Vec<_>>()
        };
        assert_eq!(stand(&["b", "c"]), [true; 5], "e lies past them");
        assert_eq!(stand(&["b", "c", "d"]), [false, true, true, false, false]);
        assert_eq!(stand(&["a", "b", "c"]), [true, true, true, false, true]);
        assert_eq!(stand(&["b", "d"]), [true, true, false, false, false]);
        assert_eq!(stand(&["bb", "c"]), [true, false, true, false, true]);
        assert!(matches!(
            found.as_slice(),
            [Found::Count(..), Found::Nth(..), ..]
        ));
    }

    #[test]
    fn a_call_that_lists_the_graph_stops() {
        let held = Spans::default();
        let mut graph = Unmet::new(&held);
        assert_eq!(graph.list(None), Err(Abort::Ungraphed));
        assert_eq!(graph.stopped, Some(Abort::Ungraphed));
    }

    /// What a call wrote is in no range yet, so ranges over it are not told.
    #[test]
    fn a_range_over_what_was_written_is_not_told() {
        let state = holding(&["b"]);
        let written = RwLock::new(BTreeMap::from([(b"c".to_vec(), None)]));
        let mut asking = Asking {
            holding: &state,
            before: &Left::default(),
            written: &written,
            found: Vec::new(),
        };
        let (start, past) = (Included(b"b".as_slice()), Excluded(b"c".as_slice()));
        assert_eq!(asking.count_between(start, past).unwrap(), 1);
        let over = Included(b"c".as_slice());
        assert!(asking.count_between(start, over).is_err());
        assert!(asking.nth_between(start, over, 0).is_err());
        assert!(asking.some_between(start, over, 0, 1).is_err());
        let last = asking.first_between(Order::Descending, (start, over), 1);
        assert!(last.is_err());
        assert!(asking.keys_between(start, over).is_err());
        assert_eq!(asking.held(b"c").unwrap(), None);
        assert_eq!(asking.found.len(), 2);
    }
}
