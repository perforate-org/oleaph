//! What a listener is told of a shard that a simulated cluster keeps, how soon,
//! and how often its questions run for that.

mod copies;
mod once;
mod tidings;
mod worked;

use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::future::{Either, join, select};
use lara_graph::{Direction, EdgeLabel};
use oleaph_client::{Call, Direct, Reply, Shards};
use oleaph_graph::{Change, Ends, GlobalVertexId, Neighbors};
use oleaph_meta::Assurance;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_sim::{Cluster, Faults};
use oleaph_storage::{
    Abort, Access, Allowance, AppName, Body, Calling, Deadline, Editions, Failure, Interpret,
    Interpreted, Language, Library, Lifetime, Quota, Shown, TxnId, WriteBatch, interpret_with,
};
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

use crate::{Found, Keeper, Listening, News, Session, Source, Unfound};

/// How often a leader is asked at most in one test: more is one that is asked
/// without a pause.
const MOST_ASKED: usize = 5_000;

/// How long to wait for news that is to come.
const PATIENCE: Duration = Duration::from_secs(60);

const FOLLOWS: EdgeLabel = EdgeLabel::new(3);

const fn secs(count: u64) -> Duration {
    Duration::from_secs(count)
}

/// Whether the leader answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leader {
    Answers,
    IsSilent,
}

/// A cluster, and how long each question to its leaders waits for a change:
/// `None` for one that is no question for changes.
struct World {
    cluster: Cluster,
    leader: Mutex<Leader>,
    asked: Mutex<Vec<Option<Duration>>>,
}

impl World {
    fn direct(&self) -> Direct<'_, Cluster> {
        Direct::new(&self.cluster)
    }

    async fn write(&self, batch: WriteBatch) {
        let _version = self.direct().write(SpaceId::DEFAULT, batch).await.unwrap();
    }

    async fn put(&self, key: &str, value: &str) {
        self.write(WriteBatch::new().put(key, value)).await;
    }

    async fn vertex(&self) -> GlobalVertexId {
        let added = self.direct().add_vertex(SpaceId::DEFAULT, &[], &[]);
        added.await.unwrap().unwrap()
    }

    /// How often its leaders were asked.
    fn asked(&self) -> usize {
        self.asked.lock().len()
    }

    /// How often they were asked for changes at once.
    fn hurried(&self) -> usize {
        let asked = self.asked.lock().clone();
        let hurried = |within: &&Option<Duration>| **within == Some(Duration::ZERO);
        asked.iter().filter(hurried).count()
    }
}

impl Shards for World {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.cluster.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.cluster.located(space, key)
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        self.cluster.assurance(space)
    }

    fn installed(&self, space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        self.cluster.installed(space, app)
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.cluster.refresh().await
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let within = if let Call::Live(live) = &call {
            live.within()
        } else {
            None
        };
        self.asked.lock().push(within);
        assert!(self.asked() < MOST_ASKED, "asked without a pause");
        if *self.leader.lock() == Leader::IsSilent {
            return None;
        }
        let reply = self.cluster.call(shard, call).await;
        // What it said before does not come either.
        reply.filter(|_| *self.leader.lock() == Leader::Answers)
    }

    fn now(&self) -> Deadline {
        self.cluster.now()
    }

    async fn pause(&self, length: Duration) {
        assert!(
            !length.is_zero(),
            "whoever waits for nothing does so for good"
        );
        self.cluster.pause(length).await;
    }

    fn next_txn(&self) -> TxnId {
        self.cluster.next_txn()
    }
}

