//! What the program stores, as the keys its Redis commands run on.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use lenticel_core::{Generation, PlotError};
use oleaph_client::{Error, Indexed, Indexing, Page, Ranked, Ranking, Shards, Watched};
use oleaph_resp::{Keyspace, Local};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Abort, Allowance, Answer, Call, Deadline, Ends, Kept, KeyValue, Lifetime, Lives, Op, Quota,
    Script, Session, Span, Version, When, WriteBatch,
};
use parking_lot::{Mutex, MutexGuard};
use tokio::sync::Notify;
use tokio::time::timeout;

use crate::claim::Fence;
use crate::names::Names;
use crate::owned::{FirstRun, Seen};
use crate::reached::Reached;

mod redis;
mod view;

pub(crate) use self::redis::Redis;
use self::view::{Placed, View};

/// A value and how long it lives, or nothing.
type Left = Option<(Vec<u8>, Lifetime)>;

/// The most keys whose last write is known. Past them, what a client watched
/// before counts as written.
const MOST_WRITTEN: usize = 65_536;

/// How long a value must last not to be kept for a turn that runs again: more
/// than the time until a turn that failed has run for the last time.
const SOON: Duration = Duration::from_secs(3_600);

/// One database of a program that owns its data alone.
///
/// Each command runs here, on what the shard holds and what the open turn
/// wrote. Nobody else writes meanwhile, so what a command read still stands
/// when its writes apply.
#[derive(Debug)]
pub(crate) struct Area<S> {
    shared: Arc<Shared<S>>,
    placed: Placed,
}

impl<S> Clone for Area<S> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            placed: self.placed.clone(),
        }
    }
}

/// What the databases of a program share.
#[derive(Debug)]
struct Shared<S> {
    reached: Reached<S>,
    fence: Fence<S>,
    generation: Generation,
    names: Names,
    state: Mutex<State>,
    /// Wakes those who wait for a key to hold a value.
    wrote: Notify,
}

#[derive(Debug)]
struct State {
    phase: Phase,
    /// What the open turn wrote, by the keys of the shard.
    draft: BTreeMap<Vec<u8>, Left>,
    /// What it read of keys that expire soon, before it wrote them.
    seen: BTreeMap<Vec<u8>, Left>,
    /// Those of `seen` that the shard does not keep for the next run.
    unsaved: Seen,
    /// How long after its first run it runs.
    late: Duration,
    written: Written,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No turn is open: each command's writes go to the shard at once.
    Idle,
    /// Writes wait for the turn to end.
    Turn,
    /// It is unknown what a write did.
    Lost,
}

impl State {
    /// The moment it is for the program, if it is `now`.
    fn moment(&self, now: Deadline) -> Deadline {
        now.ago(self.late)
    }

    /// Notes what the open turn `read` by its time `now`.
    fn note(&mut self, read: BTreeMap<Vec<u8>, Left>, now: Deadline) {
        if self.phase != Phase::Turn {
            return;
        }
        for (key, left) in read {
            let Some((value, lifetime)) = left else {
                continue;
            };
            let Some(deadline) = lifetime.deadline() else {
                continue;
            };
            if deadline.since(now) <= SOON {
                let unsaved = (value.clone(), deadline);
                let _none = self.unsaved.insert(key.clone(), unsaved);
                let _absent = self.seen.insert(key, Some((value, lifetime)));
            }
        }
    }

    /// No turn is open any more.
    fn close(&mut self) {
        if self.phase == Phase::Turn {
            self.phase = Phase::Idle;
        }
        self.draft.clear();
        self.seen.clear();
        self.unsaved.clear();
        self.late = Duration::ZERO;
    }
}

/// When keys were last written, for `WATCH`.
#[derive(Debug, Default)]
struct Written {
    last: u64,
    /// What was watched before this may have been written since.
    since: u64,
    at: BTreeMap<Vec<u8>, u64>,
}

impl Written {
    fn note(&mut self, keys: impl Iterator<Item = Vec<u8>>) {
        self.last = self.last.saturating_add(1);
        self.at.extend(keys.map(|key| (key, self.last)));
        if self.at.len() > MOST_WRITTEN {
            self.at.clear();
            self.since = self.last;
        }
    }

