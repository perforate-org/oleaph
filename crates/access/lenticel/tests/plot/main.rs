//! A Plot on one shard, reached through the client.

#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::future::join;
use lenticel_conformance::{
    answers_like_memory, calls, claim_and_keep, keeps_a_lease, passes_on_offers,
};
use lenticel_core::{
    Arrival, Board as _, CursorAdvance, Draft, EffectKey, EffectOccurrence, EffectRecord,
    EffectSlot, FencedCommand, Generation, Held, Holder, Identity, InputPos, KeyExpiry, Lease as _,
    PlotError, PlotStore as _, ReceivedEvent, Reception, SessionBootstrap, TurnCommit, TurnId,
    TurnOrigin, TurnTrigger, UpstreamCursor, WriteOp,
};
use oleaph_client::{Call, Faced, Reply, Shards};
use oleaph_lenticel::{DaemonName, OleaphBoard, OleaphLease, OleaphPlot};
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Allowance, AppName, Body, Command, Cut, Deadline, Editions, Export, KvState, Language,
    Op, Outcome, Retention, Script, TxnId, Version, When, WriteBatch,
};
use parking_lot::Mutex;
use proptest::prelude::*;
use tokio::runtime::Runtime;

mod apps;
mod courier;
mod fetcher;
mod mailbox;
mod redis;

/// What becomes of the next writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Answered,
    /// It applies, but its answer is lost.
    Unanswered,
    /// So do all after it.
    Silent,
}

/// One shard that applies each write at once, as its leader does once a
/// majority holds it.
#[derive(Debug)]
struct OneShard {
    state: Mutex<(KvState, Fate)>,
    now: AtomicU64,
    /// How many calls it answered.
    asked: AtomicU64,
    /// How many keys it told of, by their places.
    told: AtomicU64,
    /// How many of the next calls of apps apply, but their answers are lost.
    lost: AtomicU64,
    /// Its state as the disks hold it, which are synced when something waits
    /// for that.
    kept: Mutex<KvState>,
    /// How many ticks waited for the disks.
    ticks: AtomicU64,
    /// How many of the next ticks come to nothing.
    idle: AtomicU64,
}

impl OneShard {
    fn new() -> Self {
        Self {
            state: Mutex::new((KvState::new(Retention::DEFAULT), Fate::Answered)),
            // Before any deadline of the random calls.
            now: AtomicU64::new(1),
            asked: AtomicU64::new(0),
            told: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            kept: Mutex::new(KvState::new(Retention::DEFAULT)),
            ticks: AtomicU64::new(0),
            idle: AtomicU64::new(0),
        }
    }

    /// The power goes: what no disk held is lost.
    fn lose_power(&self) {
        self.state.lock().0 = self.kept.lock().clone();
    }

    /// Takes one off `count`: whether it was above zero.
    fn took_one(count: &AtomicU64) -> bool {
        let one_less = |left: u64| left.checked_sub(1);
        let ordering = (Ordering::Relaxed, Ordering::Relaxed);
        count.fetch_update(ordering.0, ordering.1, one_less).is_ok()
    }

    fn lose_next_answer(&self) {
        self.state.lock().1 = Fate::Unanswered;
    }

    fn lose_every_answer(&self) {
        self.state.lock().1 = Fate::Silent;
    }

    fn apply(&self, command: Command) -> Option<Outcome> {
        let now = self.now();
        // A leader answers those itself.
        let reads = |op: &Op| matches!(op, Op::Get { .. } | Op::Lifetime { .. });
        let only_reads =
            matches!(&command, Command::Script(script) if script.ops().iter().all(reads));
        let ticks = command == Command::Tick;
        if ticks && Self::took_one(&self.idle) {
            return None;
        }
        let (state, fate) = &mut *self.state.lock();
        let next = Version::new(state.version().get().checked_add(1)?);
        let outcome = state.apply_at(next, now, command).unwrap();
        if ticks {
            let _before = self.ticks.fetch_add(1, Ordering::Relaxed);
            self.kept.lock().clone_from(state);
        }
        let answered = only_reads || *fate == Fate::Answered;
        if !only_reads && *fate == Fate::Unanswered {
            *fate = Fate::Answered;
        }
        answered.then_some(outcome)
    }

