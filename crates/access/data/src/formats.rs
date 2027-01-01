//! Which formats an app's data was in, and which of them a version of the app
//! reads and writes.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Bound;
use std::str::FromStr;

use crate::format::Format;
use crate::key::Key;
use crate::map::Map;
use crate::map::path::Located;
use crate::steps::{Steps, Way};
use crate::value::Value;

/// Text that says no [`Formats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the formats of an app's data")]
#[non_exhaustive]
pub struct BadFormats;

/// The formats of an app's data: which map each change is of, and what runs
/// once.
///
/// An app's component says them as text, by which the database knows the
/// versions that may run on the data that is there, and the values that it has
/// yet to rewrite. There is a line for each map that changed, with the bytes its
/// keys begin with, its oldest format and those that a change made, a `!` after
/// each that has no way back:
///
/// ```text
/// map 7573657273000101 1 2 4!
/// once 3
/// settled 1
/// ```
///
/// ```
/// use oleaph_data::{Format, Formats, Map};
///
/// let users = Map::<u32, String>::named("users").change(2, String::into_bytes, |name| {
///     String::from_utf8_lossy(name).into_owned()
/// });
/// let formats = Formats::default().of(&users);
/// assert_eq!(formats.newest(), Format::new(2));
/// assert!(formats.reads(Format::FIRST) && formats.writes(Format::FIRST));
/// assert_eq!(formats.of_value(&users.key(&1), Format::new(2)), Some(Format::new(2)));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Formats {
    /// Those of each map, by what its keys begin with.
    maps: BTreeMap<Vec<u8>, Steps>,
    /// What runs once, in order.
    once: Vec<Format>,
    /// The number up to which nothing else is left of the changes.
    settled: Format,
}

impl Default for Formats {
    fn default() -> Self {
        Self {
            maps: BTreeMap::new(),
            once: Vec::new(),
            settled: Format::FIRST,
        }
    }
}

impl Formats {
    /// The same, and those of `map`, if it changed: in every plot, and for every
    /// key that its scope is split by.
    #[must_use]
    pub fn of<K: Key, V: Value>(mut self, map: &Map<K, V>) -> Self {
        if let Some(steps) = map.steps() {
            let name = Located::of(map.prefix());
            let _same = self.maps.insert(name.key().to_vec(), steps);
        }
        self
    }

    /// The same, and something that runs once, by the number `number`.
    #[must_use]
    pub fn once(mut self, number: u32) -> Self {
        let format = Format::new(number);
        if let Err(at) = self.once.binary_search(&format) {
            self.once.insert(at, format);
        }
        self
    }

    /// The same, where the changes up to `number` are of maps that are gone:
    /// what is left of one once the app needs no more of it.
    #[must_use]
    pub fn settled(self, number: u32) -> Self {
        let settled = self.settled.max(Format::new(number));
        Self { settled, ..self }
    }

    /// The format that the app writes in the end.
    #[must_use]
    pub fn newest(&self) -> Format {
        let maps = self.maps.values().map(Steps::newest);
        maps.chain(self.once.last().copied())
            .fold(self.settled, Ord::max)
    }

    /// Whether it reads all that an app wrote as it wrote `format`.
    #[must_use]
    pub fn reads(&self, format: Format) -> bool {
        self.lies_from(format, Steps::oldest)
    }

    /// Whether it can write `format`, for those versions to read that know no
    /// later one.
    #[must_use]
    pub fn writes(&self, format: Format) -> bool {
        self.lies_from(format, Steps::writable)
    }

    fn lies_from(&self, format: Format, first: impl Fn(&Steps) -> Format) -> bool {
        (self.first(first)..=self.newest()).contains(&format)
    }

    fn first(&self, first: impl Fn(&Steps) -> Format) -> Format {
        let firsts = self.maps.values().map(first);
        firsts.fold(self.settled, Ord::max)
    }

