//! Maps: the keys under one prefix, with the types of their keys and
//! values.

mod history;
pub(crate) mod path;

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Bound, RangeBounds};

use self::history::History;
use crate::error::Malformed;
use crate::format::Format;
use crate::key::{Key, put_escaped};
use crate::steps::Steps;
use crate::value::Value;

/// The first byte of the keys of a plot, within an app's area: the
/// storage keeps every key from there through the plot key's end on one
/// shard (`oleaph_storage::group::PLOT`).
pub(crate) const PLOT: u8 = 0xFF;

/// The keys under one prefix, with the types of their keys and values:
/// `Map<UserId, Profile>`.
///
/// A map holds no data. It says where its entries are kept and how to
/// read them, so it is a constant that a program, or a schema's generated
/// code, declares once.
pub struct Map<K, V> {
    prefix: Vec<u8>,
    history: History<V>,
    types: PhantomData<fn() -> K>,
}

impl<K, V> fmt::Debug for Map<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Map")
            .field("prefix", &self.prefix)
            .field("history", &self.history)
            .finish_non_exhaustive()
    }
}

impl<K, V> Clone for Map<K, V> {
    fn clone(&self) -> Self {
        Self {
            prefix: self.prefix.clone(),
            history: self.history.clone(),
            types: PhantomData,
        }
    }
}

impl<K: Key, V: Value> Map<K, V> {
    /// The map `name`: its keys are kept after the name, encoded as a key
    /// part, so no two names' maps share a key.
    #[must_use]
    pub fn named(name: &str) -> Self {
        let mut prefix = Vec::new();
        put_escaped(name.as_bytes(), &mut prefix);
        Self {
            prefix,
            history: History::First,
            types: PhantomData,
        }
    }

    /// The keys that begin with `prefix`, for what lays out keys of its own.
    /// It ends with a byte that can be raised, and no key of another map
    /// begins with it.
    #[must_use]
    pub const fn under(prefix: Vec<u8>) -> Self {
        Self {
            prefix,
            history: History::First,
            types: PhantomData,
        }
    }

    /// The map whose keys begin with `prefix`, as those that [`under`](Self::under)
    /// gives do, and whose values are kept as this one's: in the same formats.
    #[must_use]
    pub fn moved(&self, prefix: Vec<u8>) -> Self {
        Self {
            prefix,
            history: self.history.clone(),
            types: PhantomData,
        }
    }

    /// Every key, under no prefix: with [`Raw`](crate::Raw) keys, what
    /// Redis commands see.
    #[must_use]
    pub const fn whole() -> Self {
        Self {
            prefix: Vec::new(),
            history: History::Whole,
            types: PhantomData,
        }
    }