    fn lose_answers_of_apps(&self, calls: u64) {
        self.lost.store(calls, Ordering::Relaxed);
    }

    /// Whether the answer to a call of an app is lost.
    fn loses_call(&self) -> bool {
        Self::took_one(&self.lost)
    }

    /// Deletes every key that has `name` in it.
    fn delete_all(&self, name: &[u8]) {
        let keys: Vec<_> = {
            let state = &self.state.lock().0;
            let held = state.range(Bound::Unbounded, Bound::Unbounded);
            held.map(|entry| entry.unwrap().0.into_owned()).collect()
        };
        let named = |key: &Vec<u8>| key.windows(name.len()).any(|part| part == name);
        let named = keys.into_iter().filter(named);
        let batch = named.fold(WriteBatch::new(), WriteBatch::delete);
        let _deleted = self.apply(Command::Kv(batch));
    }

    /// How many keys hold a value.
    fn len(&self) -> usize {
        let state = &self.state.lock().0;
        let latest = state.latest_by(self.now());
        latest.range(Bound::Unbounded, Bound::Unbounded).count()
    }

    /// How `app` meets the web.
    fn face(&self, app: &AppName) -> Reply {
        let Some((editions, allowance)) = self.installed(SpaceId::DEFAULT, app) else {
            return Reply::Refused(Abort::Uninstalled);
        };
        let digest = editions.shown(None).unwrap();
        let body = self.state.lock().0.procedure(digest).unwrap();
        let body = Body::new(digest, &body, allowance);
        let face = oleaph_storage::face(Language::Wasm, body);
        Reply::Face(digest, Faced::new(face, allowance.bodies()))
    }
}

impl Shards for OneShard {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        vec![Shard::whole(SpaceId::DEFAULT, ShardId::FIRST)]
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the store makes no other call"
    )]
    async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
        // Those who ask at the same time take turns.
        tokio::task::yield_now().await;
        let now = self.now();
        let _before = self.asked.fetch_add(1, Ordering::Relaxed);
        match call {
            Call::Propose(command) => {
                let calls = matches!(command, Command::Call(_));
                let applied = self.apply(command).map(Reply::Applied);
                applied.filter(|_| !(calls && self.loses_call()))
            }
            Call::Face(shown) => Some(self.face(shown.app())),
            Call::Latest(keys, _) => {
                let state = &self.state.lock().0;
                let latest = state.latest_by(now);
                let held = keys.iter().map(|key| latest.get(key).unwrap());
                let values = held.map(|value| value.map(std::borrow::Cow::into_owned));
                Some(Reply::Values(state.version(), values.collect()))
            }
            Call::LatestRange(window) => {
                let state = &self.state.lock().0;
                let latest = state.latest_by(now);
                let held = latest.window(&window);
                let entries = held.map(|entry| {
                    let (key, value) = entry.unwrap();
                    (key.into_owned(), value.into_owned())
                });
                Some(Reply::Entries(entries.collect()))
            }
            Call::LatestSlice(span, slicing) => {
                let state = &self.state.lock().0;
                let slice = slicing.read(&span, &mut state.latest_by(now)).unwrap();
                let keys = slice.clone().into_keys().len();
                let keys = u64::try_from(keys).unwrap();
                let _told = self.told.fetch_add(keys, Ordering::Relaxed);
                Some(Reply::Slice(slice))
            }
            Call::Begin => {
                let shard = Shard::whole(SpaceId::DEFAULT, ShardId::FIRST);
                let at = self.state.lock().0.version();
                Some(Reply::Begun { shard, at })
            }
            Call::Parcel { at, span } => {
                let few = NonZeroU64::new(200).unwrap();
                let mut export = Export::new(span, at, Cut::new(few, few));
                let parcel = export.next_parcel(&self.state.lock().0).unwrap();
                Some(Reply::Parcel(parcel.unwrap()))
            }
            _ => None,
        }
    }

    fn installed(&self, _space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        let state = &self.state.lock().0;
        let (_, editions) = state.apps().find(|(name, _)| *name == app)?;
        Some((editions.clone(), state.allowance()))
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(self.now.load(Ordering::Relaxed))
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

/// How long the leases of the tests last.
const TERM: Duration = Duration::from_secs(6);

/// A shard, and a runtime for the tasks that reach it.
struct Cluster {
    shard: Arc<OneShard>,
    runtime: Runtime,
}

impl Cluster {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        Self {
            shard: Arc::new(OneShard::new()),
            runtime,
        }
    }

    /// Moves the shard's clock on.
    fn pass(&self, passed: Duration) {
        let millis = u64::try_from(passed.as_millis()).unwrap();
        let _before = self.shard.now.fetch_add(millis, Ordering::Relaxed);
    }

    fn plot(&self, daemon: &str) -> OleaphPlot<OneShard> {
        OleaphPlot::new(
            Arc::clone(&self.shard),
            SpaceId::DEFAULT,
            &daemon.parse::<DaemonName>().unwrap(),
            self.runtime.handle().clone(),
        )
    }

    fn lease(&self, daemon: &str) -> OleaphLease<OneShard> {
        OleaphLease::new(
            Arc::clone(&self.shard),
            SpaceId::DEFAULT,
            &daemon.parse::<DaemonName>().unwrap(),
            self.runtime.handle().clone(),
        )
    }
}

