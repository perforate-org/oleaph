//! How an app changes the data that it keeps.

use oleaph_data::{Key, Located, Malformed, Map, ScopePart, Value};

use crate::call::{Call, Update};
use crate::card::Card;
use crate::error::{Error, Failed};
use crate::kept::data::changes::{Changes, Changing, Run, named};
use crate::kept::scope::Scope;

/// The changes of the data that an app keeps, by their numbers.
///
/// The database makes them while the app runs, a few values at a time and on
/// each shard for itself. It begins once the version that knows them runs for
/// everyone, and a version that cannot read what is kept is not installed. A
/// value that was not rewritten yet is changed as it is read, so the app's code
/// sees only new ones.
///
/// ```no_run
/// use oleaph_procedure::{Call, Failed, Map, Migrations, Procedures};
///
/// struct Shop;
///
/// // Seconds, and since the change 2 milliseconds.
/// fn waits() -> Map<String, u64> {
///     Map::<String, u32>::named("waits").change(
///         2,
///         |seconds| u64::from(seconds) * 1000,
///         |ms| u32::try_from(ms / 1000).unwrap_or(u32::MAX),
///     )
/// }
///
/// // Each has an entry in `by_buyer` since the change 3.
/// fn orders() -> Map<u64, String> {
///     Map::named("orders").revisit(3)
/// }
///
/// fn by_buyer() -> Map<(String, u64), u8> {
///     Map::named("by_buyer")
/// }
///
/// impl Procedures for Shop {
///     fn migrations() -> Migrations {
///         Migrations::new()
///             .of(&waits())
///             .each(3, &orders(), |update, order| {
///                 update.put(&by_buyer(), &(order.value().clone(), *order.key()), &1)?;
///                 Ok(())
///             })
///     }
///
///     fn call(_call: Call) -> Result<Vec<u8>, Failed> {
///         Err(Failed::with("no such procedure"))
///     }
/// }
///
/// oleaph_procedure::procedures!(Shop);
/// ```
#[derive(Debug, Default)]
pub struct Migrations {
    changes: Changes,
    /// The scope, in no plot and split by nothing, of the structure whose changes
    /// are being said.
    within: Option<Scope>,
}

/// A value that a change does something with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visited<'kept, K, V> {
    key: K,
    value: V,
    located: Located<'kept>,
    /// The scope of the structure that it is of, if it is of one.
    within: Option<Scope>,
}

impl<K, V> Visited<'_, K, V> {
    /// Its key.
    pub const fn key(&self) -> &K {
        &self.key
    }

    /// The value, in the newest format.
    pub const fn value(&self) -> &V {
        &self.value
    }

    /// The plot that it lies in, if it lies in one: what is
    /// [written there](Map::in_plot) is on the same shard.
    ///
    /// # Errors
    ///
    /// When it is of another type.
    pub fn plot<P: Key>(&self) -> Result<Option<P>, Error> {
        let plot = self.located.plot().map(P::decode);
        Ok(plot.transpose()?)
    }

    /// The keys that the scope of its map is split by, in order: for a map of
    /// each room, which room's it is.
    #[must_use]
    pub fn parts(&self) -> Vec<ScopePart<'_>> {
        self.located.parts()
    }

    /// The scope, its own, of the structure that it is of, if it is of one.
    pub(crate) const fn within(&self) -> Option<&Scope> {
        self.within.as_ref()
    }
}

impl Migrations {
    /// None.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, and the changes of what `data` keeps, if any made that what it
    /// is: a [`Map`], a [`Cell`](crate::Cell), a [`Journal`](crate::Journal), a [`Queue`](crate::Queue), a [`Volume`](crate::Volume), or
    /// what [`Structure::every`](crate::Structure::every) gives.
    #[must_use]
    pub fn of<D: Changing>(self, data: &D) -> Self {
        let changes = data.__told(self.changes);
        Self { changes, ..self }
    }

    /// The same, and `visit`, which the change `number` runs for each value of
    /// `map` that is there and that no version of the app wrote which knows the
    /// change. [`Map::revisit`] says the same number of the map.
    ///
    /// It runs on the shard that keeps the value, and writes only what is
    /// kept there too: keys of the same plot always are. Where it fails, the
    /// value stays as it is, and the change goes on once another version of
    /// the app is there.
    #[must_use]
    pub fn each<K, V>(
        self,
        number: u32,
        map: &Map<K, V>,
        visit: fn(&mut Update<'_>, &Visited<'_, K, V>) -> Result<(), Failed>,
    ) -> Self
    where
        K: Key + 'static,
        V: Value + 'static,
    {
        let (name, kept, within) = (named(map), map.clone(), self.within.clone());
        let run = move |update: &mut Update<'_>, key: &[u8], value: &[u8]| {
            let located = Located::of(key);
            let encoded = located.key().strip_prefix(name.as_slice());
            let visited = Visited {
                key: K::decode(encoded.ok_or(Malformed::Outside)?)?,
                value: kept.read(value)?,
                located,
                within: within.as_ref().and_then(|scope| scope.around(key)),
            };
            visit(update, &visited)
        };
        let changes = self.changes.each(number, map, Box::new(run));
        Self { changes, ..self }
    }

    /// `changes`, and those that `say` adds of a structure, whose parts lie in
    /// `scope`: in no plot, and split by nothing.
    pub(super) fn within(
        changes: Changes,
        scope: &Scope,
        say: impl FnOnce(&Scope, Self) -> Self,
    ) -> Changes {
        let all = Self {
            changes,
            within: Some(scope.clone()),
        };
        say(scope, all).changes
    }

    /// The same, and `run`, which the change `number` does once for the space:
    /// on the shard that keeps the first of the app's keys, and before the
    /// changes of a later number there.
    #[must_use]
    pub fn once(self, number: u32, run: Run) -> Self {
        let changes = self.changes.once(number, run);
        Self { changes, ..self }
    }

    /// The same, where the changes up to `number` are of maps that the app
    /// has no more.
    #[must_use]
    pub fn settled(self, number: u32) -> Self {
        let changes = self.changes.settled(number);
        Self { changes, ..self }
    }

    /// What `call` replies: the database's call of what is here, or else what
    /// `procedures` do.
    #[doc(hidden)]
    pub fn __call(
        self,
        call: Call,
        procedures: impl FnOnce(Call) -> Result<Vec<u8>, Failed>,
    ) -> Result<Vec<u8>, Failed> {
        self.changes.call(call, procedures)
    }

    /// `cards`, and the one that says the formats of the app's data, if any
    /// change is known.
    #[doc(hidden)]
    #[must_use]
    pub fn __cards(self, mut cards: Vec<Card>) -> Vec<Card> {
        cards.extend(self.changes.card());
        cards
    }
}
