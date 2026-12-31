//! Rows in binary: a header, then of each row how many values it has, and
//! of each value how many bytes.

use super::Row;
use super::lines::Stage;
use crate::refusal::{Refusal, State};

/// What all rows in binary begin with.
const SIGNATURE: [u8; 11] = *b"PGCOPY\n\xFF\r\n\0";

/// The bits of the header's flags that a reader has to know. There is one:
/// each row has a number before its values, which no server has kept long.
const CRITICAL: i32 = !0xFFFF;

/// How many values a row has that is none, but the end of all.
const OVER: i16 = -1;

/// Rows, as far as they came.
#[derive(Debug, Default)]
pub(super) struct Rows {
    kept: Vec<u8>,
    /// Where what was not read yet starts.
    start: usize,
    at: At,
}

/// What comes next.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum At {
    #[default]
    Header,
    Row,
    /// Nothing.
    End,
}

impl Rows {
    /// `bytes` came.
    pub(super) fn push(&mut self, bytes: &[u8]) {
        drop(self.kept.drain(..self.start.min(self.kept.len())));
        self.start = 0;
        self.kept.extend_from_slice(bytes);
    }

    /// How many bytes it holds.
    pub(super) const fn held(&self) -> usize {
        self.kept.len()
    }

    /// The next row; `None` when it did not come yet, or there is none.
    ///
    /// # Errors
    ///
    /// When what came is none, or there has to be more.
    pub(super) fn next(&mut self, stage: Stage) -> Result<Option<Row>, Refusal> {
        loop {
            let rest = self.kept.get(self.start..).unwrap_or_default();
            let mut bytes = Bytes(rest);
            let read = match self.at {
                At::Header => bytes.header()?,
                // The end of all may go without saying.
                At::Row | At::End if rest.is_empty() => return Ok(None),
                At::Row => bytes.row()?,
                At::End => return Err(wrong("received copy data after EOF marker")),
            };
            let taken = rest.len().saturating_sub(bytes.0.len());
            let row = match (read, stage) {
                (Read::Part, Stage::More) => return Ok(None),
                (Read::Part, Stage::Over) => return Err(wrong("unexpected EOF in COPY data")),
                (Read::Header, _) => None,
                (Read::Row(row), _) => Some(row),
                (Read::End, _) => {
                    self.at = At::End;
                    self.start = self.start.saturating_add(taken);
                    continue;
                }
            };
            self.at = At::Row;
            self.start = self.start.saturating_add(taken);
            if row.is_some() {
                return Ok(row);
            }
        }
    }
}

/// What was read.
enum Read {
    /// A part of something, whose rest did not come yet.
    Part,
    Header,
    Row(Row),
    /// That there are no more rows.
    End,
}

/// What is left to read. A part of it that did not come yet is `None`.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn header(&mut self) -> Result<Read, Refusal> {
        let Some((signature, rest)) = self.0.split_first_chunk() else {
            return Ok(Read::Part);
        };
        if *signature != SIGNATURE {
            return Err(wrong("COPY file signature not recognized"));
        }
        self.0 = rest;
        let (Some(flags), Some(more)) = (self.long(), self.long()) else {
            return Ok(Read::Part);
        };
        if flags & CRITICAL != 0 {
            return Err(wrong("unrecognized critical flags in COPY file header"));
        }
        let more = usize::try_from(more);
        let more = more.map_err(|_| wrong("invalid COPY file header (wrong length)"))?;
        Ok(self.take(more).map_or(Read::Part, |_| Read::Header))
    }

    /// The next row, or that there are no more.
    fn row(&mut self) -> Result<Read, Refusal> {
        let Some((count, rest)) = self.0.split_first_chunk() else {
            return Ok(Read::Part);
        };
        self.0 = rest;
        let count = i16::from_be_bytes(*count);
        if count == OVER {
            return Ok(Read::End);
        }
        // Nothing is copied before all of it is there.
        let mut row = Vec::new();
        for _ in 0..count {
            let Some(length) = self.long() else {
                return Ok(Read::Part);
            };
            if length == -1 {
                row.push(None);
                continue;
            }
            let length = usize::try_from(length).map_err(|_| wrong("invalid field size"))?;
            let Some(value) = self.take(length) else {
                return Ok(Read::Part);
            };
            row.push(Some(value));
        }
        let row = row.into_iter().map(|value| value.map(<[u8]>::to_vec));
        Ok(Read::Row(row.collect()))
    }

    fn long(&mut self) -> Option<i32> {
        let (number, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(i32::from_be_bytes(*number))
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }
}

/// Appends what comes before all rows.
pub(super) fn begin(out: &mut Vec<u8>) {
    out.extend_from_slice(&SIGNATURE);
    out.extend_from_slice(&[0; 8]);
}

/// Appends a row of `values`, `width` of them.
pub(super) fn write<'v>(
    values: impl Iterator<Item = Option<&'v [u8]>>,
    width: usize,
    out: &mut Vec<u8>,
) {
    let width = i16::try_from(width).unwrap_or(i16::MAX);
    out.extend_from_slice(&width.to_be_bytes());
    for value in values {
        let length = value.map_or(Ok(-1), |value| i32::try_from(value.len()));
        out.extend_from_slice(&length.unwrap_or(i32::MAX).to_be_bytes());
        out.extend_from_slice(value.unwrap_or_default());
    }
}

/// Appends what comes after them.
pub(super) fn end(out: &mut Vec<u8>) {
    out.extend_from_slice(&OVER.to_be_bytes());
}

fn wrong(said: &str) -> Refusal {
    Refusal::new(State::Miscopied, said)
}

#[cfg(test)]
mod tests {
    use super::Rows;

    #[test]
    fn what_was_not_read_is_held() {
        let mut rows = Rows::default();
        rows.push(b"PGC");
        rows.push(b"OPY");
        assert_eq!(rows.held(), 6);
    }
}
