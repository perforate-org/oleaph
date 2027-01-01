//! Results of functions that only read, which the node keeps in memory.

use std::fmt;

use oleaph_data::{Key, Value};

#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::results;
use crate::call::{Call, Query};
use crate::error::Failed;
#[cfg(feature = "gql")]
use crate::graph::gql;

/// The procedure that the database calls to have a result worked out, given the
/// name of its cache and its argument: no one else may.
const PROCEDURE: &str = "oleaph:result";

/// What works out a result, for an argument as a key encodes it.
type Work = Box<dyn Fn(&[u8]) -> Result<Vec<u8>, Failed>>;

/// Results of a function that only reads, which the node keeps in memory: one
/// for each argument.
///
/// A result is dropped with the first change to anything that the function read,
/// so [`Cache::get`] never answers something older than what the function would
/// now. Results are found in calls that only read. In one that writes, the
/// function runs each time.
///
/// The function runs in an instance of the app of its own. It only reads, and
/// what it returns may depend on its argument and on data alone: it fails if it
/// asks for the time, for who called or for something random. The argument is
/// what a map may have as its key, so a tuple for several.
///
/// The app names each in [`Procedures::caches`](crate::Procedures::caches):
///
/// ```no_run
/// use oleaph_procedure::{Cache, Caches, Call, Failed, Map, Procedures};
///
/// fn scores() -> Map<(String, i64), String> {
///     Map::named("scores")
/// }
///
/// const TOTAL: Cache<String, i64> = Cache::named("total", |query, game| {
///     let of_game = (game.clone(), i64::MIN)..=(game.clone(), i64::MAX);
///     let scores = query.range(&scores(), &of_game, u32::MAX)?;
///     Ok(scores.iter().map(|((_, score), _)| score).sum())
/// });
///
/// struct Game;
///
/// impl Procedures for Game {
///     fn caches() -> Caches {
///         Caches::new().of(&TOTAL)
///     }
///
///     fn call(call: Call) -> Result<Vec<u8>, Failed> {
///         let total = TOTAL.get(&call.query(), &call.text(0)?)?;
///         Ok(total.to_string().into_bytes())
///     }
/// }
///
/// oleaph_procedure::procedures!(Game);
/// ```
///
/// For what a [`Structure`](crate::Structure) comes to, the argument is its
/// [`Scope`](crate::Scope).
pub struct Cache<A, V> {
    name: &'static str,
    work: fn(&Query<'_>, &A) -> Result<V, Failed>,
}

impl<A, V> Clone for Cache<A, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, V> Copy for Cache<A, V> {}

impl<A, V> fmt::Debug for Cache<A, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cache")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl<A: Key, V: Value> Cache<A, V> {
    /// The cache `name` of what `work` returns: no two of an app have one name.
    #[must_use]
    pub const fn named(name: &'static str, work: fn(&Query<'_>, &A) -> Result<V, Failed>) -> Self {
        Self { name, work }
    }

    /// What the function returns for `argument`: as it is kept, or worked out
    /// now.
    ///
    /// # Errors
    ///
    /// What the function fails with, and when it asks for what no result may
    /// depend on, when the app does not name the cache, or when the result is
    /// not of its type.
    pub fn get(&self, _query: &Query<'_>, argument: &A) -> Result<V, Failed> {
        let mut encoded = Vec::new();
        argument.encode(&mut encoded);
        Ok(V::from_bytes(self.found(&encoded)?)?)
    }

    /// The bytes of the result for `argument`.
    fn found(&self, argument: &[u8]) -> Result<Vec<u8>, Failed> {
        #[cfg(not(any(test, feature = "testing")))]
        let found = results::get(self.name, argument).map_err(Failed::with);
        #[cfg(any(test, feature = "testing"))]
        let found = self.worked_twice(argument);
        found
    }

    /// The same where there is no node, worked out at two times: what is kept
    /// has to be the same whenever it is worked out.
    #[cfg(any(test, feature = "testing"))]
    fn worked_twice(&self, argument: &[u8]) -> Result<Vec<u8>, Failed> {
        use crate::area::memory::Held;
        use crate::testing::instance;

        let worked = |ahead| instance(Held::reached(ahead), || self.worked(argument)).0;
        let [first, second] = [0, 1].map(worked);
        let first = first?;
        if first == second? {
            Ok(first)
        } else {
            Err(Failed::with(format!(
                "the cache {} has two results for one argument: does its function ask the time?",
                self.name
            )))
        }
    }

    /// The bytes of what the function returns for `argument`.
    fn worked(&self, argument: &[u8]) -> Result<Vec<u8>, Failed> {
        let call = Call::__new(String::new(), Vec::new(), Vec::new());
        let result = (self.work)(&call.query(), &A::decode(argument)?)?;
        Ok(result.to_bytes())
    }
}

