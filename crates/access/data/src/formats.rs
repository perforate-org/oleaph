//! Which formats an app's data was in, and which of them a version of the app
//! reads and writes.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Bound;
use std::str::FromStr;

use crate::format::Format;
use crate::key::{Key, KeyPart as _, KeyReader};
use crate::map::{Map, PLOT};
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
    /// The same, and those of `map`, if it changed.
    #[must_use]
    pub fn of<K: Key, V: Value>(mut self, map: &Map<K, V>) -> Self {
        if let Some(steps) = map.steps() {
            let prefix = map.prefix();
            let name = in_plot(prefix).unwrap_or(prefix);
            let _same = self.maps.insert(name.to_vec(), steps);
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
        let key = in_plot(key).unwrap_or(key);
        // The name of a map ends where no longer one's goes on, so there is one
        // but for the map of every key, which has none.
        let (last, steps) = self
            .maps
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(key)))
            .next_back()?;
        let steps = if key.starts_with(last) {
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
        let prefix = map.prefix();
        let steps = self.maps.get(in_plot(prefix).unwrap_or(prefix));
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

/// What is left of `key` past the plot that it lies in, if it lies in one.
fn in_plot(key: &[u8]) -> Option<&[u8]> {
    in_a_plot(key).map(|(_, rest)| rest)
}

/// The plot that `key` of an app's area lies in, as a key encodes it, and what
/// is left of `key` past it, if it lies in one.
#[must_use]
pub fn in_a_plot(key: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut reader = KeyReader::new(key.strip_prefix(&[PLOT])?);
    let plot = Vec::<u8>::read(&mut reader).ok()?;
    Some((plot, reader.rest()))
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
mod tests;
