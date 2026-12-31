use std::collections::BTreeSet;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use oleaph_client::{
    Applied, AsOf, Attended, Call, Changes, Findings, Heed, Kept, Live, Look, Read, Reply, Request,
    Shards, Sight, Told, Trusting, Voice, What,
};
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, Reads, TxnId, Version};
use oleaph_watches::{Heard, Number, Placed, Reign, Word};
use parking_lot::Mutex;

use super::{Came, Ears, PATIENCE, Watch};
use crate::ear::Standing;

const REIGN: Reign = Reign::new(5);

/// A committee of which `asked` members watch what is read, each of which
/// tells what a test says: nothing, if that says so.
#[derive(Debug)]
struct Committee {
    now: Mutex<Deadline>,
    /// Who is asked for a read, in turn, if nobody is doubted.
    asked: Vec<u64>,
    /// What the member that is asked for changes tells, if anything.
    tells: Mutex<Vec<(u64, Changes)>>,
    doubted: Mutex<BTreeSet<NodeId>>,
}

fn at(millis: u64) -> Deadline {
    Deadline::from_millis(millis)
}

fn member(id: u64) -> Voice {
    Voice::Member(NodeId::new(id))
}

fn quiet(until: u64) -> Changes {
    Changes::new(Vec::new(), Heard::new(0), at(until))
}

/// A word of what was read first, at `moment`.
fn changed(number: u64, moment: u64) -> Changes {
    let word = Word::new(Number::new(number), at(moment));
    Changes::new(vec![word], Heard::new(number.saturating_add(1)), at(moment))
}

impl Committee {
    fn of(asked: &[u64]) -> Self {
        Self {
            now: Mutex::new(Deadline::ZERO),
            asked: asked.to_vec(),
            tells: Mutex::default(),
            doubted: Mutex::default(),
        }
    }

    /// Has `member` tell `changes` from now on.
    fn tell(&self, member: u64, changes: Changes) {
        let mut tells = self.tells.lock();
        tells.retain(|(other, _)| *other != member);
        tells.push((member, changes));
    }
}

impl Shards for Committee {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Bft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        None
    }

    fn now(&self) -> Deadline {
        *self.now.lock()
    }

    async fn pause(&self, length: Duration) {
        {
            let mut now = self.now.lock();
            *now = now.after(length);
        }
        // Whoever else waits goes on meanwhile.
        let mut waits = 1..=1;
        poll_fn(|context| {
            if waits.next().is_none() {
                return Poll::Ready(());
            }
            context.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(0)
    }

    async fn attend(&self, shard: ShardId, live: Live, trusting: Trusting<'_>) -> Option<Attended> {
        let doubted = match trusting {
            Trusting::Shard(doubted) => doubted,
            Trusting::Member(id) => {
                let asked = Request::Shard(shard, Call::Live(Box::new(live)));
                let reply = self.ask_one(id, asked).await?;
                return Some(Attended::of(Voice::Member(id), reply));
            }
            Trusting::Beside | _ => return None,
        };
        *self.doubted.lock() = doubted.clone();
        let told = self.asked.iter().map(|id| {
            let found = Findings::Sights(vec![Sight::Value(None)]);
            let kept = Kept::new(Placed::Watching, None, found);
            (member(*id), Told::new(REIGN, What::Kept(kept)))
        });
        Some(Attended::By(told.collect()))
    }

    async fn ask_one(&self, node: NodeId, _request: Request) -> Option<Reply> {
        let tells = self.tells.lock();
        let said = tells.iter().find(|(id, _)| *id == node.get());
        let said = said.map(|(_, changes)| changes.clone());
        drop(tells);
        let told = Told::new(REIGN, What::Changes(said?));
        Some(Reply::Told(Box::new(told)))
    }
}

/// What `future` comes to, which waits for nothing but pauses.
fn finish<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    let done = (0..1_000).find_map(|_| match future.as_mut().poll(&mut context) {
        Poll::Ready(done) => Some(done),
        Poll::Pending => None,
    });
    done.expect("it waits for something else")
}

/// Reads as of `moment`, by whoever `committee` asks.
fn read(ears: &Ears, committee: &Committee, moment: u64) -> Watch {
    let looks = vec![Look::Value(b"a".to_vec())];
    let read = Read::Looks(AsOf::new(at(moment), looks));
    let asked = (ShardId::FIRST, read, Reads::Agreed);
    let bell = Arc::default();
    let came = finish(ears.read(committee, asked, &bell));
    let Some(Came::Found {
        watch: Some(watch), ..
    }) = came
    else {
        panic!("nobody watches: {came:?}");
    };
    watch
}

/// Hears whether what `watch` looks at stands at `moment`.
fn hear(ears: &Ears, committee: &Committee, watch: &Watch, moment: u64) -> Standing {
    finish(ears.hear(committee, watch, at(moment)));
    watch.standing(at(moment))
}

#[test]
fn it_stands_once_each_who_watches_says_so_and_not_once_one_says_otherwise() {
    let ears = Ears::new().unwrap();
    let committee = Committee::of(&[1, 2]);
    let watch = read(&ears, &committee, 10);
    assert_eq!(watch.standing(at(10)), Standing::Stands);
    assert_eq!(watch.standing(at(20)), Standing::Unheard);
    committee.tell(1, quiet(30));
    committee.tell(2, quiet(20));
    assert_eq!(hear(&ears, &committee, &watch, 20), Standing::Stands);
    let known = (watch.through(), watch.quiet(), watch.end());
    assert_eq!(known, (at(20), at(20), None), "the least of them");

    committee.tell(2, changed(0, 25));
    assert_eq!(hear(&ears, &committee, &watch, 30), Standing::Over);
    assert_eq!(watch.standing(at(24)), Standing::Stands);
    assert_eq!(watch.end(), Some(at(25)));
}