/// What the tests ask.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Ask {
    /// What a key holds.
    Value(&'static str),
    /// The same, asked for with room for a value of one byte alone.
    Short(&'static str),
    /// The same, which takes a second.
    Slowly(&'static str),
    /// How often it was asked, which is good for two seconds.
    Aging,
    /// The same, with what the leader says to something that nobody watches.
    Beside,
    /// The same, to something that need not be watched.
    Face,
    /// What a vertex leads to.
    Leads(GlobalVertexId),
    /// What the app counted.
    Counted,
}

/// Answers them, each time with another number where it is asked for that.
#[derive(Debug, Default)]
struct Asked(AtomicU64);

impl Asked {
    /// How many answers it gave.
    fn count(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Source<Arc<World>> for Arc<Asked> {
    type Ask = Ask;
    type Answer = String;

    async fn answer(
        &self,
        ask: &Ask,
        shards: &Listening<'_, Arc<World>>,
    ) -> Result<Found<String>, Unfound> {
        let count = self.0.fetch_add(1, Ordering::Relaxed);
        let (direct, space) = (Direct::new(shards), SpaceId::DEFAULT);
        let value = async |key: &str| {
            let value = direct.get(space, key.as_bytes()).await;
            let value = value.map_err(|_| Unfound::new())?;
            Ok(format!("{:?}", value.map(String::from_utf8)))
        };
        Ok(match ask {
            Ask::Value(key) => Found::new(value(key).await?),
            Ask::Short(key) => {
                let quota = Quota::of(Quota::weigh(1));
                let latest = Call::Latest(vec![(*key).into()], quota);
                let said = shards.call(ShardId::FIRST, latest).await;
                let said = said.ok_or_else(Unfound::new)?;
                Found::new(if let Reply::Values(_, values) = said {
                    format!("{values:?}")
                } else {
                    format!("{said:?}")
                })
            }
            Ask::Slowly(key) => {
                shards.pause(secs(1)).await;
                Found::new(value(key).await?)
            }
            Ask::Aging => Found::new(count.to_string()).within(secs(2)),
            Ask::Beside => {
                let _procedures = shards.call(ShardId::FIRST, Call::Procedures).await;
                Found::new(count.to_string())
            }
            Ask::Face => {
                let face = Call::Face(Shown::from(app()));
                let _face = shards.call(ShardId::FIRST, face).await;
                Found::new(count.to_string())
            }
            Ask::Leads(vertex) => {
                let read = Neighbors::new(*vertex, FOLLOWS, Direction::Outgoing);
                let found = direct.read_graph(space, read).await;
                Found::new(format!("{:?}", found.map_err(|_| Unfound::new())?))
            }
            Ask::Counted => {
                let call = oleaph_storage::Call::app(app(), "count".into(), Vec::new(), Vec::new());
                let ran = direct
                    .run_call(space, &call.with_access(Access::Read))
                    .await;
                Found::new(format!("{:?}", ran.map_err(|_| Unfound::new())?))
            }
        })
    }
}

fn app() -> AppName {
    "counter".parse().unwrap()
}

/// The app: `count` says what the key `n` of its own holds, and `add` makes that
/// a 7.
struct Counter;

impl Interpret for Counter {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &oleaph_storage::Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        if call.procedure_name() == Some(b"add") {
            session.write(WriteBatch::new().put("app/counter/n", "7"));
        }
        session.value(b"app/counter/n").map_or_else(
            |_| Interpreted::Failed(b"unread".to_vec()),
            |held| Interpreted::Replied(held.unwrap_or_default()),
        )
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

/// Who follows what of a world.
struct Follower {
    world: Arc<World>,
    source: Arc<Asked>,
    keeper: Arc<Keeper<Arc<World>, Arc<Asked>>>,
    session: Following,
}

type Following = Session<Arc<World>, Arc<Asked>, &'static str>;

/// Who hears what changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hearing {
    /// The keeper listens.
    Listens,
    /// Nobody does.
    Looks,
}

/// Runs `does` for a follower of a new world.
fn follower(hearing: Hearing, does: impl AsyncFnOnce(&mut Follower)) {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::start(5, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let world = Arc::new(World {
            cluster,
            leader: Mutex::new(Leader::Answers),
            asked: Mutex::default(),
        });
        let source = Arc::default();
        let keeper =
            Keeper::new(Arc::clone(&world), Arc::clone(&source), NonZeroUsize::MIN).unwrap();
        let keeper = Arc::new(keeper);
        let mut follower = Follower {
            world,
            source,
            session: Session::new(Arc::clone(&keeper)),
            keeper: Arc::clone(&keeper),
        };
        let does = pin!(does(&mut follower));
        if hearing == Hearing::Looks {
            return does.await;
        }
        match select(does, pin!(keeper.listen())).await {
            Either::Left(((), _)) => {}
            Either::Right(_) => panic!("nobody listens"),
        }
    });
}

impl Follower {
    /// What it is told next, and after how long.
    async fn next(&mut self) -> (News<&'static str>, Duration) {
        let begun = self.world.now();
        let news = SimRuntime::timeout(PATIENCE, self.session.next()).await;
        (news.expect("news"), self.world.now().since(begun))
    }

    /// The names that it is told of next.
    async fn changed(&mut self) -> Vec<&'static str> {
        self.next().await.0.changed
    }

    /// The answer to `name`, as it is written.
    fn answer(&self, name: &'static str) -> Option<&str> {
        self.session.answer(&name).map(String::as_str)
    }
}

#[test]
fn a_value_too_long_for_whoever_asks_is_refused_with_its_size() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Short("a"));
        assert_eq!(follower.changed().await, ["a"]);
        assert_eq!(follower.answer("a"), Some("[None]"));
        follower.world.put("a", "1").await;
        assert_eq!(follower.changed().await, ["a"]);
        assert_eq!(follower.answer("a"), Some("[Some([49])]"));
        follower.world.put("a", "12").await;
        assert_eq!(follower.changed().await, ["a"]);
        let size = Failure::TooMuch(Quota::weigh(2));
        let refused = Reply::Refused(Abort::Failed(size));
        assert_eq!(follower.answer("a"), Some(&*format!("{refused:?}")));
    });
}