    /// The part of the map in the plot `plot`: its keys lie next to the
    /// other keys of the plot, which a space never splits between
    /// shards. A call that reaches one plot runs on one shard, however far
    /// the app's keys spread.
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        let mut key = Vec::new();
        plot.encode(&mut key);
        let mut prefix = vec![PLOT];
        put_escaped(&key, &mut prefix);
        prefix.extend_from_slice(&self.prefix);
        Self {
            prefix,
            history: self.history.clone(),
            types: PhantomData,
        }
    }

    /// The same keys, all of whose values are in the format that the change
    /// `number` of the app made, or in one that a later change here makes.
    ///
    /// What is left of a [`change`](Self::change) once no value from before it
    /// is: how to read those can go, and the number stays.
    #[must_use]
    pub fn settled(self, number: u32) -> Self {
        Self {
            history: History::settled(Format::new(number)),
            ..self
        }
    }

    /// The value that an app's area keeps as `kept`, in whichever of the
    /// map's formats it is.
    ///
    /// # Errors
    ///
    /// [`Malformed::Format`] when it is in none of them, and as
    /// [`Value::from_bytes`] when it is no value of its format.
    pub fn read(&self, kept: &[u8]) -> Result<V, Malformed> {
        self.history.read(kept)
    }

    /// What an app's area keeps of `value` while the app writes `format`:
    /// the value in the map's newest format up to that one.
    ///
    /// # Errors
    ///
    /// [`Malformed::Format`] when a change since then has no way back.
    pub fn write(&self, value: &V, format: Format) -> Result<Vec<u8>, Malformed> {
        self.history.write(value, format)
    }

    /// The format that values are in as the app writes `writing`: the newest of
    /// the map's up to that one.
    #[must_use]
    pub fn at(&self, writing: Format) -> Format {
        self.history
            .steps()
            .map_or(Format::FIRST, |steps| steps.at(writing))
    }

    /// Nothing, once the app said the number of each change that made its
    /// values.
    ///
    /// # Errors
    ///
    /// [`Malformed::Unsaid`] while it did not.
    pub fn said(&self) -> Result<(), Malformed> {
        self.history.said()
    }

    /// The format its values are written in, unless the app is to write an
    /// older one.
    #[must_use]
    pub fn newest(&self) -> Format {
        self.history.newest()
    }

    /// Whether a change made its values what they are.
    #[must_use]
    pub const fn is_changed(&self) -> bool {
        self.history.is_changed()
    }

    /// The formats its values were in, if any changed them.
    pub(crate) fn steps(&self) -> Option<Steps> {
        self.history.steps().cloned()
    }

    /// The bytes every key of the map begins with: what a procedure that
    /// reaches the map declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        &self.prefix
    }

    /// The bytes `key` is kept under.
    #[must_use]
    pub fn key(&self, key: &K) -> Vec<u8> {
        let mut bytes = self.prefix.clone();
        key.encode(&mut bytes);
        bytes
    }

    /// The key kept under `bytes`.
    ///
    /// # Errors
    ///
    /// [`Malformed::Outside`] when they do not begin with the map's
    /// prefix, and as [`Key::decode`] when the rest is no key.
    pub fn read_key(&self, bytes: &[u8]) -> Result<K, Malformed> {
        let encoded = bytes
            .strip_prefix(self.prefix.as_slice())
            .ok_or(Malformed::Outside)?;
        K::decode(encoded)
    }

    /// The bytes the keys in `bounds` are kept in, `None` when no key is.
    #[must_use]
    pub fn range(&self, bounds: &impl RangeBounds<K>) -> Option<Range> {
        let start = match bounds.start_bound() {
            Bound::Included(key) => self.key(key),
            Bound::Excluded(key) => self.after(key),
            Bound::Unbounded => self.prefix.clone(),
        };
        let end = match bounds.end_bound() {
            Bound::Included(key) => Some(self.after(key)),
            Bound::Excluded(key) => Some(self.key(key)),
            Bound::Unbounded => past(&self.prefix),
        };
        let empty = end.as_ref().is_some_and(|end| *end <= start);
        (!empty).then_some(Range { start, end })
    }

    /// The bytes right after `key`'s: no key of the map lies between.
    /// A part is never a prefix of another, and a raw key followed by
    /// a zero byte is the next raw key.
    fn after(&self, key: &K) -> Vec<u8> {
        let mut bytes = self.key(key);
        bytes.push(0);
        bytes
    }
}