#[test]
fn a_member_that_never_says_so_is_not_waited_for_and_asked_last() {
    let ears = Ears::new().unwrap();
    let committee = Committee::of(&[1, 2]);
    let watch = read(&ears, &committee, 0);
    let until = u64::try_from(PATIENCE.as_millis()).unwrap() * 2;
    committee.tell(1, quiet(until));
    assert_eq!(hear(&ears, &committee, &watch, until), Standing::Over);
    let waited = committee.now();
    assert!(waited >= Deadline::ZERO.after(PATIENCE), "{waited}");
    let _watch = read(&ears, &committee, until);
    assert_eq!(*committee.doubted.lock(), [NodeId::new(2)].into());
}

/// Has member 2 say `times` times that something changed, which member 1 tells
/// `of` at once: who is asked last after that.
fn doubted(times: u64, tells: impl Fn(u64) -> Changes) -> BTreeSet<NodeId> {
    let ears = Ears::new().unwrap();
    let committee = Committee::of(&[1, 2]);
    for (nth, now) in (0..times).zip((0..).step_by(100)) {
        let watch = read(&ears, &committee, now);
        committee.tell(2, changed(nth, now.saturating_add(10)));
        let standing = hear(&ears, &committee, &watch, now.saturating_add(20));
        assert_eq!(standing, Standing::Over);
        drop(watch);
        // Whoever listens settles what is open, and hears the others on.
        ears.contests.settle(&ears.doubts, committee.now());
        committee.tell(1, tells(nth));
        let _member = listened(&ears, &committee, 1);
        ears.contests.settle(&ears.doubts, committee.now());
        *committee.now.lock() = at(now.saturating_add(100));
    }
    let _watch = read(&ears, &committee, times.saturating_mul(100));
    committee.doubted.lock().clone()
}

/// Has the ear of the member `id` hear once more.
fn listened(ears: &Ears, committee: &Committee, id: u64) -> Option<bool> {
    let ear = {
        let all = ears.by_shard.lock();
        Arc::clone(all.get(&ShardId::FIRST)?.ears.get(&member(id))?)
    };
    let heed = |heard| Heed::new(heard, Deadline::ZERO);
    Some(finish(ears.ask(committee, &ear, heed)))
}

//= docs/live.md#on-bft-spaces
//# is asked last once it was alone with that three times in a minute
#[test]
fn who_alone_says_that_it_changed_three_times_is_asked_last() {
    let denies = |nth: u64| quiet(nth * 100 + 99);
    assert_eq!(doubted(2, denies), BTreeSet::new());
    assert_eq!(doubted(3, denies), [NodeId::new(2)].into());
    let agrees = |nth: u64| changed(nth, nth * 100 + 10);
    assert_eq!(doubted(3, agrees), BTreeSet::new(), "it did change");
}

#[test]
fn what_nobody_reads_any_more_is_watched_by_nobody() {
    let ears = Ears::new().unwrap();
    let watch = read(&ears, &Committee::of(&[1, 2]), 0);
    let _other = read(&ears, &Committee::of(&[2, 3]), 0);
    drop(watch);
    let heed = || Heed::new((Reign::new(0), Heard::new(0)), Deadline::ZERO);
    let left = |id| {
        let all = ears.by_shard.lock();
        let sides = all.get(&ShardId::FIRST).expect("somebody reads");
        assert!(sides.reading.is_empty(), "both are read");
        let ear = Arc::clone(sides.ears.get(&member(id)).expect("it was asked"));
        drop(all);
        ear.ask(9).heed(|_| heed())
    };
    let (first, second) = (Number::new(0), Number::new(1));
    assert_eq!(left(1), heed().leaving(vec![second, first]));
    assert_eq!(left(2), heed().leaving(vec![first]));
    assert_eq!(left(3), heed());
}

#[test]
fn it_remains_once_each_who_watches_says_so() {
    let ears = Ears::new().unwrap();
    let committee = Committee::of(&[1, 2]);
    let watch = read(&ears, &committee, 10);
    let remains = || finish(ears.remains(&committee, &watch));
    let at_version = |version| quiet(0).once(Applied::Through(Version::new(version)));
    committee.tell(1, at_version(3));
    committee.tell(2, at_version(4));
    assert!(remains());
    committee.tell(2, quiet(0).once(Applied::Open(at(5))));
    assert!(!remains(), "one may lack some");
    assert_eq!(
        watch.standing(at(10)),
        Standing::Stands,
        "and hear of it yet"
    );
    committee.tell(2, changed(0, 25));
    assert!(!remains());
}

#[test]
fn what_a_member_that_does_not_answer_watches_is_over_at_once() {
    let ears = Ears::new().unwrap();
    let committee = Committee::of(&[1, 2]);
    let watch = read(&ears, &committee, 10);
    committee.tell(1, quiet(0).once(Applied::Through(Version::new(3))));
    assert!(!finish(ears.remains(&committee, &watch)));
    assert_eq!(watch.standing(at(20)), Standing::Over);
    let _other = read(&ears, &committee, 20);
    assert_eq!(*committee.doubted.lock(), BTreeSet::from([NodeId::new(2)]));
}