#[test]
fn the_first_runner_makes_the_secret_that_all_runners_have() {
    let cluster = Cluster::new();
    let of = |daemon: &str, drawn: u8| {
        let plot = cluster.plot(daemon);
        cluster.runtime.block_on(plot.secret([drawn; 32])).unwrap()
    };
    let secret = of("bot", 1);
    assert_eq!(secret.as_str(), "01".repeat(32), "what was drawn");
    assert_eq!(format!("{secret:?}"), "Secret(..)", "not for a log");
    assert_eq!(of("bot", 2), secret, "on another machine");
    assert_ne!(of("other", 3), secret, "another daemon");

    // Both find none, and the shard says who came first.
    let plots = [cluster.plot("new"), cluster.plot("new")];
    let both = async {
        let [one, two] = plots.each_ref();
        join(one.secret([4; 32]), two.secret([5; 32])).await
    };
    let (made, found) = cluster.runtime.block_on(both);
    assert_eq!(made.unwrap(), found.unwrap(), "the same");
}

#[test]
fn no_two_runners_get_one_generation_though_the_power_goes() {
    let cluster = Cluster::new();
    let claim = || cluster.plot("bot").claim().unwrap().generation();
    let first = claim();
    cluster.shard.lose_power();
    assert!(claim() > first, "the first may run still");
    cluster.shard.idle.store(1, Ordering::Relaxed);
    assert!(cluster.plot("bot").claim().is_err(), "no disk may hold it");
}

proptest! {
    #[test]
    fn answers_like_a_memory_plot(calls in prop::collection::vec(calls(), 1..60)) {
        answers_like_memory(&mut Cluster::new().plot("bot"), &calls);
    }
}

fn event(at: u16) -> UpstreamCursor {
    UpstreamCursor::new(1, at.to_be_bytes().to_vec())
}

fn arrival(at: u16) -> Arrival {
    Arrival::Event(ReceivedEvent::new(event(at), vec![7]))
}

fn request() -> EffectSlot {
    let key = EffectKey::new("GET", format!("/{}", "long".repeat(5_000)), [0; 32]);
    EffectSlot::new(TurnId::FIRST, key, EffectOccurrence::FIRST)
}

