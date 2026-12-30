//! The lines that a call prints.

use std::collections::VecDeque;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

/// The most bytes of one line that are kept.
const MOST_LINE: usize = 16 << 10;
/// The most lines of the beginning of what a call prints that are kept, and
/// of its end.
const MOST_LINES: usize = 128;
/// The most bytes of the beginning of what a call prints that are kept, and
/// of its end.
const MOST_BYTES: usize = 128 << 10;
/// What a line that was too long ends with.
const CUT: &str = "…";

/// How much a line matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Level {
    /// Of use to whoever writes the app.
    Debug,
    /// That something happened.
    Info,
    /// That something may be wrong.
    Warn,
    /// That something failed.
    Error,
}

impl Level {
    /// Every level, the least first.
    pub const ALL: [Self; 4] = [Self::Debug, Self::Info, Self::Warn, Self::Error];

    /// What it is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    /// The level called `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }

    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Debug => 0,
            Self::Info => 1,
            Self::Warn => 2,
            Self::Error => 3,
        }
    }

    pub(crate) fn tagged(tag: u8) -> Result<Self, DecodeError> {
        let mut all = Self::ALL.into_iter();
        all.find(|level| level.tag() == tag)
            .ok_or(DecodeError::Tag(tag))
    }
}

/// A line that a call printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    number: u32,
    level: Level,
    text: String,
}

impl Line {
    /// Which of the lines of its call it is, from 0 on.
    #[must_use]
    pub const fn number(&self) -> u32 {
        self.number
    }

    /// How much it matters.
    #[must_use]
    pub const fn level(&self) -> Level {
        self.level
    }

    /// What it says.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.number.to_le_bytes());
        out.push(self.level.tag());
        put_bytes(out, self.text.as_bytes())
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            number: reader.read()?,
            level: Level::tagged(reader.read()?)?,
            text: text(reader)?,
        })
    }
}

/// The text at the front of `reader`.
pub(crate) fn text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    Ok(text.to_owned())
}

/// `text` as it is safe to show: with what is not to be seen in it, but the
/// ends of its lines, replaced, so that it moves no cursor of the terminal it
/// is shown on.
#[must_use]
pub fn plain(text: &str) -> String {
    let show = |character: char| match character {
        '\n' => '\n',
        '\t' => ' ',
        hidden if hidden.is_control() => char::REPLACEMENT_CHARACTER,
        seen => seen,
    };
    text.chars().map(show).collect()
}

/// `text`, cut at the end of a character when it is longer than `most` bytes.
pub(crate) fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_owned();
    }
    let mut ends = (0..=most).rev();
    let kept = ends.find_map(|end| text.get(..end));
    [kept.unwrap_or_default(), CUT].concat()
}

/// What a call printed: its first lines and its last, when it printed more
/// than is kept of one call. A program that fails says why last, and how it
/// came there first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lines {
    first: Vec<Line>,
    /// The bytes of the first lines.
    taken: usize,
    last: VecDeque<Line>,
    /// The bytes of the last lines.
    held: usize,
    count: u32,
}

impl Lines {
    /// None.
    pub const NONE: Self = Self {
        first: Vec::new(),
        taken: 0,
        last: VecDeque::new(),
        held: 0,
        count: 0,
    };

    /// Adds a line of `level` that says `text`.
    pub fn push(&mut self, level: Level, text: &str) {
        let line = Line {
            number: self.count,
            level,
            text: cut(text, MOST_LINE),
        };
        self.count = self.count.saturating_add(1);
        let size = line.text.len();
        let taken = self.taken.saturating_add(size);
        if self.last.is_empty() && self.first.len() < MOST_LINES && taken <= MOST_BYTES {
            self.taken = taken;
            self.first.push(line);
            return;
        }
        self.held = self.held.saturating_add(size);
        self.last.push_back(line);
        while self.last.len() > MOST_LINES || self.held > MOST_BYTES {
            let Some(gone) = self.last.pop_front() else {
                break;
            };
            self.held = self.held.saturating_sub(gone.text.len());
        }
    }

    /// Whether the call printed nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// How many lines the call printed, those that are not kept too.
    #[must_use]
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// The end of what the call printed that matters as `least` or more, as
    /// text: the last lines that fit in `most` bytes, or the beginning of the
    /// last when it alone does not.
    #[must_use]
    pub fn end(&self, least: Level, most: usize) -> String {
        let matters = |line: &&Line| line.level >= least;
        let mut lines = self.first.iter().chain(&self.last).filter(matters);
        let mut left = most;
        let mut end = VecDeque::new();
        for line in lines.clone().rev() {
            let taken = line.text.len().saturating_add(1);
            if taken > left {
                break;
            }
            left = left.saturating_sub(taken);
            end.push_front(line.text.as_str());
        }
        if end.is_empty() {
            return lines
                .next_back()
                .map_or_else(String::new, |line| cut(&line.text, most));
        }
        end.make_contiguous().join("\n")
    }

    /// The lines that are kept, in order.
    pub fn iter(&self) -> impl Iterator<Item = &Line> {
        self.first.iter().chain(&self.last)
    }

    /// The same, with only the lines that `wanted` wants.
    pub(crate) fn only(mut self, wanted: impl Fn(&Line) -> bool) -> Self {
        self.first.retain(&wanted);
        self.last.retain(&wanted);
        self
    }