//= docs/live.md#what-it-promises
//# A client is told every few seconds that its answers still stand.
#[test]
fn a_change_is_told_soon_and_that_there_is_none_from_time_to_time() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.answer("a"), None);
        let (first, _) = follower.next().await;
        assert_eq!(
            (first.changed, follower.answer("a")),
            (vec!["a"], Some("None"))
        );
        let mut last = first.moment;
        for _ in 0..3 {
            let (none, waited) = follower.next().await;
            assert_eq!(none.changed, <[&str; 0]>::default());
            assert!(none.moment > last, "{} after {last}", none.moment);
            assert!((secs(4)..secs(7)).contains(&waited), "{waited:?}");
            last = none.moment;
        }
        assert_eq!(follower.source.count(), 1, "nothing changed");
        assert_eq!(follower.world.hurried(), 0, "it is told without asking");
        follower.world.put("a", "1").await;
        let (news, waited) = follower.next().await;
        assert_eq!(news.changed, ["a"]);
        assert_eq!(follower.answer("a"), Some(r#"Some(Ok("1"))"#));
        assert!(waited < secs(1), "{waited:?}");
        assert_eq!(follower.source.count(), 2);
    });
}

#[test]
fn whoever_is_slow_to_ask_is_told_the_last_answer_and_none_before() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Value("a"));
        follower.session.follow("b", Ask::Value("b"));
        assert_eq!(follower.changed().await, ["a", "b"]);
        for value in ["1", "2", "3"] {
            follower.world.put("a", value).await;
            follower.world.pause(secs(1)).await;
        }
        let begun = follower.world.now();
        let (news, waited) = follower.next().await;
        assert_eq!(news.changed, ["a"]);
        assert_eq!(follower.answer("a"), Some(r#"Some(Ok("3"))"#));
        assert!(news.moment >= begun, "{} before {begun}", news.moment);
        assert!(waited < secs(1), "{waited:?}");
    });
}