/// Ends the first turn, of event 1, which sent [`request`].
fn end_first_turn(
    plot: &mut OleaphPlot<OneShard>,
    generation: Generation,
    draft: &Draft,
) -> Result<(), PlotError> {
    let advance = CursorAdvance::try_new(InputPos::ZERO, InputPos::new(1))?;
    let consumed = BTreeSet::from([(request().key().clone(), request().occurrence())]);
    let cursor = event(1);
    let origin = TurnOrigin::Upstream(&cursor);
    let commit = TurnCommit::new(generation, TurnId::FIRST, advance, origin, draft);
    plot.commit_turn(&commit.with_consumed(&consumed))
}

#[test]
fn an_older_owner_can_write_nothing() {
    let cluster = Cluster::new();
    let (mut old, mut new) = (cluster.plot("bot"), cluster.plot("bot"));
    let g1 = old.claim().unwrap().generation();
    let first = TurnTrigger::Upstream(event(1));
    let _opened = old.open_turn(g1, InputPos::ZERO, first.clone()).unwrap();
    let _new = old.record_intent(g1, request()).unwrap();

    let g2 = new.claim().unwrap().generation();
    let stale = PlotError::StaleGeneration {
        attempted: g1,
        current: Some(g2),
    };
    assert_eq!(old.verify_generation(g1), Err(stale.clone()), "check");
    assert_eq!(
        old.record_intent(g1, request()),
        Err(stale.clone()),
        "an answer from memory needs the fence too"
    );
    let mut draft = Draft::new();
    draft.put(b"k".to_vec(), b"old".to_vec());
    assert_eq!(end_first_turn(&mut old, g1, &draft), Err(stale), "commit");
    assert_eq!(new.read(b"k").unwrap(), None, "nor the program's data");

    let opened = new.open_turn(g2, InputPos::ZERO, first).unwrap();
    assert_eq!(opened.attempts(), 2, "the turn is still there");
    let records: Vec<_> = opened.prior_effects().values().collect();
    assert_eq!(records, [&EffectRecord::InFlight], "journal handed over");
}

#[test]
fn a_write_whose_answer_is_lost_ends_the_ownership() {
    let cluster = Cluster::new();
    let mut plot = cluster.plot("bot");
    let g1 = plot.claim().unwrap().generation();
    cluster.shard.lose_next_answer();
    let session = SessionBootstrap::new(1, vec![1], vec![1], vec![1]);
    let lost = plot.save_session_bootstrap(g1, &session);
    assert!(matches!(lost, Err(PlotError::Backend(_))), "{lost:?}");
    let after = plot.verify_generation(g1);
    assert!(matches!(after, Err(PlotError::Backend(_))), "{after:?}");

    let again = plot.claim().unwrap();
    assert_eq!(Some(again.generation()), Generation::from_raw(2), "fenced");
    assert_eq!(again.session_bootstrap(), Some(&session), "it had applied");
}

#[test]
fn a_claim_whose_answer_is_lost_is_sent_again() {
    let cluster = Cluster::new();
    let mut plot = cluster.plot("bot");
    cluster.shard.lose_next_answer();
    let claimed = plot.claim().unwrap().generation();
    assert_eq!(Some(claimed), Generation::from_raw(2), "one was skipped");
    assert_eq!(plot.verify_generation(claimed), Ok(()), "the owner");
}

#[test]
fn a_claim_that_nobody_answers_fails() {
    let cluster = Cluster::new();
    cluster.shard.lose_every_answer();
    let refused = cluster.plot("bot").claim();
    assert!(matches!(refused, Err(PlotError::Backend(_))), "{refused:?}");
}

#[test]
fn a_turn_that_ends_leaves_no_keys_of_its_own() {
    let cluster = Cluster::new();
    let mut plot = cluster.plot("bot");
    let g = plot.claim().unwrap().generation();
    let _passed = plot.receive(g, &Arrival::Passed(event(0))).unwrap();
    let before = cluster.shard.len();
    let _event = plot.receive(g, &arrival(1)).unwrap();
    let trigger = TurnTrigger::Upstream(event(1));
    let _opened = plot.open_turn(g, InputPos::ZERO, trigger).unwrap();
    let _new = plot.record_intent(g, request()).unwrap();
    assert_eq!(
        cluster.shard.len(),
        before + 4,
        "position, turn, event, request"
    );
    end_first_turn(&mut plot, g, &Draft::new()).unwrap();
    assert_eq!(cluster.shard.len(), before + 1, "the position stays");
}

