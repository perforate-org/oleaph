//! How an app changes the data that it keeps.

use std::fmt;

use oleaph_data::{Format, Formats, Key, Malformed, Map, Value, in_a_plot, unmarked};

use crate::__bindings::oleaph::db::{formats, keys};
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
pub struct Visited<K, V> {
    key: K,
    value: V,
    plot: Option<Vec<u8>>,
}

impl<K, V> Visited<K, V> {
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
        let plot = self.plot.as_deref().map(P::decode);
        Ok(plot.transpose()?)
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
        visit: fn(&mut Update<'_>, &Visited<K, V>) -> Result<(), Failed>,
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
            let (plot, rest) =
                in_a_plot(key).map_or((None, key), |(plot, rest)| (Some(plot), rest));
            let encoded = rest.strip_prefix(name.as_slice());
            let visited = Visited {
                key: K::decode(encoded.ok_or(Malformed::Outside)?)?,
                value: kept.read(value)?,
                plot,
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
            let due = self.each.iter().filter(|(name, number, _)| {
                is_of(name, key) && before < *number && *number <= writing
            });
            for (_, _, visit) in due {
                visit(update, key, value)?;
            }
            let map = self.maps.iter().filter(|(name, _)| is_of(name, key));
            // The map of every key has the shortest name.
            let map = map.max_by_key(|(name, _)| name.len());
            if let Some((_, rewrite)) = map {
                let _was = keys::put(key, &rewrite(value, writing)?).map_err(Refusal::from)?;
            }
        }
        Ok(())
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

/// What the keys of `map` begin with, past the plot that they lie in.
fn named<K: Key, V: Value>(map: &Map<K, V>) -> Vec<u8> {
    let prefix = map.prefix();
    let name = in_a_plot(prefix).map_or(prefix, |(_, name)| name);
    name.to_vec()
}

/// Whether `key` is one of the map whose keys begin with `name`.
fn is_of(name: &[u8], key: &[u8]) -> bool {
    let key = in_a_plot(key).map_or(key, |(_, key)| key);
    key.starts_with(name)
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
mod tests;