    /// Whether `key` may have been written after `at`.
    fn after(&self, at: u64, key: &[u8]) -> bool {
        at < self.since || self.at.get(key).is_some_and(|written| *written > at)
    }
}

impl<S: Shards + Send + 'static> Area<S> {
    /// Database 0 of the program whose keys `names` names, which
    /// `generation` owns.
    pub(crate) fn new(
        reached: Reached<S>,
        fence: Fence<S>,
        generation: Generation,
        names: &Names,
    ) -> Self {
        let state = State {
            phase: Phase::Idle,
            draft: BTreeMap::new(),
            seen: BTreeMap::new(),
            unsaved: Seen::new(),
            late: Duration::ZERO,
            written: Written::default(),
        };
        Self {
            placed: Placed::new(names.database(0)),
            shared: Arc::new(Shared {
                reached,
                fence,
                generation,
                names: names.clone(),
                state: Mutex::new(state),
                wrote: Notify::new(),
            }),
        }
    }

    /// Database `number` of the same program.
    pub(crate) fn database(&self, number: u32) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            placed: Placed::new(self.shared.names.database(number)),
        }
    }

    /// Starts a run of a turn `now`: writes wait from now on, and time is as
    /// it was in the `first` run.
    pub(crate) fn open(&self, now: Deadline, first: FirstRun) {
        let mut state = self.shared.state.lock();
        if state.phase == Phase::Idle {
            let (began, seen) = first.into_parts();
            let seen = seen.into_iter();
            state.phase = Phase::Turn;
            state.late = now.since(began);
            state.seen = seen
                .map(|(key, (value, deadline))| (key, Some((value, Lifetime::Until(deadline)))))
                .collect();
        }
    }

    /// What the open turn read that the shard does not keep for its next run.
    pub(crate) fn newly_seen(&self) -> Seen {
        std::mem::take(&mut self.shared.state.lock().unsaved)
    }

    /// Ends the turn with `commit`, given what it wrote. No command runs
    /// meanwhile.
    pub(crate) fn end<T>(
        &self,
        commit: impl FnOnce(Vec<Op>) -> Result<T, PlotError>,
    ) -> Result<T, PlotError> {
        let mut state = self.shared.state.lock();
        sound(&state)?;
        let draft = state.draft.iter();
        let ops = draft.map(|(key, left)| op(key.clone(), left.clone()));
        let done = commit(ops.collect())?;
        state.close();
        drop(state);
        Ok(done)
    }

    /// Ends the turn, and what it wrote with it.
    pub(crate) fn forget(&self) {
        let mut state = self.shared.state.lock();
        let gone = std::mem::take(&mut state.draft);
        state.written.note(gone.into_keys());
        state.close();
    }

    /// Fails if it is unknown what the shard holds.
    pub(crate) fn sound(&self) -> Result<(), PlotError> {
        sound(&self.shared.state.lock())
    }

    /// Runs `run` on the keys, `ahead` read together before: its answer, once
    /// its writes are kept.
    fn on<T>(
        &self,
        ahead: &[&[u8]],
        run: impl FnOnce(&mut View<'_, S>, Deadline) -> Result<(T, WriteBatch), Error>,
    ) -> Result<T, Error> {
        let mut state = self.shared.state.lock();
        self.on_locked(&mut state, ahead, run)
    }

    fn on_locked<T>(
        &self,
        state: &mut MutexGuard<'_, State>,
        ahead: &[&[u8]],
        run: impl FnOnce(&mut View<'_, S>, Deadline) -> Result<(T, WriteBatch), Error>,
    ) -> Result<T, Error> {
        sound(state).map_err(|error| Error::Failed(error.to_string()))?;
        let now = state.moment(self.shared.reached.now());
        let mut view = self.view(state, now);
        view.fetch(ahead)?;
        let ran = run(&mut view, now);
        let read = view.into_read()?;
        state.note(read, now);
        let (answer, batch) = ran?;
        self.keep(state, &batch, now)?;
        Ok(answer)
    }

    fn view<'a>(&'a self, state: &'a State, now: Deadline) -> View<'a, S> {
        let over = [&state.seen, &state.draft];
        let is_open = state.phase == Phase::Turn;
        let soon = is_open.then(|| now.after(SOON));
        View::new(&self.shared.reached, &self.placed, over, soon)
    }

    /// Runs `run` on the keys as a script's commands run on them.
    fn local<T>(
        &self,
        ahead: &[&[u8]],
        run: impl FnOnce(&Local<'_, '_, View<'_, S>>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.on(ahead, |view, now| {
            let mut session = Session::new(now, view);
            let answer = run(&Local::new(&mut session))?;
            Ok((answer, session.into_batch()))
        })
    }

    /// Sends the writes of a command run `now` to the shard, or adds them to
    /// the turn.
    fn keep(&self, state: &mut State, batch: &WriteBatch, now: Deadline) -> Result<(), Error> {
        let writes = batch
            .ops()
            .iter()
            .map(|write| self.placed.write(write, now));
        let writes = writes.collect::<Result<BTreeMap<_, _>, _>>()?;
        if writes.is_empty() {
            return Ok(());
        }
        state.written.note(writes.keys().cloned());
        if state.phase == Phase::Turn {
            state.draft.extend(writes);
        } else {
            let ops = writes.into_iter().map(|(key, left)| op(key, left));
            let sent = self.shared.fence.run(self.shared.generation, ops.collect());
            if let Err(error) = sent {
                // It may still apply, over what a later command writes.
                state.phase = Phase::Lost;
                return Err(Error::Failed(error.to_string()));
            }
        }
        self.shared.wrote.notify_waiters();
        Ok(())
    }

    /// Runs `script`, unless `watched` was written since.
    fn script(&self, script: &Script, watched: Option<&Watched>) -> Result<Vec<Answer>, Error> {
        let ahead: Vec<_> = script.keys().collect();
        let mut state = self.shared.state.lock();
        if let Some(watched) = watched {
            let at = watched.on(ShardId::FIRST)?.at().get();
            let mut keys = watched.keys().map(|key| self.placed.inside(key));
            if keys.any(|key| state.written.after(at, &key)) {
                return Err(Error::Outdated);
            }
        }
        self.on_locked(&mut state, &ahead, |view, now| {
            let (batch, answers) = script
                .run(now, view)
                .map_err(|unread| Error::Failed(unread.to_string()))?
                .map_err(|failure| Error::Refused(Abort::Failed(failure)))?;
            Ok((answers, batch))
        })
    }
}