#[test]
fn an_event_that_comes_again_is_known_to_the_next_owner() {
    let named = |at: u16, name: u8, now: u64| {
        let event = ReceivedEvent::new(event(at), vec![name]);
        Arrival::Named(event, Identity::new([name; 32], now, now + 10))
    };
    let cluster = Cluster::new();
    let mut plot = cluster.plot("bot");
    let g1 = plot.claim().unwrap().generation();
    assert_eq!(plot.receive(g1, &named(1, 1, 0)), Ok(Reception::New));
    let g2 = plot.claim().unwrap().generation();
    let before = cluster.shard.len();
    assert_eq!(plot.receive(g2, &named(2, 1, 9)), Ok(Reception::Known));
    assert_eq!(cluster.shard.len(), before, "nothing is written");
    // Its time is over once the next one arrives, which takes its place.
    assert_eq!(plot.receive(g2, &named(2, 2, 10)), Ok(Reception::New));
    assert_eq!(cluster.shard.len(), before + 1, "one more event waits");
    assert_eq!(plot.claim().unwrap().inbox().len(), 2, "both wait");
}

#[test]
fn many_events_wait_in_the_order_they_came() {
    let cluster = Cluster::new();
    let mut plot = cluster.plot("bot");
    let g1 = plot.claim().unwrap().generation();
    for at in 1..=300 {
        let _new = plot.receive(g1, &arrival(at)).unwrap();
    }
    let g2 = plot.claim().unwrap().generation();
    let _new = plot.receive(g2, &arrival(301)).unwrap();
    let last = plot.claim().unwrap();
    let waiting: Vec<_> = last.inbox().iter().map(|e| e.cursor().clone()).collect();
    assert_eq!(waiting, (1..=301).map(event).collect::<Vec<_>>());
}

#[test]
fn what_the_program_stores_expires_as_it_asked() {
    let cluster = Cluster::new();
    let mut plot = cluster.plot("bot");
    let g = plot.claim().unwrap().generation();
    let mut put = |value: &[u8], expiry| {
        let write = WriteOp::put_with_expiry(b"k".to_vec(), value.to_vec(), expiry);
        let _applied = plot
            .execute_fenced(g, &FencedCommand::Write(write))
            .unwrap();
    };
    put(b"1", KeyExpiry::AfterMs(10));
    put(b"2", KeyExpiry::PreserveExisting);
    let read = |now| {
        cluster.shard.now.store(now, Ordering::Relaxed);
        cluster.plot("bot").read(b"k").unwrap()
    };
    assert_eq!(read(10).as_deref(), Some(b"2".as_slice()), "lives on");
    assert_eq!(read(11), None, "10 ms after the first write");
    put(b"3", KeyExpiry::Persistent);
    assert_eq!(read(u64::MAX).as_deref(), Some(b"3".as_slice()), "for good");
}

#[test]
fn daemons_do_not_see_each_other() {
    let cluster = Cluster::new();
    let (mut one, mut other) = (cluster.plot("one"), cluster.plot("other"));
    let g = one.claim().unwrap().generation();
    let _new = one.receive(g, &arrival(1)).unwrap();
    let write = WriteOp::put(b"k".to_vec(), b"v".to_vec());
    let _applied = one.execute_fenced(g, &FencedCommand::Write(write)).unwrap();
    let claimed = other.claim().unwrap();
    assert_eq!(claimed.generation(), Generation::INITIAL, "its own fence");
    assert!(claimed.inbox().is_empty(), "its own events");
    assert_eq!(other.read(b"k").unwrap(), None, "its own data");
    assert_eq!(one.verify_generation(g), Ok(()), "still the owner");
}

