//! What an app's changes are of, and how the database has them made.

use std::fmt;

use oleaph_data::{Format, Formats, Key, Located, Map, Value, unmarked};

#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::{formats, keys};
#[cfg(any(test, feature = "testing"))]
use crate::area::memory::{formats, keys};
use crate::area::pages::Slot;
use crate::call::{Call, Update};
use crate::card::Card;
use crate::error::{Error, Failed, Refusal};
use crate::kept::cell::Cell;
use crate::kept::records::Records;
use crate::kept::records::journal::Journal;
use crate::kept::records::queue::Queue;
use crate::kept::volume::Volume;

/// The procedure that the database calls to rewrite values: no one else may.
const REWRITE: &str = "oleaph:migrate";

/// The same for what runs once, whose number is its argument.
const ONCE: &str = "oleaph:once";

/// The card whose description is the [`Formats`] of the app's data.
const FORMATS: &str = "oleaph:migrations";

/// Writes what a key keeps, which is given, in the format asked for.
type Rewrite = Box<dyn Fn(&[u8], &[u8], Format) -> Result<(), Error>>;

/// Does something with the value kept under a key.
type Visit = Box<dyn Fn(&mut Update<'_>, &[u8], &[u8]) -> Result<(), Failed>>;

/// What an app does once, whatever it keeps.
pub(super) type Run = fn(&mut Update<'_>) -> Result<(), Failed>;

/// What changes in an app's data: what [`Migrations`](crate::Migrations) gather.
#[derive(Default)]
pub struct Changes {
    formats: Formats,
    /// How to rewrite what each structure keeps, by what its keys begin with.
    data: Vec<(Vec<u8>, Rewrite)>,
    /// What is done with each value of a map, by the same and the number.
    each: Vec<(Vec<u8>, Format, Visit)>,
    once: Vec<(Format, Run)>,
    /// The first thing that was said wrong.
    wrong: Option<String>,
}

/// What keeps values that may change as the app runs.
pub trait Changing: sealed::Sealed {
    /// `all`, and what changed of its values.
    #[doc(hidden)]
    fn __told(&self, all: Changes) -> Changes;
}

pub(in crate::kept) mod sealed {
    pub trait Sealed {}
}

impl<K, V> sealed::Sealed for Map<K, V> {}
impl<V> sealed::Sealed for Cell<V> {}
impl<V> sealed::Sealed for Journal<V> {}
impl<V> sealed::Sealed for Queue<V> {}
impl sealed::Sealed for Volume {}

impl<K: Key + 'static, V: Value + 'static> Changing for Map<K, V> {
    fn __told(&self, all: Changes) -> Changes {
        let map = self.clone();
        all.with(self, move |key, value, format| {
            let value = map.write(&map.read(value)?, format)?;
            let _was = keys::put(key, &value).map_err(Refusal::from)?;
            Ok(())
        })
    }
}

impl<V: Value + 'static> Changing for Cell<V> {
    fn __told(&self, all: Changes) -> Changes {
        self.as_map().__told(all)
    }
}

impl<V: Value + 'static> Changing for Journal<V> {
    fn __told(&self, all: Changes) -> Changes {
        records(self.records(), all)
    }
}

impl<V: Value + 'static> Changing for Queue<V> {
    fn __told(&self, all: Changes) -> Changes {
        records(self.records(), all)
    }
}

impl Changing for Volume {
    fn __told(&self, all: Changes) -> Changes {
        let (volume, after) = (self.clone(), named(self.formats()).len());
        all.with(self.formats(), move |key, _value, _format| {
            let (prefix, slot) = lying(key, after)?;
            volume.rewrite_slot(&prefix, slot)
        })
    }
}

/// `all`, and what changed of `kept`.
fn records<V: Value + 'static>(kept: &Records<V>, all: Changes) -> Changes {
    let (records, after) = (kept.clone(), named(kept.values()).len());
    all.with(kept.values(), move |key, _value, format| {
        let (prefix, slot) = lying(key, after)?;
        records.moved(prefix).rewrite(slot, format)
    })
}

/// What the keys begin with of the pages that `key` is of, and which of them it
/// is, where it goes on past `after` bytes in no plot and in a scope that
/// nothing splits.
///
/// What it held is to be read again: an earlier page that was given may have
/// written in this one.
fn lying(key: &[u8], after: usize) -> Result<(Vec<u8>, Slot), Error> {
    let located = Located::of(key);
    let page = located.key().get(after..).unwrap_or_default();
    let prefix = key.strip_suffix(page).unwrap_or(key).to_vec();
    let slot = if page.is_empty() {
        Slot::Extent
    } else {
        Slot::Page(u32::decode(page)?)
    };
    Ok((prefix, slot))
}

impl Changes {
    /// The same, and the changes of `map`, whose values `rewrite` writes again.
    fn with<K: Key, V: Value>(
        mut self,
        map: &Map<K, V>,
        rewrite: impl Fn(&[u8], &[u8], Format) -> Result<(), Error> + 'static,
    ) -> Self {
        let name = named(map);
        if map.is_changed() && self.data.iter().all(|(known, _)| *known != name) {
            self.data.push((name, Box::new(rewrite)));
        }
        let formats = self.formats.of(map);
        Self { formats, ..self }
    }