    /// Appends `count u32 | kept u32 | lines`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.count.to_le_bytes());
        put_count(out, self.first.len().saturating_add(self.last.len()))?;
        self.iter().try_for_each(|line| line.encode(out))
    }

    /// Reads what [`Lines::encode`] wrote off the front of `reader`. What is
    /// read takes no more lines in.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read()?;
        let kept = reader.read::<u32>()?;
        let first: Result<_, _> = (0..kept).map(|_| Line::decode(reader)).collect();
        Ok(Self {
            first: first?,
            count,
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{CUT, Level, Lines, MOST_BYTES, MOST_LINE, MOST_LINES, cut, plain};

    fn numbers(lines: &Lines) -> Vec<u32> {
        lines.iter().map(super::Line::number).collect()
    }

    #[test]
    fn levels_are_called_what_they_are() {
        for level in Level::ALL {
            assert_eq!(Level::named(level.name()), Some(level));
            assert_eq!(Level::tagged(level.tag()), Ok(level));
        }
        assert_eq!(Level::named("loud"), None);
        assert!(Level::tagged(4).is_err());
        assert!(Level::Debug < Level::Info && Level::Warn < Level::Error);
    }

    #[test]
    fn a_text_moves_no_cursor() {
        assert_eq!(plain("a\tb\nあ"), "a b\nあ");
        assert_eq!(plain("\x1b[2J\r\u{9b}x"), "\u{fffd}[2J\u{fffd}\u{fffd}x");
    }

    #[test]
    fn a_line_too_long_is_cut_where_a_character_ends() {
        assert_eq!(cut("abc", 3), "abc");
        assert_eq!(cut("abcd", 3), format!("abc{CUT}"));
        assert_eq!(cut("aあ", 3), format!("a{CUT}"));
        let mut lines = Lines::default();
        lines.push(Level::Info, &"x".repeat(MOST_LINE + 1));
        let line = lines.iter().next().unwrap();
        assert_eq!(line.text().len(), MOST_LINE + CUT.len());
        assert_eq!((line.number(), line.level()), (0, Level::Info));
    }

    //= docs/apps.md#read-its-logs
    //# A call keeps its first and last 128 lines
    #[test]
    fn the_beginning_and_the_end_are_kept_of_many_lines() {
        let mut lines = Lines::default();
        assert!(lines.is_empty());
        let most = u32::try_from(MOST_LINES).unwrap();
        for _ in 0..2 * most {
            lines.push(Level::Info, "x");
        }
        assert_eq!(
            numbers(&lines),
            (0..2 * most).collect::<Vec<_>>(),
            "all fit"
        );
        lines.push(Level::Error, "last");
        let kept: Vec<u32> = (0..most).chain(most + 1..=2 * most).collect();
        assert_eq!(numbers(&lines), kept);
        assert_eq!(lines.count(), 2 * most + 1);
        assert!(!lines.is_empty());
    }

    #[test]
    fn the_beginning_and_the_end_are_kept_of_many_bytes() {
        let mut lines = Lines::default();
        let whole = "x".repeat(MOST_LINE);
        let fit = 8;
        assert_eq!(fit * MOST_LINE, MOST_BYTES);
        for _ in 0..2 * fit {
            lines.push(Level::Info, &whole);
        }
        assert_eq!(lines.iter().count(), 2 * fit, "all fit");
        lines.push(Level::Info, "x");
        let kept = numbers(&lines);
        assert_eq!(kept.len(), 2 * fit);
        assert!(!kept.contains(&u32::try_from(fit).unwrap()));
    }

    #[test]
    fn lines_stay_in_order_when_one_that_follows_would_fit() {
        let whole = "x".repeat(MOST_LINE);
        let mut lines = Lines::default();
        for _ in 0..7 {
            lines.push(Level::Info, &whole);
        }
        lines.push(Level::Info, &"x".repeat(MOST_LINE - 1));
        lines.push(Level::Info, "xx");
        lines.push(Level::Info, "x");
        assert_eq!(numbers(&lines), (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn the_end_is_of_the_last_lines_that_matter() {
        let mut lines = Lines::default();
        assert_eq!(lines.end(Level::Debug, 9), "");
        for (level, text) in [
            (Level::Error, "one"),
            (Level::Warn, "two"),
            (Level::Debug, "not this"),
            (Level::Error, "three"),
        ] {
            lines.push(level, text);
        }
        let end = |most| lines.end(Level::Warn, most);
        assert_eq!(end(100), "one\ntwo\nthree");
        assert_eq!(end(14), "one\ntwo\nthree", "each with its end of line");
        assert_eq!(end(13), "two\nthree");
        assert_eq!(end(9), "three");
        assert_eq!(end(2), format!("th{CUT}"), "the last does not fit");
    }

    #[test]
    fn only_what_is_wanted_is_left() {
        let mut lines = Lines::default();
        for at in 0..300 {
            let level = if at % 2 == 0 {
                Level::Info
            } else {
                Level::Warn
            };
            lines.push(level, "x");
        }
        let warned = lines.clone().only(|line| line.level() == Level::Warn);
        assert_eq!(warned.iter().count(), MOST_LINES);
        assert!(warned.iter().all(|line| line.level() == Level::Warn));
        assert!(warned.iter().any(|line| line.number() == 299));
        assert!(lines.only(|_| false).iter().next().is_none());
    }
}