    /// Whether it reads each format that `other` does.
    #[must_use]
    pub fn reads_all_of(&self, other: &Self) -> bool {
        self.first(Steps::oldest) <= other.first(Steps::oldest) && self.newest() >= other.newest()
    }

    /// The newest format that both it and `other` can write, if there is one:
    /// where one goes over to the other, its data is in that.
    #[must_use]
    pub fn shared_with(&self, other: &Self) -> Option<Format> {
        // Each writes every format from its first on up to its newest.
        let format = self.newest().min(other.newest());
        (self.writes(format) && other.writes(format)).then_some(format)
    }

    /// The format that the value of `key` of the app's area is in once the app
    /// writes `writing`: `None` for a key of no map that changed.
    #[must_use]
    pub fn of_value(&self, key: &[u8], writing: Format) -> Option<Format> {
        let located = Located::of(key);
        let unsplit = located.key();
        // The name of a map ends where no longer one's goes on, so there is one
        // but for the map of every key, which has none.
        let (last, steps) = self
            .maps
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(unsplit)))
            .next_back()?;
        let steps = if unsplit.starts_with(last) {
            steps
        } else {
            self.maps.get([].as_slice())?
        };
        Some(steps.at(writing))
    }

    /// Whether the change `number` did something with each value of `map`.
    #[must_use]
    pub fn has<K: Key, V: Value>(&self, map: &Map<K, V>, number: u32) -> bool {
        let format = Format::new(number);
        let steps = self.maps.get(Located::of(map.prefix()).key());
        steps.is_some_and(|steps| steps.at(format) == format)
    }

    /// Whether nothing ever changed.
    #[must_use]
    pub fn is_first(&self) -> bool {
        *self == Self::default()
    }

    /// What is to run once, in order, between the format `ran` and `writing`.
    pub fn once_after(&self, ran: Format, writing: Format) -> impl Iterator<Item = Format> {
        let due = self.once.iter().copied();
        due.filter(move |format| *format > ran && *format <= writing)
    }
}

impl fmt::Display for Formats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (prefix, steps) in &self.maps {
            f.write_str("map ")?;
            if prefix.is_empty() {
                f.write_str("-")?;
            }
            prefix.iter().try_for_each(|byte| write!(f, "{byte:02x}"))?;
            writeln!(f, " {steps}")?;
        }
        for format in &self.once {
            writeln!(f, "once {format}")?;
        }
        writeln!(f, "settled {}", self.settled)
    }
}

impl FromStr for Formats {
    type Err = BadFormats;

    fn from_str(text: &str) -> Result<Self, BadFormats> {
        let mut formats = Self::default();
        for line in text.lines() {
            let mut words = line.split(' ');
            match words.next() {
                Some("map") => {
                    let prefix = bytes_of(words.next().ok_or(BadFormats)?)?;
                    let oldest = Steps::since(number(words.next())?);
                    let steps = words.try_fold(oldest, step)?;
                    let _same = formats.maps.insert(prefix, steps);
                }
                Some("once") => formats = formats.once(number(words.next())?.get()),
                Some("settled") => formats = formats.settled(number(words.next())?.get()),
                _ => return Err(BadFormats),
            }
        }
        Ok(formats)
    }
}

/// `steps`, and the one that `word` says, which comes after them.
fn step(steps: Steps, word: &str) -> Result<Steps, BadFormats> {
    let (digits, way) = word
        .strip_suffix('!')
        .map_or((word, Way::Back), |digits| (digits, Way::Forth));
    let format = number(Some(digits))?;
    if format <= steps.newest() {
        return Err(BadFormats);
    }
    Ok(steps.and(format, way))
}

/// The format of the number that `word` says.
fn number(word: Option<&str>) -> Result<Format, BadFormats> {
    let number = word.and_then(|word| word.parse().ok());
    number
        .filter(|number| *number > 0)
        .map(Format::new)
        .ok_or(BadFormats)
}