impl<S: Shards + Send + 'static> Keyspace for Area<S> {
    async fn get_all(&self, keys: &[Vec<u8>], quota: Quota) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.local(&ahead(keys), |local| at_once(local.get_all(keys, quota)))
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.on(&[], |_, _| Ok(((), batch)))
    }

    async fn run(&self, script: Script, quota: Quota) -> Result<Vec<Answer>, Error> {
        self.script(&script.within(quota), None)
    }

    async fn run_watching(
        &self,
        script: Script,
        watched: Watched,
        quota: Quota,
    ) -> Result<Vec<Answer>, Error> {
        self.script(&script.within(quota), Some(&watched))
    }

    async fn watch(&self, keys: &[Vec<u8>], _quota: Quota) -> Result<Watched, Error> {
        let at = Version::new(self.shared.state.lock().written.last);
        Ok(Watched::new(ShardId::FIRST, at, keys.iter().cloned()))
    }

    async fn blocked(&self, _keys: &[Vec<u8>], within: Duration) -> Result<(), Error> {
        // All clients share one thread, and a command gives it up only here:
        // so nothing was written since the client found nothing. Whether it
        // is woken or not, it tries again.
        let _woken = timeout(within, self.shared.wrote.notified()).await;
        Ok(())
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        let state = self.shared.state.lock();
        let now = state.moment(self.shared.reached.now());
        let page = self.view(&state, now).page(start, now);
        drop(state);
        page
    }

    async fn range(&self, span: &Span, quota: Quota) -> Result<Vec<KeyValue>, Error> {
        self.local(&[], |local| at_once(local.range(span, quota)))
    }

    async fn rank(&self, ranking: &Ranking, quota: Quota) -> Result<Ranked, Error> {
        let named = ranking.named();
        self.local(&ahead(&named), |local| at_once(local.rank(ranking, quota)))
    }

    async fn index(&self, indexing: &Indexing, quota: Quota) -> Result<Indexed, Error> {
        let named = indexing.named();
        self.local(&ahead(&named), |local| {
            at_once(local.index(indexing, quota))
        })
    }

    async fn call(&self, call: Call) -> Result<Vec<u8>, Error> {
        self.on(&[], |view, now| {
            let (reply, batch, _asked, stopped) = Kept::new(None, Allowance::DEFAULT)
                .run(&call, now, view)
                .map_err(|unread| Error::Failed(unread.to_string()))?
                .map_err(Error::Refused)?
                .into_parts();
            stopped.map_or_else(
                || Ok((reply.into_bytes(), batch)),
                |why| Err(Error::Refused(why)),
            )
        })
    }

    fn shard(&self, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn time(&self) -> Duration {
        let now = self.shared.reached.now();
        self.shared.state.lock().moment(now).since(Deadline::ZERO)
    }
}

