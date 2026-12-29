//! How an app changes the data that it keeps.

use std::fmt;

use oleaph_data::{Format, Formats, Key, Located, Malformed, Map, ScopePart, Value, unmarked};

#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::{formats, keys};
#[cfg(any(test, feature = "testing"))]
use crate::area::memory::{formats, keys};
use crate::call::{Call, Update};
use crate::card::Card;
use crate::error::{Error, Failed, Refusal};

/// The procedure that the database calls to rewrite values: no one else may.
const REWRITE: &str = "oleaph:migrate";

/// The same for what runs once, whose number is its argument.
const ONCE: &str = "oleaph:once";

/// The card whose description is the [`Formats`] of the app's data.
const FORMATS: &str = "oleaph:migrations";

/// Writes the value kept under a key in the format asked for: what is kept
/// from then on.
type Rewrite = Box<dyn Fn(&[u8], Format) -> Result<Vec<u8>, Malformed>>;

/// Does something with the value kept under a key.
type Visit = Box<dyn Fn(&mut Update<'_>, &[u8], &[u8]) -> Result<(), Failed>>;

/// What an app does once, whatever it keeps.
type Run = fn(&mut Update<'_>) -> Result<(), Failed>;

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
#[derive(Default)]
pub struct Migrations {
    formats: Formats,
    /// How to rewrite each map's values, by what its keys begin with.
    maps: Vec<(Vec<u8>, Rewrite)>,
    /// What is done with each value of a map, by the same and the number.
    each: Vec<(Vec<u8>, Format, Visit)>,
    once: Vec<(Format, Run)>,
    /// The first thing that was said wrong.
    wrong: Option<String>,
}

/// A value that a change does something with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visited<'kept, K, V> {
    key: K,
    value: V,
    located: Located<'kept>,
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
}

impl Migrations {
    /// None.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, and the changes of the values of `map`, if any
    /// [`change`](Map::change) made them what they are.
    #[must_use]
    pub fn of<K, V>(mut self, map: &Map<K, V>) -> Self
    where
        K: Key + 'static,
        V: Value + 'static,
    {
        let name = named(map);
        if map.is_changed() && self.maps.iter().all(|(known, _)| *known != name) {
            let kept = map.clone();
            let rewrite = move |value: &[u8], format| kept.write(&kept.read(value)?, format);
            self.maps.push((name, Box::new(rewrite)));
        }
        let formats = self.formats.of(map);
        Self { formats, ..self }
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
        let mut all = self.of(map);
        if !all.formats.has(map, number) {
            let wrong = || format!("the map of the change {number} is not one to revisit then");
            let _first = all.wrong.get_or_insert_with(wrong);
        }
        let (name, kept) = (named(map), map.clone());
        let run = move |update: &mut Update<'_>, key: &[u8], value: &[u8]| {
            let located = Located::of(key);
            let encoded = located.key().strip_prefix(name.as_slice());
            let visited = Visited {
                key: K::decode(encoded.ok_or(Malformed::Outside)?)?,
                value: kept.read(value)?,
                located,
            };
            visit(update, &visited)
        };
        let format = Format::new(number);
        all.each.push((named(map), format, Box::new(run)));
        all
    }

    /// The same, and `run`, which the change `number` does once for the space:
    /// on the shard that keeps the first of the app's keys, and before the
    /// changes of a later number there.
    #[must_use]
    pub fn once(mut self, number: u32, run: Run) -> Self {
        self.once.push((Format::new(number), run));
        let formats = self.formats.once(number);
        Self { formats, ..self }
    }

    /// The same, where the changes up to `number` are of maps that the app
    /// has no more.
    #[must_use]
    pub fn settled(self, number: u32) -> Self {
        let formats = self.formats.settled(number);
        Self { formats, ..self }
    }

    /// What `call` replies: the database's call of what is here, or else what
    /// `procedures` do.
    #[doc(hidden)]
    pub fn __call(
        self,
        mut call: Call,
        procedures: impl FnOnce(Call) -> Result<Vec<u8>, Failed>,
    ) -> Result<Vec<u8>, Failed> {
        match call.name() {
            REWRITE => {
                let entries = call.args().to_vec();
                self.rewrite(&mut call.update(), &entries)?;
            }
            ONCE => {
                let number = call.value::<u32>(0)?;
                let format = Format::new(number);
                let run = self.once.iter().find(|(once, _)| *once == format);
                let (_, run) = run.ok_or_else(|| Failed::with(format!("no change {number}")))?;
                run(&mut call.update())?;
            }
            _ => return procedures(call),
        }
        Ok(Vec::new())
    }

    /// Writes the values in `entries`, a key and its value by turns, in the
    /// format that the app is to write, once the changes up to that one did
    /// with each what they do.
    fn rewrite(&self, update: &mut Update<'_>, entries: &[Vec<u8>]) -> Result<(), Failed> {
        let asked = formats::writing().map(Format::new);
        let writing = asked.unwrap_or_else(|| self.formats.newest());
        for entry in entries.chunks_exact(2) {
            let [key, value] = entry else { continue };
            let (before, _) = unmarked(value)?;
            for visit in self.due(key, (before, writing)) {
                visit(update, key, value)?;
            }
            if let Some(rewrite) = self.rewriting(key) {
                let _was = keys::put(key, &rewrite(value, writing)?).map_err(Refusal::from)?;
            }
        }
        Ok(())
    }

    /// What the changes after the format `before`, up to `writing`, do with the
    /// value of `key`, in the order that they were given in.
    fn due(&self, key: &[u8], (before, writing): (Format, Format)) -> impl Iterator<Item = &Visit> {
        let located = Located::of(key);
        let due = self.each.iter().filter(move |(name, number, _)| {
            located.key().starts_with(name) && before < *number && *number <= writing
        });
        due.map(|(_, _, visit)| visit)
    }

    /// How the value of `key` is rewritten, if it is one of a map.
    fn rewriting(&self, key: &[u8]) -> Option<&Rewrite> {
        let located = Located::of(key);
        let maps = self.maps.iter();
        let maps = maps.filter(|(name, _)| located.key().starts_with(name));
        // The map of every key has the shortest name.
        let map = maps.max_by_key(|(name, _)| name.len());
        map.map(|(_, rewrite)| rewrite)
    }

    /// `cards`, and the one that says the formats of the app's data, if any
    /// change is known.
    #[doc(hidden)]
    #[must_use]
    pub fn __cards(self, mut cards: Vec<Card>) -> Vec<Card> {
        if let Some(wrong) = &self.wrong {
            cards.push(Card::update(FORMATS, wrong));
        } else if !self.formats.is_first() {
            cards.push(Card::update(FORMATS, &self.formats.to_string()));
        }
        cards
    }
}

