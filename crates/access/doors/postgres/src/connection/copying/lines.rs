//! The lines of what a client sends, whatever pieces they come in.

use std::mem;

use crate::refusal::{Refusal, State};

/// Whether more is to come of what a client sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Stage {
    More,
    Over,
}

/// What is between two lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    Feed,
    ReturnAndFeed,
}

/// What a byte is within.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    Line,
    /// The byte before it takes away what it would mean.
    Escaped,
    /// The value that it is of is quoted.
    Quotes,
    EscapedInQuotes,
    /// The byte before it is a carriage return, which ends a line together
    /// with a line feed.
    Return,
}

/// What takes away the meaning of the end of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Escape {
    /// A `\` before it.
    Backslash,
    /// Quotes around it, which one byte takes away the meaning of.
    Quotes { quote: u8, escape: u8 },
}

/// Lines, as far as they came.
#[derive(Debug)]
pub(super) struct Lines {
    escape: Escape,
    ends: Option<Ends>,
    kept: Vec<u8>,
    /// Where the next line starts.
    start: usize,
    /// Up to where it was looked through, and what the byte there is within.
    seen: usize,
    within: Within,
}

impl Lines {
    /// None yet.
    pub(super) const fn new(escape: Escape) -> Self {
        Self {
            escape,
            ends: None,
            kept: Vec::new(),
            start: 0,
            seen: 0,
            within: Within::Line,
        }
    }

    /// `bytes` came.
    pub(super) fn push(&mut self, bytes: &[u8]) {
        drop(self.kept.drain(..self.start.min(self.kept.len())));
        self.seen = self.seen.saturating_sub(self.start);
        self.start = 0;
        self.kept.extend_from_slice(bytes);
    }

    /// How many bytes it holds.
    pub(super) const fn held(&self) -> usize {
        self.kept.len()
    }

    /// The next line without its end; `None` when it did not come yet, or
    /// there is none.
    ///
    /// # Errors
    ///
    /// When it does not end as the one before it, or not at all.
    pub(super) fn next(&mut self, stage: Stage) -> Result<Option<&[u8]>, Refusal> {
        while let Some(&byte) = self.kept.get(self.seen) {
            let place = self.seen;
            self.seen = place.saturating_add(1);
            match (self.within, byte) {
                (Within::Line, b'\n') => return self.line(place, Ends::Feed),
                (Within::Return, b'\n') => {
                    return self.line(place.saturating_sub(1), Ends::ReturnAndFeed);
                }
                (Within::Return, _) => return Err(self.stray("carriage return")),
                (within, byte) => self.within = self.after(within, byte),
            }
        }
        match (stage, self.within) {
            (Stage::More, _) => Ok(None),
            (Stage::Over, Within::Quotes | Within::EscapedInQuotes) => Err(Refusal::new(
                State::Miscopied,
                "unterminated CSV quoted field",
            )),
            (Stage::Over, Within::Return) => Err(self.stray("carriage return")),
            (Stage::Over, Within::Line | Within::Escaped) => {
                let start = mem::replace(&mut self.start, self.kept.len());
                let last = self.kept.get(start..).unwrap_or_default();
                Ok((!last.is_empty()).then_some(last))
            }
        }
    }

    /// What the byte after `byte` is within, which is `within` a line itself
    /// and does not end it.
    const fn after(&self, within: Within, byte: u8) -> Within {
        match (within, self.escape) {
            (Within::Line, _) if byte == b'\r' => Within::Return,
            (Within::Line, Escape::Backslash) if byte == b'\\' => Within::Escaped,
            (Within::Line, Escape::Quotes { quote, .. }) if byte == quote => Within::Quotes,
            // It goes on, if the byte is there twice.
            (Within::Quotes, Escape::Quotes { quote, .. }) if byte == quote => Within::Line,
            (Within::Quotes, Escape::Quotes { escape, .. }) if byte == escape => {
                Within::EscapedInQuotes
            }
            (Within::Line | Within::Escaped | Within::Return, _) => Within::Line,
            (Within::Quotes | Within::EscapedInQuotes, _) => Within::Quotes,
        }
    }

    /// The line up to `end`, after which `ends` came.
    fn line(&mut self, end: usize, ends: Ends) -> Result<Option<&[u8]>, Refusal> {
        let usual = *self.ends.get_or_insert(ends);
        if usual != ends {
            return Err(self.stray(match ends {
                Ends::Feed => "newline",
                Ends::ReturnAndFeed => "carriage return",
            }));
        }
        self.within = Within::Line;
        let start = mem::replace(&mut self.start, self.seen);
        Ok(Some(self.kept.get(start..end).unwrap_or_default()))
    }

    /// Why no `byte` is taken where there is one.
    fn stray(&self, byte: &str) -> Refusal {
        let how = match self.escape {
            Escape::Backslash => "literal",
            Escape::Quotes { .. } => "unquoted",
        };
        Refusal::new(State::Miscopied, format!("{how} {byte} found in data"))
    }
}