/// What `answer` is, which waits for nothing.
fn at_once<T>(answer: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let waits = || Err(Error::Failed("the command waits".to_owned()));
    answer.now_or_never().unwrap_or_else(waits)
}

fn ahead(keys: &[Vec<u8>]) -> Vec<&[u8]> {
    keys.iter().map(Vec::as_slice).collect()
}

fn sound(state: &State) -> Result<(), PlotError> {
    match state.phase {
        Phase::Idle | Phase::Turn => Ok(()),
        Phase::Lost => Err(PlotError::Backend(
            "it is unknown what the program's last write did".to_owned(),
        )),
    }
}

/// Leaves `key` as `left` says.
///
/// [`Op::Take`] would leave a value whose lifetime ended where it is, and
/// what counts the members of a group counts those too: a value that ended
/// long ago removes whatever is there.
fn op(key: Vec<u8>, left: Left) -> Op {
    let ended = || (Vec::new(), Lifetime::Until(Deadline::ZERO));
    let (value, lifetime) = left.unwrap_or_else(ended);
    Op::Put {
        key,
        value,
        when: When::Always,
        lives: Lives::Ending(lifetime.deadline().map_or(Ends::Never, Ends::At)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::iter::once;
    use std::time::Duration;

    use oleaph_storage::{Deadline, Lifetime};

    use super::{MOST_WRITTEN, Phase, Seen, State, Written};

    fn key(number: usize) -> Vec<u8> {
        number.to_be_bytes().to_vec()
    }

    #[test]
    fn a_write_is_after_what_was_watched_before_it() {
        let mut written = Written::default();
        written.note(once(key(1)));
        let at = written.last;
        assert!(!written.after(at, &key(1)), "watched after it");
        written.note([key(1), key(2)].into_iter());
        assert!(written.after(at, &key(2)), "written since");
        assert!(!written.after(at, &key(3)), "never written");
        assert!(!written.after(written.last, &key(2)), "watched again");
    }

    #[test]
    fn forgotten_writes_count_as_any() {
        let mut written = Written::default();
        written.note((0..MOST_WRITTEN).map(key));
        let at = written.last;
        assert!(!written.after(at, b"other"), "still known");
        written.note(once(key(MOST_WRITTEN)));
        assert!(written.after(at, b"other"), "forgotten");
        assert!(!written.after(written.last, b"other"), "watched since");
    }
    #[test]
    fn a_turn_keeps_what_it_read_that_ends_within_the_hour() {
        let mut state = State {
            phase: Phase::Turn,
            draft: BTreeMap::new(),
            seen: BTreeMap::new(),
            unsaved: Seen::new(),
            late: Duration::ZERO,
            written: Written::default(),
        };
        let now = Deadline::from_millis(1_000);
        let hour = now.after(Duration::from_secs(3_600));
        let read = [
            (key(0), Lifetime::Until(hour)),
            (key(1), Lifetime::Until(hour.after(Duration::from_nanos(1)))),
            (key(2), Lifetime::Lasting),
        ];
        let read = read.map(|(key, lifetime)| (key, Some((b"value".to_vec(), lifetime))));
        state.note(BTreeMap::from(read), now);
        assert!(state.seen.keys().eq([&key(0)]), "{:?}", state.seen);
        assert!(state.unsaved.keys().eq([&key(0)]), "{:?}", state.unsaved);
    }
}