/// Until then, a question that comes to the others has their leaders asked.
#[test]
fn whoever_does_not_listen_hears_as_they_follow_more() {
    follower(Hearing::Looks, async |follower| {
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.changed().await, ["a"]);
        SimRuntime::sleep(secs(1)).await;
        follower.session.follow("b", Ask::Value("b"));
        assert_eq!(follower.changed().await, ["b"]);
        assert_eq!(follower.source.count(), 2, "asked, but not read again");
        assert!(follower.world.hurried() > 0);
        follower.world.put("a", "1").await;
        follower.session.follow("c", Ask::Value("c"));
        assert_eq!(follower.changed().await, ["a", "c"]);
        assert_eq!(follower.source.count(), 4);
    });
}

#[test]
fn those_who_ask_the_same_share_the_answer() {
    follower(Hearing::Listens, async |follower| {
        let mut other = Session::new(Arc::clone(&follower.keeper));
        follower.session.follow("a", Ask::Value("a"));
        other.follow("b", Ask::Value("a"));
        for ran in 1..=3 {
            let both = join(follower.session.next(), other.next()).await;
            assert_eq!((both.0.changed, both.1.changed), (vec!["a"], vec!["b"]));
            assert_eq!(follower.source.count(), ran);
            follower.world.put("a", &ran.to_string()).await;
        }
    });
}

#[test]
fn a_question_that_takes_long_rests_for_longer() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Slowly("a"));
        assert_eq!(follower.changed().await, ["a"]);
        follower.world.put("a", "1").await;
        let (news, waited) = follower.next().await;
        assert_eq!(news.changed, ["a"]);
        assert!((secs(9)..secs(12)).contains(&waited), "{waited:?}");
    });
}

#[test]
fn an_answer_that_ages_is_found_again() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Aging);
        assert_eq!(follower.changed().await, ["a"]);
        let (news, waited) = follower.next().await;
        assert_eq!(news.changed, ["a"]);
        assert!((secs(1)..secs(3)).contains(&waited), "{waited:?}");
        assert_eq!(follower.source.count(), 2);
    });
}

#[test]
fn what_expires_is_told_though_nobody_writes() {
    follower(Hearing::Listens, async |follower| {
        let end = Lifetime::Until(follower.world.now().after(secs(3)));
        let batch = WriteBatch::new().put_for("a", "1", end);
        follower.world.write(batch).await;
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.changed().await, ["a"]);
        assert_eq!(follower.answer("a"), Some(r#"Some(Ok("1"))"#));
        let (news, waited) = follower.next().await;
        assert_eq!(
            (news.changed, follower.answer("a")),
            (vec!["a"], Some("None"))
        );
        assert!((secs(1)..secs(4)).contains(&waited), "{waited:?}");
        assert_eq!(follower.source.count(), 2);
    });
}

#[test]
fn what_nobody_watches_is_read_again_after_a_while() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("face", Ask::Face);
        assert_eq!(follower.changed().await, ["face"]);
        assert!(follower.changed().await.is_empty());
        assert!(follower.changed().await.is_empty());
        assert_eq!(follower.source.count(), 1, "that needs no watch");
        follower.session.follow("beside", Ask::Beside);
        assert_eq!(follower.changed().await, ["beside"]);
        let (news, waited) = follower.next().await;
        assert_eq!(news.changed, ["beside"]);
        assert!((secs(4)..secs(6)).contains(&waited), "{waited:?}");
    });
}

#[test]
fn what_a_vertex_leads_to_is_followed() {
    follower(Hearing::Listens, async |follower| {
        let (a, b) = (follower.world.vertex().await, follower.world.vertex().await);
        follower.session.follow("a", Ask::Leads(a));
        assert_eq!(follower.changed().await, ["a"]);
        assert_eq!(follower.answer("a"), Some("Ok([])"));
        let change = Change::AddEdge(Ends::new(a, FOLLOWS, b));
        let direct = follower.world.direct();
        let _linked = direct.change_graph(SpaceId::DEFAULT, change).await.unwrap();
        assert_eq!(follower.changed().await, ["a"]);
        assert_eq!(follower.answer("a"), Some(&*format!("Ok([{b:?}])")));
    });
}