/// The caches of an app: see [`Cache`].
#[derive(Default)]
pub struct Caches(Vec<(&'static str, Work)>);

impl Caches {
    /// None.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, and `cache`.
    #[must_use]
    pub fn of<A, V>(mut self, cache: &Cache<A, V>) -> Self
    where
        A: Key + 'static,
        V: Value + 'static,
    {
        let of = *cache;
        self.0
            .push((of.name, Box::new(move |argument| of.worked(argument))));
        self
    }

    /// What `call` replies: the result that the database asks for, or else what
    /// `procedures` do.
    #[doc(hidden)]
    pub fn __call(
        self,
        call: Call,
        procedures: impl FnOnce(Call) -> Result<Vec<u8>, Failed>,
    ) -> Result<Vec<u8>, Failed> {
        if call.name() != PROCEDURE {
            return procedures(call);
        }
        let (name, argument) = (call.text(0)?, call.arg(1)?);
        #[cfg(feature = "gql")]
        if name == gql::KEPT {
            return gql::answer_to_keep(argument);
        }
        let mut named = self.0.iter().filter(|(known, _)| *known == name);
        match (named.next(), named.next()) {
            (Some((_, work)), None) => work(argument),
            (None, _) => Err(Failed::with(format!(
                "the app has no cache {name}: name it in `Procedures::caches`"
            ))),
            (Some(_), Some(_)) => Err(Failed::with(format!("the app has two caches {name}"))),
        }
    }
}

impl fmt::Debug for Caches {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::Value as _;

    use super::{Cache, Caches};
    use crate::testing::TestDb;
    use crate::{Call, Cell, Failed, Query, Refusal, Scope, Structure, Update, Volume, handling};

    /// A count, whose double is kept.
    struct Doubled(Cell<i64>, Scope);

    const DOUBLE: Cache<(Scope, i64), i64> = Cache::named("doubled", |query, (scope, more)| {
        let count = Doubled::within(scope).0.get(query)?.unwrap_or_default();
        Ok(count * 2 + more)
    });

    const TIME: Cache<(), i64> = Cache::named("time", |query, ()| Ok(query.now().cast_signed()));

    const WRITES: Cache<String, i64> = Cache::named("writes", |_, name| {
        Ok(Cell::<i64>::named(name).add(&mut handling(), 1)?)
    });

    const NESTED: Cache<Scope, i64> = Cache::named("nested", |query, scope| {
        Ok(DOUBLE.get(query, &(scope.clone(), 1))? + 1)
    });

    const LATER: Cache<(), i64> = Cache::named("later", |query, ()| TIME.get(query, &()));

    impl Structure for Doubled {
        const KIND: &'static str = "doubled";

        fn within(scope: &Scope) -> Self {
            Self(scope.cell("count"), scope.clone())
        }
    }

    fn why<T>(ended: Result<T, Failed>) -> Option<String> {
        let failed = ended.err()?;
        Some(String::from_utf8(failed.into_bytes()).unwrap())
    }

    #[test]
    fn a_result_is_what_the_function_returns_now() {
        let mut db = TestDb::new();
        let of = |plot: u8| Doubled::over(Scope::named("game").of(&7).in_plot(&plot));
        let [one, other] = [of(1), of(2)];
        let seen = db.update(|update: &mut Update<'_>| {
            let before = DOUBLE.get(update, &(one.1.clone(), 1))?;
            let _sum = one.0.add(update, 5)?;
            Ok::<_, Failed>([before, DOUBLE.get(update, &(one.1.clone(), 1))?])
        });
        assert_eq!(seen, Ok([1, 11]));
        assert_eq!(db.query(|query| NESTED.get(query, &one.1)), Ok(12));
        assert_eq!(db.query(|query| NESTED.get(query, &other.1)), Ok(2));
    }

    #[test]
    fn a_cache_is_told_by_its_name() {
        assert_eq!(format!("{TIME:?}"), r#"Cache { name: "time", .. }"#);
        let caches = Caches::new().of(&TIME).of(&WRITES);
        assert_eq!(format!("{caches:?}"), r#"["time", "writes"]"#);
    }

    #[test]
    fn a_function_that_asks_the_time_or_writes_has_no_result() {
        let mut db = TestDb::new();
        let told = why(db.query(|query| TIME.get(query, &()))).unwrap();
        assert!(told.contains("the cache time has two results"), "{told}");
        let within = why(db.query(|query| LATER.get(query, &())));
        assert_eq!(within, Some(told));
        let refused = why(Err::<(), _>(Refusal::ReadOnly.into()));
        let writes = db.update(|update| WRITES.get(update, &"seen".to_owned()));
        assert_eq!(why(writes), refused);
    }

    #[test]
    fn what_a_call_wrote_of_a_volume_stays_with_it() {
        fn first(query: Query<'_>, volume: &Volume) -> Result<Vec<u8>, Failed> {
            let mut bytes = vec![0; 4];
            volume.read(&query, 0, &mut bytes)?;
            Ok(bytes)
        }
        const FIRST: Cache<Scope, Vec<u8>> = Cache::named("first", |query, scope| {
            first(*query, &scope.volume("bytes"))
        });
        let scope = Scope::named("page");
        let volume = scope.volume("bytes");
        let mut db = TestDb::new();
        let seen = db.update(|update| {
            let _pages = volume.grow(update, 1)?;
            volume.write(update, 0, b"ab")?;
            let kept = FIRST.get(update, &scope)?;
            volume.write(update, 2, b"cd")?;
            Ok::<_, Failed>((kept, first(**update, &volume)?))
        });
        assert_eq!(seen, Ok((b"ab\0\0".to_vec(), b"abcd".to_vec())));
    }

    #[test]
    fn the_database_has_the_result_of_a_name_worked_out() {
        let called = |caches: Caches, name: &str, args: &[&[u8]]| {
            let args = args.iter().map(|arg| arg.to_vec()).collect();
            let call = Call::__new(name.to_owned(), Vec::new(), args);
            caches.__call(call, |other| Ok(other.name().as_bytes().to_vec()))
        };
        let caches = || Caches::new().of(&TIME).of(&WRITES);
        assert_eq!(called(caches(), "buy", &[]), Ok(b"buy".to_vec()));
        let time = called(caches(), "oleaph:result", &[b"time", b""]);
        assert_eq!(time, Ok(0_i64.to_bytes()));
        let none = called(caches(), "oleaph:result", &[b"other", b""]);
        let none = why(none).unwrap();
        assert!(none.contains("no cache other"), "{none}");
        let twice = called(caches().of(&TIME), "oleaph:result", &[b"time", b""]);
        assert_eq!(why(twice).unwrap(), "the app has two caches time");
    }
}