/// What the keys of `map` begin with, in no plot and in a scope that nothing
/// splits.
fn named<K: Key, V: Value>(map: &Map<K, V>) -> Vec<u8> {
    Located::of(map.prefix()).key().to_vec()
}

impl fmt::Debug for Migrations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Migrations")
            .field("formats", &self.formats)
            .field("wrong", &self.wrong)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::{Format, Formats, Map, Value as _};

    use super::{Migrations, Visited};
    use crate::call::{Call, Update};
    use crate::card::Card;
    use crate::error::Failed;
    use crate::{Cell, Scope};

    fn waits() -> Map<String, u64> {
        let first = Map::<String, u32>::named("waits");
        first.change_for_good(2, u64::from)
    }

    fn orders() -> Map<u64, String> {
        Map::named("orders").revisit(3)
    }

    fn fails(_update: &mut Update<'_>, order: &Visited<'_, u64, String>) -> Result<(), Failed> {
        let plot = order.plot::<String>()?;
        let (key, value, parts) = (order.key(), order.value(), order.parts());
        Err(Failed::with(format!("{key} {value} {plot:?} {parts:?}")))
    }

    fn said(migrations: Migrations) -> Vec<(String, String)> {
        let cards = migrations.__cards(vec![Card::query("stock", "Says the stock.")]);
        let cards = cards.into_iter().map(Card::__into_inner);
        cards.map(|card| (card.name, card.description)).collect()
    }

    fn called(migrations: Migrations, name: &str, args: &[&[u8]]) -> Result<Vec<u8>, String> {
        let args = args.iter().map(|arg| arg.to_vec()).collect();
        let call = Call::__new(name.to_owned(), Vec::new(), args);
        let ended = migrations.__call(call, |other| Ok(other.name().as_bytes().to_vec()));
        ended.map_err(|failed| String::from_utf8(failed.into_bytes()).unwrap())
    }

    #[test]
    fn an_app_says_its_formats_beside_its_cards() {
        assert_eq!(said(Migrations::new()).len(), 1, "it has but one");
        let changes = Migrations::new()
            .of(&waits())
            .of(&waits().in_plot(&7_u32))
            .of(&Map::<u32, String>::named("words"))
            .each(3, &orders(), fails)
            .once(4, |_update| Ok(()))
            .settled(1);
        assert_eq!(changes.maps.len(), 2, "each map once");
        let cards = said(changes);
        let formats = Formats::default().of(&waits()).of(&orders()).once(4);
        let card = ("oleaph:migrations".to_owned(), formats.to_string());
        assert_eq!(cards.get(1), Some(&card));
    }

    #[test]
    fn a_map_that_is_not_revisited_makes_no_formats() {
        let of_two = said(Migrations::new().each(2, &orders(), fails));
        let (_, wrong) = of_two.last().unwrap();
        assert!(wrong.contains("the change 2"), "{wrong}");
        assert!(wrong.parse::<Formats>().is_err());
    }

    #[test]
    fn the_database_runs_what_runs_once_and_nothing_else_does() {
        let changes = || Migrations::new().once(3, |_update| Err(Failed::with("three")));
        let failed = |why: &str| Err(why.to_owned());
        assert_eq!(called(changes(), "oleaph:once", &[b"3"]), failed("three"));
        assert_eq!(
            called(changes(), "oleaph:once", &[b"2"]),
            failed("no change 2")
        );
        assert_eq!(called(changes(), "buy", &[]), Ok(b"buy".to_vec()));
        let ends = Migrations::new().once(3, |_update| Ok(()));
        assert_eq!(called(ends, "oleaph:once", &[b"3"]), Ok(Vec::new()));
    }

    #[test]
    fn the_database_has_values_rewritten() {
        let changes = Migrations::new().each(3, &orders(), fails);
        let entry = [orders().key(&7), b"tea".to_vec()];
        let [key, value] = &entry;
        assert_eq!(
            called(changes, "oleaph:migrate", &[key, value]),
            Err("7 tea None []".to_owned())
        );
    }

    #[test]
    fn a_change_is_done_with_the_values_of_its_map_from_before_it() {
        let changes = Migrations::new().each(3, &orders(), fails).of(&waits());
        let due = |key: &[u8], [before, writing]: [u32; 2]| {
            let formats = (Format::new(before), Format::new(writing));
            changes.due(key, formats).count()
        };
        let order = orders().key(&7);
        assert_eq!([due(&order, [1, 3]), due(&order, [2, 4])], [1, 1]);
        assert_eq!(due(&order, [3, 4]), 0, "it was done");
        assert_eq!(due(&order, [1, 2]), 0, "it is not to be done yet");
        assert_eq!(due(&waits().key(&"ann".to_owned()), [1, 3]), 0);
    }

    #[test]
    fn a_value_is_rewritten_as_its_own_map_says() {
        let all = Map::<String, u32>::under(Vec::new()).change_for_good(2, |_| 0_u64);
        let changes = Migrations::new().of(&waits()).of(&all);
        let rewritten = |key: &[u8]| {
            let rewrite = changes.rewriting(key).unwrap();
            let value = rewrite(&7_u32.to_bytes(), Format::new(2)).unwrap();
            waits().read(&value).unwrap()
        };
        assert_eq!(rewritten(&waits().key(&"ann".to_owned())), 7);
        assert_eq!(rewritten(b"other"), 0);
        assert!(Migrations::new().rewriting(b"other").is_none());
        assert!(
            format!("{changes:?}").contains("wrong: None"),
            "{changes:?}"
        );
    }

    #[test]
    fn a_visit_is_told_the_key_the_value_and_the_plot() {
        let changes = Migrations::new().each(3, &orders(), fails);
        let mut call = Call::__new(String::new(), Vec::new(), Vec::new());
        let (_, _, visit) = changes.each.first().unwrap();
        let mut told = |key: &[u8]| {
            let failed = visit(&mut call.update(), key, b"tea").unwrap_err();
            String::from_utf8(failed.into_bytes()).unwrap()
        };
        assert_eq!(told(&orders().key(&7)), "7 tea None []");
        let plotted = orders().in_plot(&"ann".to_owned()).key(&7);
        assert_eq!(told(&plotted), "7 tea Some(\"ann\") []");
        assert!(told(&waits().key(&"ann".to_owned())).starts_with("malformed"));
    }

    #[test]
    fn a_change_is_of_a_map_for_each_key_that_its_scope_is_split_by() {
        let orders = |room: &str| {
            let map = Scope::named("shop").of(&(room, 7_u8)).map("orders");
            Map::<u64, String>::revisit(map, 3)
        };
        let changes = Migrations::new()
            .each(3, &orders("hall"), fails)
            .of(Cell::<u32>::named("open").of("hall").revisit(3).as_map());
        assert_eq!(changes.maps.len(), 2);
        let mut call = Call::__new(String::new(), Vec::new(), Vec::new());
        let entries = [orders("bar").key(&1), b"tea".to_vec()];
        let failed = changes.rewrite(&mut call.update(), &entries).unwrap_err();
        let failed = String::from_utf8(failed.into_bytes()).unwrap();
        assert_eq!(failed, "1 tea None [Text(\"bar\"), Integer(7)]");
    }
}