/// The bytes that `word` says in hexadecimal digits, or none for `-`.
fn bytes_of(word: &str) -> Result<Vec<u8>, BadFormats> {
    if word == "-" {
        return Ok(Vec::new());
    }
    let mut digits = word.chars().map(|digit| digit.to_digit(16));
    let mut bytes = Vec::new();
    while let Some(high) = digits.next() {
        let (Some(high), Some(Some(low))) = (high, digits.next()) else {
            return Err(BadFormats);
        };
        let byte = high.checked_mul(16).and_then(|high| high.checked_add(low));
        bytes.push(
            byte.and_then(|byte| byte.try_into().ok())
                .ok_or(BadFormats)?,
        );
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{BadFormats, Formats};
    use crate::format::Format;
    use crate::map::Map;
    use crate::map::path::{Path, Standard};

    fn kept(name: &str) -> Map<u32, String> {
        Map::named(name)
    }

    fn same(value: String) -> String {
        value
    }

    fn formats() -> Formats {
        let users = kept("users").change(2, same, String::clone);
        let users = users.change_for_good(4, same).revisit(6);
        let carts = kept("carts").settled(3).in_plot(&7_u32);
        Formats::default()
            .of(&users)
            .of(&carts)
            .of(&kept("words"))
            .once(5)
            .once(3)
            .once(5)
    }

    #[test]
    fn formats_read_as_they_are_written() {
        let said = "map 63617274730001 3\nmap 75736572730001 1 2 4! 6\nonce 3\nonce 5\nsettled 1\n";
        assert_eq!(formats().to_string(), said);
        assert_eq!(said.parse(), Ok(formats()));
        let whole = "map - 1 2\nsettled 7\n";
        assert_eq!(whole.parse::<Formats>().unwrap().to_string(), whole);
        for bad in [
            "maps 00 1",
            "map",
            "map 0 1",
            "map 0g 1",
            "map 00",
            "map 00 0",
            "map 00 2 2",
            "map 00 1 3 2",
            "map 00 1 !",
            "once",
            "once x",
            "settled",
            "settled 0",
            "\n",
        ] {
            assert_eq!(bad.parse::<Formats>(), Err(BadFormats), "{bad}");
        }
    }

    #[test]
    fn a_version_reads_from_the_oldest_and_writes_from_the_last_way_back() {
        let which = |has: &dyn Fn(Format) -> bool| {
            let formats = (1..9).filter(|number| has(Format::new(*number)));
            formats.collect::<Vec<_>>()
        };
        let all = formats();
        assert_eq!(which(&|format| all.reads(format)), [3, 4, 5, 6]);
        assert_eq!(which(&|format| all.writes(format)), [4, 5, 6]);
        let none = Formats::default();
        assert!(none.is_first() && !all.is_first());
        assert_eq!(which(&|format| none.reads(format)), [1]);
        assert_eq!(which(&|format| none.writes(format)), [1]);
        let gone = Formats::default().settled(3).settled(2);
        assert_eq!(which(&|format| gone.reads(format)), [3]);
        let once = Formats::default().once(2);
        assert_eq!(which(&|format| once.reads(format)), [1, 2]);
        assert_eq!(which(&|format| once.writes(format)), [1, 2]);
    }

    #[test]
    fn a_version_reads_what_another_does_and_shares_a_format_with_it() {
        let says = |steps: &str| format!("map 6e {steps}\n").parse::<Formats>().unwrap();
        let (two, three) = (says("1 2"), says("1 2 3"));
        let (later, one_way) = (says("2 3"), says("1 2 3!"));
        assert!(three.reads_all_of(&two));
        assert!(three.reads_all_of(&three) && three.reads_all_of(&later));
        assert!(!two.reads_all_of(&three), "it knows no third");
        assert!(!later.reads_all_of(&three), "nor this one the first");

        assert_eq!(three.shared_with(&two), Some(Format::new(2)));
        assert_eq!(two.shared_with(&three), Some(Format::new(2)));
        assert_eq!(later.shared_with(&one_way), Some(Format::new(3)));
        assert_eq!(
            two.shared_with(&one_way),
            None,
            "that writes the third alone"
        );
        assert_eq!(one_way.shared_with(&two), None);
    }

    #[test]
    fn a_value_is_in_the_last_format_of_its_map() {
        let formats = formats();
        let of = |key: &[u8], writing| formats.of_value(key, Format::new(writing)).map(Format::get);
        let ann = kept("users").key(&1);
        let written: Vec<_> = (1..8).map(|writing| of(&ann, writing).unwrap()).collect();
        assert_eq!(written, [1, 2, 2, 4, 4, 6, 6]);
        assert_eq!(of(&kept("users").in_plot(&9_u32).key(&1), 5), Some(4));
        assert_eq!(of(&kept("carts").key(&1), 5), Some(3));
        for other in ["use", "usersx", "a", "words", "z"] {
            assert_eq!(of(&kept(other).key(&1), 5), None, "{other}");
        }
        assert_eq!(of(b"\xFFno plot", 5), None);
    }

    #[test]
    fn a_change_is_of_every_map_that_a_key_tells_from_others_of_its_name() {
        let views = |page: &str| {
            let map = Path::named("views").of(page).holding(Standard::Cell);
            Map::<(), u32>::revisit(map, 2)
        };
        let formats = Formats::default().of(&views("about"));
        let home = views("home").in_plot(&7_u8).key(&());
        assert!(formats.has(&views("home"), 2) && !formats.has(&views("home"), 3));
        assert_eq!(
            formats.of_value(&home, Format::new(2)),
            Some(Format::new(2))
        );
        let others = Path::named("views").holding::<u8, u8>(Standard::Map);
        assert_eq!(formats.of_value(&others.key(&1), Format::new(2)), None);
    }

    #[test]
    fn the_map_of_every_key_has_those_of_no_other() {
        let whole: Formats = "map - 1 2\nmap 75736572730001 1 3".parse().unwrap();
        let of = |key: &[u8]| whole.of_value(key, Format::new(9)).map(Format::get);
        assert_eq!(
            (of(b"zoo"), of(b"a"), of(&kept("users").key(&1))),
            (Some(2), Some(2), Some(3))
        );
    }

    #[test]
    fn what_runs_once_runs_in_order_between_two_formats() {
        let formats = formats().once(9);
        let due = |ran, writing| {
            let due = formats.once_after(Format::new(ran), Format::new(writing));
            due.map(Format::get).collect::<Vec<_>>()
        };
        assert_eq!(due(1, 9), [3, 5, 9]);
        assert_eq!(due(3, 8), [5]);
        assert_eq!(due(5, 3), []);
    }

    #[test]
    fn a_value_revisited_is_the_same_and_says_so() {
        let users = kept("users").change(2, same, String::clone).revisit(3);
        let ann = "ann".to_owned();
        assert_eq!(users.read(b"ann").as_ref(), Ok(&ann));
        assert_eq!(users.read(b"\xC1\x02ann").as_ref(), Ok(&ann));
        assert_eq!(users.read(b"\xC1\x03ann").as_ref(), Ok(&ann));
        let written = |format| users.write(&ann, Format::new(format)).unwrap();
        assert_eq!(written(1), b"ann");
        assert_eq!(written(2), b"\xC1\x02ann");
        assert_eq!(written(3), b"\xC1\x03ann");
    }

    proptest! {
        #[test]
        fn text_never_panics(text in "(map|once|settled| |[0-9a-f]{0,4}|!|-|\n){0,12}") {
            if let Ok(formats) = text.parse::<Formats>() {
                prop_assert_eq!(formats.to_string().parse(), Ok(formats));
            }
        }
    }
}