    /// The same, and `visit`, which the change `number` runs for each value of `map`.
    pub(super) fn each<K, V>(self, number: u32, map: &Map<K, V>, visit: Visit) -> Self
    where
        K: Key + 'static,
        V: Value + 'static,
    {
        let mut all = map.__told(self);
        if !all.formats.has(map, number) {
            all = all.wrong(format!(
                "the map of the change {number} is not one to revisit then"
            ));
        }
        all.each.push((named(map), Format::new(number), visit));
        all
    }

    /// The same, where `wrong` was said.
    pub(super) fn wrong(mut self, wrong: String) -> Self {
        let _first = self.wrong.get_or_insert(wrong);
        self
    }

    /// The same, and `run`, which the change `number` does once for the space.
    pub(super) fn once(mut self, number: u32, run: Run) -> Self {
        self.once.push((Format::new(number), run));
        let formats = self.formats.once(number);
        Self { formats, ..self }
    }

    /// The same, where the changes up to `number` are of maps that the app
    /// has no more.
    pub(super) fn settled(self, number: u32) -> Self {
        let formats = self.formats.settled(number);
        Self { formats, ..self }
    }

    /// What `call` replies: the database's call of what is here, or else what
    /// `procedures` do.
    pub(super) fn call(
        self,
        mut call: Call,
        procedures: impl FnOnce(Call) -> Result<Vec<u8>, Failed>,
    ) -> Result<Vec<u8>, Failed> {
        if let Some(wrong) = self.wrong {
            return Err(Failed::with(wrong));
        }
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
                rewrite(key, value, writing)?;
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
        let maps = self.data.iter();
        let maps = maps.filter(|(name, _)| located.key().starts_with(name));
        // The map of every key has the shortest name.
        let map = maps.max_by_key(|(name, _)| name.len());
        map.map(|(_, rewrite)| rewrite)
    }

    /// The card that says the formats of the app's data, if any change is known.
    pub(super) fn card(&self) -> Option<Card> {
        if let Some(wrong) = &self.wrong {
            return Some(Card::update(FORMATS, wrong));
        }
        let changed = !self.formats.is_first();
        changed.then(|| Card::update(FORMATS, &self.formats.to_string()))
    }
}

/// What the keys of `map` begin with, in no plot and in a scope that nothing
/// splits.
pub(super) fn named<K: Key, V: Value>(map: &Map<K, V>) -> Vec<u8> {
    Located::of(map.prefix()).key().to_vec()
}

impl fmt::Debug for Changes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Changes")
            .field("formats", &self.formats)
            .field("wrong", &self.wrong)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::{Format, Formats, Map, Raw, Value as _};

    use super::Changes;
    use crate::call::{Call, Update};
    use crate::card::Card;
    use crate::error::Failed;
    use crate::kept::data::migrations::{Migrations, Visited};
    use crate::testing::TestDb;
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

    /// What `say` adds to none.
    fn of(say: impl FnOnce(Migrations) -> Migrations) -> Changes {
        Migrations::within(Changes::default(), &Scope::named("any"), |_, none| {
            say(none)
        })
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
        let changes = |none: Migrations| {
            none.of(&waits())
                .of(&waits().in_plot(&7_u32))
                .of(&Map::<u32, String>::named("words"))
                .each(3, &orders(), fails)
                .once(4, |_update| Ok(()))
                .settled(1)
        };
        assert_eq!(of(changes).data.len(), 2, "each map once");
        let cards = said(changes(Migrations::new()));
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
        let changes = of(|none| none.each(3, &orders(), fails).of(&waits()));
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
        let changes = of(|none| none.of(&waits()).of(&all));
        let rewritten = |key: Vec<u8>| {
            let rewrite = changes.rewriting(&key).unwrap();
            let mut db = TestDb::new();
            let value = 7_u32.to_bytes();
            db.update(|_| rewrite(&key, &value, Format::new(2)))
                .unwrap();
            let kept = db
                .query(|query| query.get(&Map::<Raw, Vec<u8>>::whole(), &Raw::new(key.as_slice())));
            waits().read(&kept.unwrap().unwrap()).unwrap()
        };
        assert_eq!(rewritten(waits().key(&"ann".to_owned())), 7);
        assert_eq!(rewritten(b"other".to_vec()), 0);
        assert!(Changes::default().rewriting(b"other").is_none());
        assert!(
            format!("{changes:?}").contains("wrong: None"),
            "{changes:?}"
        );
    }

    #[test]
    fn a_visit_is_told_the_key_the_value_and_the_plot() {
        let changes = of(|none| none.each(3, &orders(), fails));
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
        let changes = of(|none| {
            none.each(3, &orders("hall"), fails)
                .of(Cell::<u32>::named("open").of("hall").revisit(3).as_map())
        });
        assert_eq!(changes.data.len(), 2);
        let mut call = Call::__new(String::new(), Vec::new(), Vec::new());
        let entries = [orders("bar").key(&1), b"tea".to_vec()];
        let failed = changes.rewrite(&mut call.update(), &entries).unwrap_err();
        let failed = String::from_utf8(failed.into_bytes()).unwrap();
        assert_eq!(failed, "1 tea None [Text(\"bar\"), Integer(7)]");
    }
}
