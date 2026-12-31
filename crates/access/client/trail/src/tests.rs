//! What a follower tells of a space whose shards split, hold transactions back
//! and do not always answer, against all that the space changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_client::{Call, Reply, Request, Shards};
use oleaph_consensus::{History, NodeId};
use oleaph_feed::{Act, Changes, Entry};
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, End, Span, TxnId, Version};
use parking_lot::Mutex;
use proptest::prelude::*;

use super::{Error, Follower, Moment};

/// One shard of the space: what it changed, and the moment it cannot close
/// while it holds a transaction.
#[derive(Debug, Clone, Default)]
struct Held {
    epoch: u64,
    entries: Vec<Entry>,
    prepared: Option<u64>,
}

/// How a shard answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Voice {
    Silent,
    Whole,
    /// One moment at a time.
    Slow,
}

#[derive(Debug)]
struct State {
    clock: u64,
    shards: BTreeMap<u64, Held>,
    /// The shards that others learn of, each as of some epoch.
    map: BTreeMap<u64, u64>,
    /// The transaction between its two phases: its shards, and its moment.
    open: Option<(BTreeSet<u64>, u64)>,
    voice: Voice,
    /// All that committed.
    done: BTreeMap<u64, usize>,
}

struct Space(Mutex<State>);

#[derive(Debug, Clone)]
enum Step {
    /// Commits on the shards so numbered.
    Commit(Vec<prop::sample::Index>),
    /// Prepares on them.
    Prepare(Vec<prop::sample::Index>),
    /// Commits what is prepared.
    Decide,
    Split(prop::sample::Index),
    /// Tells others of the shards there are.
    Map,
    Voice(Voice),
    /// Has the follower ask.
    Follow,
}

fn at(moment: u64) -> Deadline {
    Deadline::from_nanos(moment)
}

impl State {
    fn new() -> Self {
        Self {
            clock: 1,
            shards: BTreeMap::from([(1, Held::default())]),
            map: BTreeMap::from([(1, 0)]),
            open: None,
            voice: Voice::Whole,
            done: BTreeMap::new(),
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.checked_add(1).unwrap();
        self.clock
    }

    fn pick(&self, picked: &[prop::sample::Index]) -> BTreeSet<u64> {
        let ids: Vec<_> = self.shards.keys().copied().collect();
        picked.iter().map(|index| *index.get(&ids)).collect()
    }

    fn commit(&mut self, on: &BTreeSet<u64>, moment: u64) {
        let act = Act::Removed(moment.to_le_bytes().to_vec());
        for id in on {
            let shard = self.shards.get_mut(id).unwrap();
            let version = Version::new(u64::try_from(shard.entries.len()).unwrap());
            let entry = Entry::new(version, at(moment), vec![act.clone()]);
            shard.entries.push(entry);
            shard.entries.sort_by_key(|held| held.moment);
        }
        if !on.is_empty() {
            let _new = self.done.insert(moment, on.len());
        }
    }

    /// What was done up to `moment`, and when what is prepared will be.
    fn up_to(&self, moment: u64) -> (Vec<(u64, usize)>, Option<u64>) {
        let done = self.done.range(..=moment).map(|(at, on)| (*at, *on));
        let open = self.open.as_ref().map(|(_, due)| *due);
        (done.collect(), open)
    }

    fn step(&mut self, step: &Step) {
        match step {
            Step::Commit(picked) => {
                let on = self.pick(picked);
                let moment = self.tick();
                self.commit(&on, moment);
            }
            Step::Prepare(picked) if self.open.is_none() => {
                let (on, now) = (self.pick(picked), self.tick());
                for id in &on {
                    self.shards.get_mut(id).unwrap().prepared = Some(now);
                }
                self.open = Some((on, self.tick()));
            }
            Step::Decide => {
                if let Some((on, moment)) = self.open.take() {
                    self.commit(&on, moment);
                    let shards = self.shards.values_mut();
                    let _prepared: Vec<_> = shards.map(|shard| shard.prepared.take()).collect();
                }
            }
            Step::Split(picked) => {
                let [id] = self.pick(&[*picked]).into_iter().collect::<Vec<_>>()[..] else {
                    panic!("one shard")
                };
                let new = self.tick();
                let shard = self.shards.get_mut(&id).unwrap();
                // One that holds a transaction does not split.
                if shard.prepared.is_none() {
                    shard.epoch = shard.epoch.checked_add(1).unwrap();
                    let epoch = shard.epoch;
                    let half = Held {
                        epoch,
                        ..Held::default()
                    };
                    let _new = self.shards.insert(new, half);
                }
            }
            Step::Map => {
                let shards = self.shards.iter();
                self.map = shards.map(|(id, shard)| (*id, shard.epoch)).collect();
            }
            Step::Voice(voice) => self.voice = *voice,
            Step::Prepare(_) | Step::Follow => {}
        }
    }

    /// What the shard `id` changed past `after`, up to `until`.
    fn history(&self, id: u64, (after, until): (Deadline, Deadline)) -> Option<History> {
        let shard = self.shards.get(&id)?;
        let closed = shard.prepared.unwrap_or(self.clock);
        let mut until = until.min(at(closed)).max(after);
        let entries = shard.entries.iter();
        let entries = entries.filter(|entry| entry.moment > after && entry.moment <= until);
        let mut entries: Vec<_> = entries.cloned().collect();
        match self.voice {
            Voice::Silent => return None,
            Voice::Slow => {
                until = entries.first().map_or(until, |entry| entry.moment);
                entries.retain(|entry| entry.moment <= until);
            }
            Voice::Whole => {}
        }
        Some(History::Changed {
            shard: named(id, shard.epoch),
            changes: Changes::new(entries, until),
        })
    }
}

fn named(id: u64, epoch: u64) -> Shard {
    let span = Span::new([], End::Unbounded).unwrap();
    Shard::new(SpaceId::DEFAULT, ShardId::new(id), span, Epoch::new(epoch))
}

impl Shards for Space {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        None
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        let map = self.0.lock().map.clone();
        let shards = map.into_iter().map(|(id, epoch)| named(id, epoch));
        shards.collect()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let Call::History(since) = call else {
            panic!("{call:?}")
        };
        let history = self.0.lock().history(shard.get(), since.time())?;
        Some(Reply::History(Box::new(history)))
    }