impl<K: Key, V: Value + 'static> Map<K, V> {
    /// The same keys, whose values the change `number` of the app gives another
    /// format: `up` makes a new value of an old one, and `down` the old one of
    /// a new one.
    ///
    /// The app reads and writes new values alone. A value that is still in the
    /// old format goes through `up` as it is read. While the version of the app
    /// from before may run, new values go through `down` as they are written, so
    /// that it can read them.
    ///
    /// ```
    /// use oleaph_data::{Format, Map};
    ///
    /// // Seconds, and then milliseconds.
    /// let waits: Map<String, u64> = Map::<String, u32>::named("waits").change(
    ///     2,
    ///     |seconds| u64::from(seconds) * 1000,
    ///     |ms| u32::try_from(ms / 1000).unwrap_or(u32::MAX),
    /// );
    /// assert_eq!(waits.read(b"3"), Ok(3000), "one from before");
    /// assert_eq!(waits.write(&3000, Format::FIRST)?, b"3");
    /// assert_eq!(waits.write(&3000, Format::new(2))?, b"\xC1\x023000");
    /// # Ok::<(), oleaph_data::Malformed>(())
    /// ```
    #[must_use]
    pub fn change<W: Value + 'static>(
        self,
        number: u32,
        up: fn(V) -> W,
        down: fn(&W) -> V,
    ) -> Map<K, W> {
        self.changed(number, up, Some(down))
    }

    /// The same as [`change`](Self::change), with no way back: the version of
    /// the app from before cannot run once this one does.
    #[must_use]
    pub fn change_for_good<W: Value + 'static>(self, number: u32, up: fn(V) -> W) -> Map<K, W> {
        self.changed(number, up, None)
    }

    /// The same keys and values, each of which the change `number` of the app
    /// does something with: it writes a key of another map for it, say.
    ///
    /// A value says whether that was done, as one says its format. One that the
    /// app writes itself counts as done.
    #[must_use]
    pub fn revisit(self, number: u32) -> Self {
        Self {
            history: self.history.revisited(Format::new(number)),
            ..self
        }
    }

    fn changed<W: Value + 'static>(
        self,
        number: u32,
        up: fn(V) -> W,
        down: Option<fn(&W) -> V>,
    ) -> Map<K, W> {
        Map {
            prefix: self.prefix,
            history: self.history.changed(Format::new(number), up, down),
            types: PhantomData,
        }
    }
}

/// Where the keys that begin with `prefix` end: it raises the last byte, as
/// that of an escaped part's end is, which passes them all; `None` for no
/// prefix, whose keys run past every key.
fn past(prefix: &[u8]) -> Option<Vec<u8>> {
    let (last, before) = prefix.split_last()?;
    let mut past = before.to_vec();
    past.push(last.checked_add(1)?);
    Some(past)
}

/// Keys from a first one up to an end, which is not among them, or past
/// every key: never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    start: Vec<u8>,
    end: Option<Vec<u8>>,
}

impl Range {
    /// Every key that begins with `prefix`, which ends with a byte that
    /// can be raised, or is empty.
    pub(crate) fn under(prefix: Vec<u8>) -> Self {
        Self {
            end: past(&prefix),
            start: prefix,
        }
    }

    /// The first key.
    #[must_use]
    pub fn start(&self) -> &[u8] {
        &self.start
    }

    /// Just past the last key, or `None` past every key.
    #[must_use]
    pub fn end(&self) -> Option<&[u8]> {
        self.end.as_deref()
    }

    /// Whether `key` lies in it.
    #[must_use]
    pub fn contains(&self, key: &[u8]) -> bool {
        key >= self.start.as_slice() && self.end.as_deref().is_none_or(|end| key < end)
    }

