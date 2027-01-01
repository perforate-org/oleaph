//! What an app works out from two shards, and how often it does.

use std::ops::Bound;

use oleaph_client::{Drawn, Later, Results, Work};
use oleaph_storage::{Command, Duty, End, Install, Recalled, Span};

use super::*;
use crate::Worked;

/// How often it worked out what each question asks.
#[derive(Debug)]
struct Adder(Mutex<Vec<Vec<u8>>>);

/// The one of this process, which runs apps in one way.
static ADDER: Adder = Adder(Mutex::new(Vec::new()));

impl Adder {
    /// How often it was, since the last time.
    fn count(&self) -> usize {
        std::mem::take(&mut *self.0.lock()).len()
    }

    /// The values of all keys of the app that begin with `question`, one
    /// after another; `None` when some were not read.
    fn work(&self, question: &[u8], session: &mut Calling<'_, '_>) -> Option<Vec<u8>> {
        let start = [b"app/adder/", question].concat();
        let span = Span::new(start.clone(), End::past_prefix(&start))?;
        let entries = session
            .entries(Bound::Included(span.start()), span.end().bound())
            .ok()?;
        self.0.lock().push(question.to_vec());
        Some(entries.into_iter().flat_map(|(_, value)| value).collect())
    }
}

/// `sum` replies what its argument asks, and `set` writes its first argument to
/// each key that the others name.
impl Interpret for &'static Adder {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &oleaph_storage::Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let args = call.args();
        let unread = || Interpreted::Failed(b"unread".to_vec());
        let Some((question, keys)) = args.split_first() else {
            return unread();
        };
        if !keys.is_empty() {
            let puts = keys.iter().fold(WriteBatch::new(), |batch, key| {
                batch.put([b"app/adder/", key.as_slice()].concat(), question.clone())
            });
            session.write(puts);
            return Interpreted::Replied(Vec::new());
        }
        match session.recall(question) {
            Ok(Recalled::Kept(kept)) => return Interpreted::Replied(kept.to_vec()),
            Ok(_) => {}
            Err(_) => return unread(),
        }
        self.work(question, session)
            .map_or_else(unread, Interpreted::Replied)
    }

    fn own(
        &self,
        duty: Duty,
        _body: Body<'_>,
        call: &oleaph_storage::Call,
        session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        let question = call.args().first().filter(|_| duty == Duty::Result)?;
        let worked = self.work(question, session).ok_or_else(Vec::new);
        Some(worked.map_or_else(Interpreted::Failed, Interpreted::Replied))
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

/// The app, on two shards: the keys of its own from `m` on lie on the second.
struct Shop<'follower> {
    follower: &'follower Follower,
    results: Arc<dyn Results>,
}

impl Shop<'_> {
    fn call(name: &str, args: &[&str]) -> oleaph_storage::Call {
        let args = args.iter().map(|arg| Vec::from(*arg)).collect();
        let app = "adder".parse().unwrap();
        oleaph_storage::Call::app(app, name.into(), Vec::new(), args)
    }

    /// What `sum` of `question` replies.
    async fn sum(&self, question: &str) -> String {
        let call = Self::call("sum", &[question]).with_access(Access::Read);
        let direct = Direct::new(&self.follower.world).keeping(Some(&self.results));
        let came = direct.run_call(SpaceId::DEFAULT, &call).await.unwrap();
        let Interpreted::Replied(sum) = came else {
            panic!("{came:?}");
        };
        String::from_utf8(sum).unwrap()
    }

    /// Writes `value` to each of `keys` of the app, all at once.
    async fn set(&self, keys: &[&str], value: &str) {
        let call = Self::call("set", &[&[value], keys].concat());
        let direct = self.follower.world.direct();
        let _set = direct.run_call(SpaceId::DEFAULT, &call).await.unwrap();
    }

    /// Writes each of 1 to 9 to a key of each shard, and then that it did so to
    /// `written`.
    async fn write_on(&self, written: &AtomicU64) {
        for (next, rest) in (1..=9).zip((7..).step_by(7)) {
            self.set(&["a", "z"], &next.to_string()).await;
            written.store(next, Ordering::Relaxed);
            SimRuntime::sleep(Duration::from_millis(rest)).await;
        }
    }

    /// Asks for the sum until all is `written`: it is never older than what was
    /// before it asked.
    async fn read_on(&self, written: &AtomicU64) {
        while written.load(Ordering::Relaxed) < 9 {
            let before = written.load(Ordering::Relaxed);
            let sum = self.sum("").await;
            let (one, other) = sum.split_at(1);
            assert_eq!(one, other, "all of a write");
            let found = one.parse::<u64>().unwrap();
            assert!(found >= before, "{found} after {before}");
        }
    }

    async fn install(&self, body: &str) {
        let app = "adder".parse::<AppName>().unwrap();
        let world = &self.follower.world;
        let installed = world.cluster.install(app.clone(), body.into()).await;
        assert!(installed.is_some());
        for shard in world.cluster.shards().iter().skip(1) {
            let (app, body) = (app.clone(), body.into());
            let install = Command::Install(Install::App { app, body });
            let also = world.cluster.propose_in(shard.id(), install).await;
            assert!(also.is_some());
        }
    }
}