    fn now(&self) -> Deadline {
        at(self.0.lock().clock)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(0)
    }
}

/// How often each moment told of was committed at: on how many shards.
fn count(told: &[Moment]) -> Vec<(u64, usize)> {
    let count = |moment: &Moment| (moment.at.nanos(), moment.acts.len());
    told.iter().map(count).collect()
}

fn picked() -> impl Strategy<Value = Vec<prop::sample::Index>> {
    prop::collection::vec(any::<prop::sample::Index>(), 1..4)
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => picked().prop_map(Step::Commit),
        2 => picked().prop_map(Step::Prepare),
        2 => Just(Step::Decide),
        1 => any::<prop::sample::Index>().prop_map(Step::Split),
        1 => Just(Step::Map),
        1 => prop::sample::select(vec![Voice::Silent, Voice::Whole, Voice::Slow])
            .prop_map(Step::Voice),
        4 => Just(Step::Follow),
    ]
}

proptest! {
    //= docs/changes.md#what-it-promises
    //# **Nothing is missed**, though shards split, move or change their
    //# leaders.
    //= docs/changes.md#what-it-promises
    //# **The lines are in the order of their moments, and a transaction is on
    //# one line**, whichever shards it wrote to.
    #[test]
    fn all_is_told_once_and_in_order(steps in prop::collection::vec(step(), 1..60)) {
        let space = Arc::new(Space(Mutex::new(State::new())));
        let mut follower = Follower::new(Arc::clone(&space), SpaceId::DEFAULT, at(0));
        let mut told = Vec::new();
        let last = [Step::Decide, Step::Map, Step::Voice(Voice::Slow)];
        let rest = std::iter::repeat_n(Step::Follow, 200);
        for step in steps.into_iter().chain(last).chain(rest) {
            space.0.lock().step(&step);
            if matches!(step, Step::Follow) {
                let now = space.now();
                match follower.next(now).now_or_never().unwrap() {
                    Ok(moments) => told.extend(moments),
                    Err(error) => prop_assert!(matches!(error, Error::Unanswered(_))),
                }
                // Nothing up to there is missing already.
                let told_up_to = follower.told().nanos();
                let (done, open) = space.0.lock().up_to(told_up_to);
                prop_assert_eq!(count(&told), done);
                prop_assert!(open.is_none_or(|moment| moment > told_up_to));
            }
        }
        prop_assert_eq!(follower.told(), space.now());
    }
}

/// A shard, kept so: what each of its replicas tells of it, and what it does
/// when it is asked as one.
struct Says(Assurance, BTreeMap<NodeId, History>, History);

impl Shards for Says {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        None
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(self.0)
    }

    async fn refresh(&self) -> Vec<Shard> {
        vec![named(1, 0)]
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        Some(Reply::History(Box::new(self.2.clone())))
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        Some(self.1.keys().copied().collect())
    }

    async fn ask_one(&self, node: NodeId, _request: Request) -> Option<Reply> {
        let said = self.1.get(&node)?;
        Some(Reply::History(Box::new(said.clone())))
    }

    async fn pause(&self, _length: Duration) {}

    fn now(&self) -> Deadline {
        at(9)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(0)
    }
}

fn first(shards: Says) -> Result<Vec<Moment>, Error> {
    let mut follower = Follower::new(shards, SpaceId::DEFAULT, at(0));
    follower.next(at(9)).now_or_never().unwrap()
}

//= docs/changes.md#go-on-after-a-stop
//# If you were away for longer than that, `oleaph changes` says so and stops.
#[test]
fn what_the_leader_forgot_another_replica_tells() {
    let entry = Entry::new(Version::new(3), at(5), vec![Act::Removed(vec![1])]);
    let changes = Changes::new(vec![entry], at(9));
    let shard = named(1, 0);
    let others = [
        (NodeId::new(1), History::Forgotten(at(7))),
        (NodeId::new(2), History::Changed { shard, changes }),
    ];
    let forgotten = || History::Forgotten(at(7));
    let others = BTreeMap::from(others);
    let told = first(Says(Assurance::Cft, others.clone(), forgotten())).unwrap();
    assert_eq!(count(&told), [(5, 1)]);
    let alone = first(Says(Assurance::Cft, BTreeMap::new(), forgotten()));
    assert_eq!(alone, Err(Error::Forgotten(at(7))));
    // A single member of a committee may lie.
    let one = first(Says(Assurance::Bft, others, forgotten()));
    assert_eq!(one, Err(Error::Forgotten(at(7))));
    let unkept = first(Says(Assurance::Cft, BTreeMap::new(), History::Unkept));
    assert_eq!(unkept, Err(Error::Unkept(SpaceId::DEFAULT)));
}
