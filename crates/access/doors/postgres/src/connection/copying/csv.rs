//! Rows as lines of values between delimiters, those in quotes that would
//! be read otherwise.

use std::collections::BTreeSet;

use leaph_sql::{CopyColumns, CopyMarks, CopyQuotes};

use super::lines::Escape;
use super::{Row, known_as};
use crate::refusal::{Refusal, State};

/// How the rows of some columns are written.
#[derive(Debug)]
pub(super) struct Csv {
    marks: CopyMarks,
    quote: u8,
    escape: u8,
    /// The places of the columns that [`CopyQuotes`] has something to say of.
    always: BTreeSet<usize>,
    never_null: BTreeSet<usize>,
    null_too: BTreeSet<usize>,
}

/// Whether a value came in quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quoted {
    Yes,
    No,
}

/// One value of a line.
struct Field<'a> {
    value: Vec<u8>,
    quoted: Quoted,
    /// What comes after the delimiter that ends it, if one does.
    rest: Option<&'a [u8]>,
}

impl Csv {
    /// That of `names`, as `marks` and `quotes` say.
    ///
    /// # Errors
    ///
    /// When they say something of a column that is not one of them.
    pub(super) fn new(
        marks: CopyMarks,
        quotes: &CopyQuotes,
        names: &[String],
    ) -> Result<Self, Refusal> {
        Ok(Self {
            marks,
            quote: quotes.quote,
            escape: quotes.escape,
            always: places(&quotes.always, names)?,
            never_null: places(&quotes.never_null, names)?,
            null_too: places(&quotes.null_too, names)?,
        })
    }

    pub(super) const fn marks(&self) -> &CopyMarks {
        &self.marks
    }

    /// What takes away the meaning of the end of a line.
    pub(super) const fn escape(&self) -> Escape {
        Escape::Quotes {
            quote: self.quote,
            escape: self.escape,
        }
    }

    /// The row that `line` is.
    pub(super) fn read(&self, line: &[u8]) -> Row {
        let mut row = Row::new();
        let mut rest = Some(line);
        while let Some(left) = rest {
            let field = self.next(left);
            let (value, quoted) = (field.value, field.quoted);
            rest = field.rest;
            let is_like_null = value == self.marks.null.as_bytes();
            let is_null = is_like_null
                && match quoted {
                    Quoted::Yes => self.null_too.contains(&row.len()),
                    Quoted::No => !self.never_null.contains(&row.len()),
                };
            row.push((!is_null).then_some(value));
        }
        row
    }

    /// The value at the start of `line`, and what comes after the delimiter
    /// that ends it, if one does. A part of it may be in quotes.
    fn next<'a>(&self, line: &'a [u8]) -> Field<'a> {
        let (mut value, mut quoted) = (Vec::new(), Quoted::No);
        let mut rest = line;
        while let Some((&byte, after)) = rest.split_first() {
            rest = after;
            if byte == self.marks.delimiter {
                let rest = Some(rest);
                return Field {
                    value,
                    quoted,
                    rest,
                };
            }
            if byte == self.quote {
                quoted = Quoted::Yes;
                rest = self.unquoted(rest, &mut value);
            } else {
                value.push(byte);
            }
        }
        Field {
            value,
            quoted,
            rest: None,
        }
    }

    /// Appends what is `written` up to the quote that ends it, and returns
    /// what comes after that.
    fn unquoted<'a>(&self, written: &'a [u8], value: &mut Vec<u8>) -> &'a [u8] {
        let mut rest = written;
        while let Some((&byte, after)) = rest.split_first() {
            rest = after;
            let next = rest.first().filter(|_| byte == self.escape);
            if let Some(&next) = next.filter(|next| [self.quote, self.escape].contains(next)) {
                value.push(next);
                rest = rest.get(1..).unwrap_or_default();
            } else if byte == self.quote {
                break;
            } else {
                value.push(byte);
            }
        }
        rest
    }

    /// Appends `value`, which is that of the column at `place` of `width`,
    /// or that it is NULL.
    pub(super) fn write(
        &self,
        value: Option<&[u8]>,
        (place, width): (usize, usize),
        out: &mut Vec<u8>,
    ) {
        let null = self.marks.null.as_bytes();
        let Some(value) = value else {
            out.extend_from_slice(null);
            return;
        };
        let special = [self.marks.delimiter, self.quote, b'\n', b'\r'];
        let is_quoted = self.always.contains(&place)
            || value == null
            // Older clients take it for the end of all.
            || (width == 1 && value == super::END)
            || value.iter().any(|byte| special.contains(byte));
        if !is_quoted {
            out.extend_from_slice(value);
            return;
        }
        out.push(self.quote);
        for &byte in value {
            if byte == self.quote || byte == self.escape {
                out.push(self.escape);
            }
            out.push(byte);
        }
        out.push(self.quote);
    }
}

/// The places of `columns` among `names`.
fn places(columns: &CopyColumns, names: &[String]) -> Result<BTreeSet<usize>, Refusal> {
    let CopyColumns::These(columns) = columns else {
        let is_all = *columns == CopyColumns::All;
        return Ok((0..names.len()).filter(|_| is_all).collect());
    };
    let place = |column: &String| {
        let place = names.iter().position(|name| known_as(name, column));
        place.ok_or_else(|| {
            let said = format!("column \"{column}\" not referenced by COPY");
            Refusal::new(State::BadPosition, said)
        })
    };
    columns.iter().map(place).collect()
}