/// Keeps results as others do, and the last that was worked out, by what.
#[derive(Debug)]
struct Last {
    results: Worked<Arc<World>, Arc<Asked>>,
    last: Mutex<Option<(Work, Drawn)>>,
}

impl Results for Last {
    fn kept(&self, work: &Work) -> Option<Drawn> {
        self.results.kept(work)
    }

    fn drawn(&self, work: Work) -> Later<'_, Option<Drawn>> {
        Box::pin(async move {
            let drawn = self.results.drawn(work.clone()).await?;
            *self.last.lock() = Some((work, drawn.clone()));
            Some(drawn)
        })
    }
}

/// Runs `does` where the app is installed.
fn shop(hearing: Hearing, does: impl AsyncFnOnce(&Shop<'_>)) {
    follower(hearing, async |follower| {
        let _given = interpret_with(Language::Wasm, Arc::new(&ADDER));
        let results = Arc::new(Worked::new(Arc::clone(&follower.keeper)));
        let shop = Shop { follower, results };
        shop.install("one").await;
        let split = shop.follower.world.cluster.split(b"app/adder/m").await;
        assert!(matches!(split, oleaph_sim::Outcome::Acked), "{split:?}");
        let _shards = shop.follower.world.refresh().await;
        let _before = ADDER.count();
        does(&shop).await;
    });
}

#[test]
fn a_result_from_two_shards_goes_with_the_first_change_to_either() {
    for hearing in [Hearing::Listens, Hearing::Looks] {
        shop(hearing, async |shop| {
            shop.set(&["a"], "1").await;
            shop.set(&["z"], "2").await;
            for (key, sum) in [("a", "32"), ("z", "33"), ("n", "333")] {
                shop.set(&[key], "3").await;
                let _before = ADDER.count();
                assert_eq!(shop.sum("").await, sum);
                assert_eq!(ADDER.count(), 1, "worked out");
                shop.follower.world.put("b", "of no app").await;
                let again = [(); 3].map(|()| shop.sum(""));
                assert_eq!(futures_util::future::join_all(again).await, [sum; 3]);
                assert_eq!(shop.sum("").await, sum);
                assert_eq!(ADDER.count(), 0, "kept");
            }
        });
    }
}

#[test]
fn those_who_ask_at_once_have_it_worked_out_once() {
    shop(Hearing::Listens, async |shop| {
        shop.set(&["a", "z"], "1").await;
        let all = futures_util::future::join_all((0..8).map(|_| shop.sum(""))).await;
        assert!(all.iter().all(|sum| sum == "11"), "{all:?}");
        assert_eq!(ADDER.count(), 1);
    });
}

#[test]
fn what_is_told_to_have_changed_is_kept_no_more() {
    shop(Hearing::Listens, async |shop| {
        let last = Arc::new(Last {
            results: Worked::new(Arc::clone(&shop.follower.keeper)),
            last: Mutex::default(),
        });
        let shop = Shop {
            follower: shop.follower,
            results: Arc::<Last>::clone(&last),
        };
        shop.set(&["a", "z"], "1").await;
        assert_eq!(shop.sum("").await, "11");
        let (work, drawn) = last.last.lock().take().unwrap();
        assert!(format!("{drawn:?}").contains("Resting(Rest"), "{drawn:?}");
        assert!(last.kept(&work).is_some());
        shop.set(&["z"], "2").await;
        SimRuntime::sleep(secs(1)).await;
        assert!(last.kept(&work).is_none(), "nobody has to be asked");
    });
}

#[test]
fn one_that_is_worked_out_is_known_until_nobody_waits_for_it() {
    shop(Hearing::Listens, async |shop| {
        // Whoever looks at a shard first may not know of its changes yet.
        let _first = (shop.sum("").await, ADDER.count());
        shop.set(&["a", "z"], "1").await;
        let sums = ["", "a", ""].map(|question| shop.sum(question));
        let sums = futures_util::future::join_all(sums).await;
        assert_eq!(
            (sums, ADDER.count()),
            (["11", "1", "11"].map(String::from).into(), 2)
        );
        assert_eq!(shop.sum("z").await, "1");
        let shown = format!("{:?}", shop.results);
        assert!(shown.contains("working: 1,"), "{shown}");
    });
}

#[test]
fn a_new_version_of_an_app_works_out_its_own() {
    shop(Hearing::Listens, async |shop| {
        shop.set(&["a", "z"], "1").await;
        assert_eq!(shop.sum("").await, "11");
        shop.install("two").await;
        assert_eq!((shop.sum("").await, ADDER.count()), ("11".into(), 2));
    });
}

/// Whoever asks finds all that was written before, and all of each write or
/// none.
//= docs/app-data.md#cache
//# it is never older than what the function would return now
#[test]
fn a_result_is_never_older_than_the_last_write_nor_torn() {
    for hearing in [Hearing::Listens, Hearing::Looks] {
        shop(hearing, async |shop| {
            shop.set(&["a", "z"], "0").await;
            let written = AtomicU64::new(0);
            let _both = join(shop.write_on(&written), shop.read_on(&written)).await;
            assert_eq!(shop.sum("").await, "99");
        });
    }
}