    /// Its first key and where it ends.
    #[must_use]
    pub fn into_parts(self) -> (Vec<u8>, Option<Vec<u8>>) {
        (self.start, self.end)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Map;
    use crate::error::Malformed;
    use crate::format::Format;
    use crate::key::Raw;
    use crate::mark::marked;

    fn users() -> Map<u32, String> {
        Map::named("users")
    }

    #[test]
    fn a_maps_part_in_a_plot_lies_after_the_plot_key() {
        let cart: Map<u32, String> = Map::named("cart").in_plot(&7_u32);
        assert_eq!(
            cart.key(&1),
            [
                0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 7, 0, 1, // the plot 7
                b'c', b'a', b'r', b't', 0, 1, // the map
                0, 0, 0, 1, // the key
            ]
        );
        let other: Map<u32, String> = Map::named("cart").in_plot(&8_u32);
        assert!(
            cart.range(&..)
                .is_some_and(|range| !range.contains(&other.key(&1)))
        );
    }

    proptest! {
        #[test]
        fn a_range_holds_the_keys_in_it_and_no_other(
            low: u32, high: u32, key: u32, name in "[a-z\\x00]{0,6}",
        ) {
            let map = users();
            let inside = |range: Option<super::Range>| {
                range.is_some_and(|range| range.contains(&map.key(&key)))
            };
            prop_assert_eq!(inside(map.range(&(low..high))), (low..high).contains(&key));
            prop_assert_eq!(inside(map.range(&(low..=high))), (low..=high).contains(&key));
            prop_assert_eq!(inside(map.range(&(low..))), (low..).contains(&key));
            prop_assert!(inside(map.range(&..)));
            let other: Map<u32, String> = Map::named(&name);
            if name != "users" {
                prop_assert!(!map.range(&..).unwrap().contains(&other.key(&key)));
            }
            prop_assert!(map.key(&key).starts_with(map.prefix()));
        }

        #[test]
        fn keys_read_back(key: (String, u64)) {
            let map: Map<(String, u64), i64> = Map::named("scores");
            prop_assert_eq!(map.read_key(&map.key(&key)), Ok(key));
        }
    }

    #[test]
    fn a_map_whose_change_has_no_number_is_neither_read_nor_written() {
        let changed =
            |number| users().change(number, |name| name + "!", |name: &String| name.clone());
        assert_eq!(users().said(), Ok(()));
        assert_eq!(changed(2).said(), Ok(()));
        let unsaid = changed(Format::UNSAID.get());
        assert_eq!(unsaid.said(), Err(Malformed::Unsaid));
        assert_eq!(unsaid.read(b"ann"), Err(Malformed::Unsaid));
        let wrote = unsaid.write(&"ann".to_owned(), Format::FIRST);
        assert_eq!(wrote, Err(Malformed::Unsaid));
    }

    #[test]
    fn changes_of_one_number_are_made_at_once() {
        let longer = || users().change(2, |name| name + "!", |name: &String| name.replace('!', ""));
        let told = |map: &Map<u32, String>| {
            let formats = crate::Formats::default().of(map).to_string();
            formats.lines().next().unwrap().to_owned()
        };
        let back = longer().change(2, |name| name + "?", |name: &String| name.replace('?', ""));
        assert!(told(&back).ends_with(" 1 2"), "{}", told(&back));
        assert_eq!(back.read(b"ann"), Ok("ann!?".to_owned()));
        let written = back.write(&"ann!?".to_owned(), Format::FIRST);
        assert_eq!(written, Ok(b"ann".to_vec()));
        let forth = longer().change_for_good(2, |name| name + "?");
        assert!(told(&forth).ends_with(" 1 2!"), "{}", told(&forth));
        let later = longer().change_for_good(3, |name| name + "?");
        assert!(told(&later).ends_with(" 1 2 3!"), "{}", told(&later));
    }

    #[test]
    fn a_whole_map_sees_every_key_as_it_is() {
        let map: Map<Raw, Vec<u8>> = Map::whole();
        assert_eq!(map.key(&Raw::new("counter/1")), b"counter/1", "unescaped");
        let every = map.range(&..).unwrap();
        assert!(every.contains(b"\xff"), "every key");
        assert_eq!(every.clone().into_parts(), (Vec::new(), None));
        assert_eq!((every.start(), every.end()), (b"".as_slice(), None));
        let kept = b"\xC1\x02ann";
        assert_eq!(map.read(kept).unwrap(), kept, "a value as it is");
        assert_eq!(map.write(&kept.to_vec(), Format::FIRST).unwrap(), kept);
        assert_eq!(
            map.read_key(b"a\x00b").unwrap(),
            Raw::new(*b"a\x00b"),
            "read as it is"
        );
    }

    fn count(bytes: &[u8]) -> u64 {
        u64::try_from(bytes.len()).unwrap()
    }

    #[test]
    fn a_map_reads_each_of_its_formats_and_writes_the_one_asked_for() {
        let first: Map<u32, String> = Map::named("users");
        let users = first
            .clone()
            .change(3, String::into_bytes, |name| {
                String::from_utf8_lossy(name).to_uppercase()
            })
            .change(
                5,
                |name| count(&name),
                |length| vec![b'x'; usize::try_from(*length).unwrap()],
            );
        assert_eq!(
            (first.newest(), users.newest()),
            (Format::FIRST, Format::new(5))
        );
        assert!(!first.is_changed() && users.is_changed());
        assert!(
            first
                .read(&first.write(&"ann".to_owned(), Format::new(9)).unwrap())
                .is_ok()
        );
        let raw: Map<u32, Vec<u8>> = Map::named("raw");
        assert_eq!(
            raw.write(&vec![0xC1], Format::FIRST).unwrap(),
            [0xC1, 1, 0xC1]
        );
        assert_eq!(users.key(&1), first.key(&1), "the same keys");
        assert_eq!(users.read(b"ann"), Ok(3));
        assert_eq!(users.read(b"\xC1\x03\xFF\xFF"), Ok(2), "bytes, not text");
        assert_eq!(users.read(b"\xC1\x0520"), Ok(20));
        for unknown in [4, 6] {
            let format = Format::new(unknown);
            assert_eq!(
                users.read(&marked(format, b"1".to_vec())),
                Err(Malformed::Format(format))
            );
        }
        let written = |format| users.write(&2, Format::new(format)).unwrap();
        assert_eq!(written(1), b"XX", "through each step");
        assert_eq!(written(2), b"XX", "a change of another map");
        assert_eq!(written(3), b"\xC1\x03xx");
        assert_eq!(
            (written(4), written(5)),
            (written(3), b"\xC1\x052".to_vec())
        );
        assert_eq!(written(9), written(5), "what later changes left as it was");
        assert_eq!(
            users.in_plot(&1_u32).read(b"ann"),
            Ok(3),
            "in a plot as elsewhere"
        );
    }

    #[test]
    fn a_change_without_a_way_back_writes_no_older_format() {
        let counts =
            Map::<u32, String>::named("counts").change_for_good(4, |text| count(text.as_bytes()));
        assert_eq!(counts.read(b"four"), Ok(4));
        assert_eq!(counts.write(&4, Format::new(4)).unwrap(), b"\xC1\x044");
        let before = Format::new(3);
        assert_eq!(counts.write(&4, before), Err(Malformed::Format(before)));
    }

    #[test]
    fn a_settled_map_reads_nothing_from_before() {
        let users = users().settled(2);
        assert_eq!(users.read(b"\xC1\x02ann"), Ok("ann".to_owned()));
        assert_eq!(users.read(b"ann"), Err(Malformed::Format(Format::FIRST)));
        let one = Format::FIRST;
        assert_eq!(
            users.write(&"ann".to_owned(), one),
            Err(Malformed::Format(one))
        );
        let later = users.change(3, |name| count(name.as_bytes()), |_| "x".to_owned());
        assert_eq!(later.read(b"\xC1\x02ann"), Ok(3));
        assert_eq!(later.write(&1, Format::new(2)).unwrap(), b"\xC1\x02x");
    }

    #[test]
    fn a_key_outside_the_map_does_not_read_and_an_empty_range_is_none() {
        let shown = format!("{:?}", users().settled(2));
        assert!(shown.starts_with("Map {"), "{shown}");
        assert!(shown.contains("Format(2)"), "{shown}");
        assert_eq!(users().prefix(), b"users\x00\x01", "the name as a part");
        let other: Map<u32, String> = Map::named("posts");
        assert!(users().read_key(&other.key(&1)).is_err(), "outside");
        assert_eq!(users().range(&(5..5)), None);
        let (high, low) = (5, 4);
        assert_eq!(users().range(&(high..=low)), None);
        let one = users().range(&(5..=5)).unwrap();
        assert_eq!(one.start(), users().key(&5).as_slice());
        assert!(one.contains(&users().key(&5)), "its key");
        assert!(!one.contains(&users().after(&5)), "not its end");
        assert_eq!(one.end(), Some(users().after(&5).as_slice()));
    }
}