#[test]
fn a_plot_of_another_version_is_not_claimed() {
    let cluster = Cluster::new();
    let format = oleaph_storage::group::key(b"{bot}:__lenticel:format", b"s");
    let written = Script::new().put(format, "2", When::Always);
    let _outcome = cluster.shard.apply(Command::Script(written));
    let refused = cluster.plot("bot").claim();
    assert!(
        matches!(&refused, Err(PlotError::Backend(why)) if why.contains("format 2")),
        "{refused:?}"
    );
}

#[test]
fn a_board_passes_events_to_the_owner() {
    let cluster = Cluster::new();
    let daemon = "bot".parse::<DaemonName>().unwrap();
    let runtime = cluster.runtime.handle().clone();
    let shard = Arc::clone(&cluster.shard);
    let mut board = OleaphBoard::new(shard, SpaceId::DEFAULT, &daemon, runtime);
    passes_on_offers(&mut board, |_, arrival| {
        claim_and_keep(&mut cluster.plot("bot"), arrival);
    });
    let offers = |left: &mut OleaphBoard<_>| left.offers().unwrap().len();
    assert!(offers(&mut board) > 0, "some are left");
    cluster.pass(Duration::from_secs(1));
    assert_eq!(offers(&mut board), 0, "too old by now");
}

//= docs/daemons.md#oleaph-daemons
//# one of them runs the program and the others wait
#[test]
fn a_lease_has_one_holder_at_a_time() {
    let cluster = Cluster::new();
    keeps_a_lease(&mut cluster.lease("bot"), |passed| cluster.pass(passed));
}

#[test]
fn a_lease_whose_answer_is_lost_is_still_held() {
    let cluster = Cluster::new();
    let mut lease = cluster.lease("bot");
    let (one, other) = (Holder::random(), Holder::random());
    cluster.shard.lose_next_answer();
    let lost = lease.hold(one, TERM);
    assert!(lost.is_err(), "{lost:?}");
    assert_eq!(lease.hold(other, TERM), Ok(Held::ByAnother), "it applied");
    assert_eq!(lease.hold(one, TERM), Ok(Held::ByCaller), "asked again");
}

//= docs/daemons.md#oleaph-daemons
//# another continues from the same point
#[test]
fn only_the_holder_of_the_lease_claims() {
    let cluster = Cluster::new();
    let [mut one, mut other] = [(); 2].map(|()| {
        let lease = cluster.lease("bot");
        (
            cluster.plot("bot").claimed_with(&lease),
            lease,
            Holder::random(),
        )
    });
    let refused = |claimed: Result<lenticel_core::PlotSnapshot, PlotError>| {
        assert!(matches!(claimed, Err(PlotError::Backend(_))), "{claimed:?}");
    };
    refused(one.0.claim());
    assert_eq!(one.1.hold(one.2, TERM), Ok(Held::ByCaller));
    let generation = one.0.claim().unwrap().generation();
    assert_eq!(generation, Generation::INITIAL);

    assert_eq!(other.1.hold(other.2, TERM), Ok(Held::ByAnother));
    refused(other.0.claim());
    assert_eq!(one.0.verify_generation(generation), Ok(()), "not disturbed");

    cluster.pass(TERM);
    refused(one.0.claim());
    assert_eq!(other.1.hold(other.2, TERM), Ok(Held::ByCaller));
    refused(one.0.claim());
    let next = other.0.claim().unwrap().generation();
    assert_eq!(Ok(next), generation.next());

    cluster.pass(TERM);
    refused(other.0.claim());
}

#[test]
fn a_lease_is_apart_from_the_plot_and_from_other_daemons() {
    let cluster = Cluster::new();
    let holder = Holder::random();
    let held = cluster.lease("bot").hold(holder, TERM);
    assert_eq!(held, Ok(Held::ByCaller), "free");
    let apart = cluster.lease("other").hold(Holder::random(), TERM);
    assert_eq!(apart, Ok(Held::ByCaller), "of its own");
    let mut plot = cluster.plot("bot");
    let generation = plot.claim().unwrap().generation();
    assert_eq!(generation, Generation::INITIAL, "the lease raises nothing");
    assert_eq!(plot.verify_generation(generation), Ok(()), "the owner");
}