#[test]
fn what_an_app_reads_is_followed() {
    follower(Hearing::Listens, async |follower| {
        let _given = interpret_with(Language::Wasm, Arc::new(Counter));
        let installed = follower.world.cluster.install(app(), b"counter".to_vec());
        assert!(installed.await.is_some());
        follower.session.follow("a", Ask::Counted);
        assert_eq!(follower.changed().await, ["a"]);
        let replied = |reply: &[u8]| format!("{:?}", Interpreted::Replied(reply.to_vec()));
        assert_eq!(follower.answer("a"), Some(&*replied(b"")));
        let add = oleaph_storage::Call::app(app(), "add".into(), Vec::new(), Vec::new());
        let direct = follower.world.direct();
        let _added = direct.run_call(SpaceId::DEFAULT, &add).await.unwrap();
        assert_eq!(follower.changed().await, ["a"]);
        assert_eq!(follower.answer("a"), Some(&*replied(b"7")));
        assert_eq!(follower.source.count(), 2);
    });
}

#[test]
fn a_session_follows_what_it_was_told_last_to() {
    follower(Hearing::Listens, async |follower| {
        assert!(follower.session.is_empty());
        follower.session.follow("a", Ask::Value("a"));
        follower.session.follow("b", Ask::Value("b"));
        assert_eq!(follower.changed().await, ["a", "b"]);
        assert!(!follower.session.is_empty());
        let told = format!("{:?}", follower.session);
        assert!(told.starts_with("Session { follows: 2, told: "), "{told}");
        assert_eq!(follower.session.len(), 2);

        // It was told the answer to the same question already.
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.answer("a"), Some("None"));
        // To another it was not, though the answer is the same.
        follower.session.follow("a", Ask::Value("c"));
        assert_eq!(follower.answer("a"), None);
        assert_eq!(follower.changed().await, ["a"]);
        // One that takes the place of another goes on from there.
        follower.session.exchange(&"a", Ask::Value("d"));
        assert_eq!(follower.answer("a"), Some("None"));
        assert!(follower.changed().await.is_empty());
        follower.world.put("c", "1").await;
        assert!(follower.changed().await.is_empty(), "followed no longer");
        follower.world.put("d", "1").await;
        assert_eq!(follower.changed().await, ["a"]);

        follower.session.leave(&"a");
        assert_eq!((follower.session.len(), follower.answer("a")), (1, None));
        let both = WriteBatch::new().put("d", "2").put("b", "2");
        follower.world.write(both).await;
        assert_eq!(follower.changed().await, ["b"]);
    });
}

#[test]
fn a_leader_is_left_alone_once_nobody_follows() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.changed().await, ["a"]);
        follower.session.leave(&"a");
        SimRuntime::sleep(secs(20)).await;
        let asked = follower.world.asked();
        SimRuntime::sleep(secs(20)).await;
        assert_eq!(follower.world.asked(), asked);
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.changed().await, ["a"]);
        assert!(follower.changed().await.is_empty(), "and asked again");
    });
}

#[test]
fn nothing_is_told_while_no_leader_answers() {
    follower(Hearing::Listens, async |follower| {
        follower.session.follow("a", Ask::Value("a"));
        assert_eq!(follower.changed().await, ["a"]);
        assert!(follower.changed().await.is_empty());
        *follower.world.leader.lock() = Leader::IsSilent;
        let told = SimRuntime::timeout(secs(20), follower.session.next()).await;
        assert!(told.is_err(), "{told:?}");
        *follower.world.leader.lock() = Leader::Answers;
        let (news, waited) = follower.next().await;
        assert!(news.changed.is_empty(), "it is what it was");
        assert!(waited < secs(6), "{waited:?}");
    });
}
