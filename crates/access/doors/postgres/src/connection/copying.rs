//! Rows that go from a client to a table, or to a client, by `COPY`: beside
//! the statements, as lines or in binary.

mod binary;
mod csv;
mod lines;
#[cfg(test)]
mod tests;
mod text;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::mem;
use std::time::Duration;

use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::{CopyHeader, CopyLayout, CopyMarks, CopyStatement, CopyWay};
use oleaph_doors::Load;
use oleaph_gql::{Answer, ResultColumn, numbered};
use oleaph_query::{Path, Text, Value};

use self::csv::Csv;
pub(super) use self::lines::Stage;
use self::lines::{Escape, Lines};
use super::block::Company;
use super::prepared::Data;
use super::weight::{Statements, keep};
use crate::frame::Format;
use crate::kind::Kind;
use crate::refusal::{Refusal, State};
use crate::reply::Replies;
use crate::value::{self, Filled};

/// The values of a row as they are written, `None` for NULL.
type Row = Vec<Option<Vec<u8>>>;

/// A line by itself that says that there are no more, as clients sent before
/// there was a message for that.
const END: &[u8] = b"\\.";

/// How many rows are added by one statement, and how many bytes of them make
/// it fewer. All are added together or none, whatever their number.
const MOST_ROWS: usize = if cfg!(test) { 4 } else { 32_768 };
const MOST_BYTES: usize = if cfg!(test) { 1024 } else { 16_777_216 };

/// How many bytes of memory make it fewer, which many short values take.
const MOST_HELD: usize = MOST_BYTES.saturating_mul(4);

/// A `COPY`, once it is known which columns its rows have.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Copying {
    statement: CopyStatement,
    columns: Vec<Column>,
    way: Way,
}

/// What a `COPY` does with its rows.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Way {
    /// It adds them by this statement.
    In(Text),
    /// It sends those of this one.
    Out(Data),
}

/// A column of the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Column {
    name: String,
    /// `None` when it cannot be told before there are values.
    kind: Option<Kind>,
}

impl Copying {
    /// `statement`, whose rows are those that `data` finds, or are for the
    /// same `columns`.
    ///
    /// # Errors
    ///
    /// When there are no columns, or one is there twice.
    pub(super) fn new(
        (statement, data): (CopyStatement, Data),
        columns: impl Iterator<Item = (String, Option<Kind>)>,
        path: &Path,
    ) -> Result<Self, Refusal> {
        let columns: Vec<_> = columns.map(|(name, kind)| Column { name, kind }).collect();
        if columns.is_empty() {
            let said = "COPY query must have a RETURNING clause";
            return Err(Refusal::new(State::Unsupported, said));
        }
        let names: Vec<_> = columns.iter().map(|column| column.name.clone()).collect();
        let mut seen = BTreeSet::new();
        let twice = names.iter().find(|name| !seen.insert(*name));
        if let Some(name) = twice.filter(|_| statement.table().is_some()) {
            let said = format!("column \"{name}\" specified more than once");
            return Err(Refusal::new(State::DuplicateColumn, said));
        }
        let way = match statement.way() {
            CopyWay::Out => Way::Out(data),
            CopyWay::In => {
                let insert = statement.insert(&names).unwrap_or_default();
                Way::In(Text::counted(insert).within(path.clone()))
            }
        };
        Ok(Self {
            statement,
            columns,
            way,
        })
    }

    pub(super) const fn way(&self) -> &Way {
        &self.way
    }

    fn names(&self) -> Vec<String> {
        let names = self.columns.iter().map(|column| column.name.clone());
        names.collect()
    }

    /// How each value is written.
    const fn format(&self) -> Format {
        if matches!(self.statement.layout(), CopyLayout::Binary) {
            Format::Binary
        } else {
            Format::Text
        }
    }

    /// How the rows are written.
    fn layout(&self) -> Result<Layout, Refusal> {
        Layout::of(self.statement.layout(), &self.names())
    }

    /// Sends `replies` the rows of `answer`, to a session that goes by `zone`.
    ///
    /// # Errors
    ///
    /// When a value is none of the type of its column.
    pub(super) async fn send(
        &self,
        answer: &Answer,
        zone: Option<&SessionZone>,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        let layout = self.layout()?;
        let (format, width) = (self.format(), self.columns.len());
        replies.copies_out(format, width);
        // Clients read it with the row after it, as one.
        let mut lead = Vec::new();
        match &layout {
            Layout::Binary => binary::begin(&mut lead),
            lines if lines.header() != CopyHeader::Absent => replies.copied(|out| {
                let names = self
                    .columns
                    .iter()
                    .map(|column| Some(column.name.as_bytes()));
                lines.write(names, width, out);
            }),
            Layout::Text(_) | Layout::Csv(_) => {}
        }
        let kinds = self.columns.iter().enumerate().map(|(place, column)| {
            let values = answer.rows().iter().filter_map(|row| row.get(place));
            column.kind.unwrap_or_else(|| Kind::of_values(values))
        });
        let kinds: Vec<_> = kinds.collect();
        for row in answer.rows() {
            let mut values = Vec::with_capacity(width);
            for (place, kind) in kinds.iter().enumerate() {
                let given = row.get(place).unwrap_or(&Value::Null);
                let scale = answer.columns().get(place).map_or(0, ResultColumn::scale);
                let mut written = Vec::new();
                let filled = value::write(*kind, format, (given, scale), zone, &mut written)?;
                values.push((filled == Filled::Value).then_some(written));
            }
            replies.copied(|out| {
                out.append(&mut lead);
                let values = values.iter().map(Option::as_deref);
                layout.write(values, width, out);
            });
            replies.flow().await;
        }
        if matches!(layout, Layout::Binary) {
            replies.copied(|out| {
                out.append(&mut lead);
                binary::end(out);
            });
        }
        replies.copied_all();
        Ok(())
    }
}

/// How rows are written.
#[derive(Debug)]
enum Layout {
    Text(CopyMarks),
    Csv(Csv),
    Binary,
}

impl Layout {
    /// The one that `said` is, of columns with these `names`.
    fn of(said: &CopyLayout, names: &[String]) -> Result<Self, Refusal> {
        match said {
            CopyLayout::Text(marks) => Ok(Self::Text(marks.clone())),
            CopyLayout::Csv(marks, quotes) => Csv::new(marks.clone(), quotes, names).map(Self::Csv),
            CopyLayout::Binary => Ok(Self::Binary),
            _ => Err(Refusal::new(State::Unsupported, "it is not supported yet")),
        }
    }

    const fn marks(&self) -> Option<&CopyMarks> {
        match self {
            Self::Text(marks) => Some(marks),
            Self::Csv(csv) => Some(csv.marks()),
            Self::Binary => None,
        }
    }

    /// What the first line is.
    fn header(&self) -> CopyHeader {
        self.marks()
            .map_or(CopyHeader::Absent, |marks| marks.header)
    }

    /// How NULL is written.
    fn null(&self) -> &str {
        self.marks().map_or("", |marks| &marks.null)
    }

    /// Appends a row of `values`, `width` of them.
    fn write<'v>(
        &self,
        values: impl Iterator<Item = Option<&'v [u8]>>,
        width: usize,
        out: &mut Vec<u8>,
    ) {
        let delimiter = match self {
            Self::Text(marks) => marks.delimiter,
            Self::Csv(csv) => csv.marks().delimiter,
            Self::Binary => return binary::write(values, width, out),
        };
        for (place, value) in values.enumerate() {
            if place > 0 {
                out.push(delimiter);
            }
            match self {
                Self::Text(marks) => text::write(value, marks, out),
                Self::Csv(csv) => csv.write(value, (place, width), out),
                Self::Binary => {}
            }
        }
        out.push(b'\n');
    }
}

/// `bytes` as a text, as much of them as fits a line.
fn shortened(bytes: &[u8]) -> String {
    const MOST: usize = 100;
    let text = String::from_utf8_lossy(bytes);
    let mut short: String = text.chars().take(MOST).collect();
    if short.len() < text.len() {
        short.push_str("...");
    }
    short
}

/// Whether the column `name` is called `said`.
const fn known_as(name: &str, said: &str) -> bool {
    name.eq_ignore_ascii_case(said)
}

/// Rows that a client sends, as far as they came and were not added yet.
#[derive(Debug)]
pub(super) struct Arriving {
    /// The name of the table that they are for.
    table: String,
    columns: Vec<Column>,
    insert: Text,
    format: Format,
    reader: Reader,
    /// The rows that wait to be added: the values of each column.
    waiting: Vec<Vec<Value>>,
    /// How many there are, and of how many bytes.
    rows: usize,
    bytes: usize,
    /// Counts them, and what came of the next.
    load: Load,
    /// How many were added.
    added: Added,
    company: Company,
    then: Then,
    /// When the client was told to send them.
    since: Duration,
}

/// What a connection does once all rows of a client came.
#[derive(Debug)]
pub(super) enum Then {
    /// The statements that came in one text with this one, after it.
    Statements(Statements),
    /// As the client says next.
    Heed,
}

/// Rows that were added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Added {
    /// None so far, by no statement.
    No,
    /// So many, by one or more.
    Some(usize),
}

/// Whether there are as many rows as one statement adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Batch {
    Full,
    /// There are fewer, and those are all that came.
    Part,
}

impl Arriving {
    /// None yet of those that `copying` adds by `insert`, which came in
    /// `company`, `since` then. They are counted by `load`.
    ///
    /// # Errors
    ///
    /// When it says something of a column that is not one of its.
    pub(super) fn new(
        (copying, insert): (&Copying, &Text),
        (company, then, since): (Company, Then, Duration),
        load: Load,
    ) -> Result<Self, Refusal> {
        let columns = copying.columns.clone();
        Ok(Self {
            table: copying.statement.table().unwrap_or_default().to_owned(),
            reader: Reader::new(copying.layout()?),
            waiting: columns.iter().map(|_| Vec::new()).collect(),
            columns,
            insert: insert.clone(),
            format: copying.format(),
            rows: 0,
            bytes: 0,
            load,
            added: Added::No,
            company,
            then,
            since,
        })
    }

    /// When the client was told to send them.
    pub(super) const fn since(&self) -> Duration {
        self.since
    }

    /// Whether other statements may have come in one text with it.
    pub(super) const fn is_of_a_text(&self) -> bool {
        matches!(self.then, Then::Statements(_))
    }

    /// Tells `replies` that the client is to send them.
    pub(super) fn begin(&self, replies: &mut Replies) {
        replies.copies_in(self.format, self.columns.len());
    }

    /// `bytes` of them came.
    ///
    /// # Errors
    ///
    /// When there is no room for them.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        self.reader.push(bytes);
        self.weigh()
    }

    /// Counts what is here.
    fn weigh(&mut self) -> Result<(), Refusal> {
        let held = self.held().saturating_add(self.reader.held());
        keep(&mut self.load, held, "the rows")
    }

    /// How many bytes the rows take in memory that wait to be added.
    const fn held(&self) -> usize {
        let values = self.rows.saturating_mul(self.columns.len());
        let values = values.saturating_mul(size_of::<Value>());
        self.bytes.saturating_add(values)
    }

    /// Reads those that came, as many as are to be added at once. The clocks
    /// of the client are set to `zone`.
    ///
    /// # Errors
    ///
    /// When one is no row of these columns.
    pub(super) fn read(
        &mut self,
        stage: Stage,
        zone: Option<&SessionZone>,
    ) -> Result<Batch, Refusal> {
        loop {
            let names = &self.columns;
            let next = self.reader.next(stage, names);
            let Some(row) = next.map_err(|why| why.at(self.place(None)))? else {
                self.weigh()?;
                return Ok(Batch::Part);
            };
            let done = self.row(&row, zone);
            done.map_err(|(value, why)| why.at(self.place(value)))?;
            // Each batch has a row, so that whoever goes on comes to an end.
            let is_long = self.bytes >= MOST_BYTES || self.held() >= MOST_HELD;
            if self.rows >= MOST_ROWS || is_long {
                self.weigh()?;
                return Ok(Batch::Full);
            }
        }
    }

    /// Where the last row that was read is, and which `value` of it.
    fn place(&self, value: Option<String>) -> String {
        let (table, line) = (&self.table, self.reader.count());
        format!("COPY {table}, line {line}{}", value.unwrap_or_default())
    }

    /// Has `row` wait to be added, or says why it does not and because of
    /// which value, if it is one's.
    fn row(
        &mut self,
        row: &Row,
        zone: Option<&SessionZone>,
    ) -> Result<(), (Option<String>, Refusal)> {
        let wrong = |said: String| (None, Refusal::new(State::Miscopied, said));
        let (width, wanted) = (row.len(), self.columns.len());
        if matches!(self.reader, Reader::Binary { .. }) && width != wanted {
            let said = format!("row field count is {width}, expected {wanted}");
            return Err(wrong(said));
        }
        if width > wanted {
            return Err(wrong("extra data after last expected column".to_owned()));
        }
        for ((given, column), waiting) in row.iter().zip(&self.columns).zip(&mut self.waiting) {
            let kind = column.kind.unwrap_or(Kind::TEXT);
            let value = given.as_ref().map_or(Ok(Value::Null), |bytes| {
                self.bytes = self.bytes.saturating_add(bytes.len());
                value::read((kind, Some(kind)), self.format, bytes, zone)
            });
            waiting.push(value.map_err(|why| {
                let given = given.as_ref().filter(|_| self.format == Format::Text);
                let spelt = given.map(|bytes| format!(": \"{}\"", shortened(bytes)));
                let place = format!(", column {}{}", column.name, spelt.unwrap_or_default());
                (Some(place), why)
            })?);
        }
        // A value that is there and is wrong is told of first.
        if let Some(column) = self.columns.get(width) {
            let said = format!("missing data for column \"{}\"", column.name);
            return Err(wrong(said));
        }
        self.rows = self.rows.saturating_add(1);
        Ok(())
    }

    /// The statement that adds those that wait, its parameters and the
    /// company that it is in; `None` when there are none.
    pub(super) fn add(&mut self, batch: Batch) -> Option<(Text, BTreeMap<String, Value>, Company)> {
        if self.rows == 0 {
            return None;
        }
        (self.rows, self.bytes) = (0, 0);
        let columns = self.waiting.iter_mut().map(mem::take);
        let parameters = numbered(columns.map(Value::List));
        let company = match (self.added, batch) {
            (Added::No, Batch::Part) => self.company,
            (Added::Some(_), _) | (_, Batch::Full) => Company::Others,
        };
        Some((self.insert.clone(), parameters, company))
    }

    /// So many more were added.
    pub(super) const fn count(&mut self, more: usize) {
        self.added = Added::Some(match self.added {
            Added::No => more,
            Added::Some(count) => count.saturating_add(more),
        });
    }

    /// All were added: how many, in which company it came, and what comes
    /// then.
    pub(super) fn end(self) -> (usize, Company, Then) {
        let count = match self.added {
            Added::No => 0,
            Added::Some(count) => count,
        };
        (count, self.company, self.then)
    }
}

/// What makes rows of what a client sends.
#[derive(Debug)]
enum Reader {
    Lines(Box<Read>),
    Binary { rows: binary::Rows, count: usize },
}

/// Lines, as far as they were read.
#[derive(Debug)]
struct Read {
    lines: Lines,
    layout: Layout,
    /// How many there were.
    count: usize,
    /// Rows that were read and not given yet.
    next: VecDeque<Row>,
    /// How many times [`END`] came since, which is a row all the same if
    /// another one follows and the values are quoted that need to be.
    ends: usize,
}

impl Reader {
    fn new(layout: Layout) -> Self {
        let escape = match &layout {
            Layout::Binary => {
                return Self::Binary {
                    rows: binary::Rows::default(),
                    count: 0,
                };
            }
            Layout::Text(_) => Escape::Backslash,
            Layout::Csv(csv) => csv.escape(),
        };
        Self::Lines(Box::new(Read {
            lines: Lines::new(escape),
            layout,
            count: 0,
            next: VecDeque::new(),
            ends: 0,
        }))
    }

    /// `bytes` came.
    fn push(&mut self, bytes: &[u8]) {
        match self {
            Self::Lines(read) => read.lines.push(bytes),
            Self::Binary { rows, .. } => rows.push(bytes),
        }
    }

    /// The next row of `columns`; `None` when it did not come yet, or there
    /// is none.
    fn next(&mut self, stage: Stage, columns: &[Column]) -> Result<Option<Row>, Refusal> {
        match self {
            Self::Lines(read) => read.next(stage, columns),
            Self::Binary { rows, count } => {
                let row = rows.next(stage);
                let is_one = !matches!(row, Ok(None));
                *count = count.saturating_add(usize::from(is_one));
                row
            }
        }
    }

    /// How many bytes it holds of what did not become rows.
    fn held(&self) -> usize {
        match self {
            Self::Lines(read) => read.lines.held(),
            Self::Binary { rows, .. } => rows.held(),
        }
    }

    /// How many lines or rows it began to read.
    const fn count(&self) -> usize {
        match self {
            Self::Lines(read) => read.count,
            Self::Binary { count, .. } => *count,
        }
    }
}

impl Read {
    fn next(&mut self, stage: Stage, columns: &[Column]) -> Result<Option<Row>, Refusal> {
        loop {
            if let Some(row) = self.next.pop_front() {
                return Ok(Some(row));
            }
            let before = self.count;
            let is_first = before == 0;
            self.count = before.saturating_add(1);
            let Some(line) = self.lines.next(stage)? else {
                self.count = before;
                return Ok(None);
            };
            let is_end = line == END;
            // One that is in quotes ends no line of the text.
            let lines = line.split(|byte| *byte == b'\n').count();
            self.count = before.saturating_add(lines);
            let row = match &self.layout {
                // Whatever comes after it is no row.
                Layout::Text(_) if is_end || self.ends > 0 => {
                    self.ends = 1;
                    continue;
                }
                Layout::Text(marks) => text::read(line, marks)?,
                Layout::Csv(csv) => csv.read(line),
                Layout::Binary => return Ok(None),
            };
            let header = self.layout.header();
            if is_first && header == CopyHeader::Matching {
                matches_header(&row, columns, self.layout.null())?;
            } else if is_first && header == CopyHeader::Present {
                // It is no row.
            } else if is_end {
                self.ends = self.ends.saturating_add(1);
            } else {
                let end = || vec![Some(END.to_vec())];
                let ends = mem::take(&mut self.ends);
                self.next.extend((0..ends).map(|_| end()));
                self.next.push_back(row);
            }
        }
    }
}

/// Nothing, if `row` has the names of `columns` in their order. NULL is
/// written as `null`.
fn matches_header(row: &Row, columns: &[Column], null: &str) -> Result<(), Refusal> {
    let wrong = |said: String| Err(Refusal::new(State::Miscopied, said));
    if row.len() != columns.len() {
        return wrong(format!(
            "wrong number of fields in header line: got {}, expected {}",
            row.len(),
            columns.len()
        ));
    }
    for (place, (given, column)) in row.iter().zip(columns).enumerate() {
        let given = given.as_ref().map(|name| String::from_utf8_lossy(name));
        if given.as_deref() != Some(&column.name) {
            let given = given.map_or_else(
                || format!("null value (\"{null}\")"),
                |name| format!("\"{name}\""),
            );
            return wrong(format!(
                "column name mismatch in header line field {}: got {given}, expected \"{}\"",
                place.saturating_add(1),
                column.name
            ));
        }
    }
    Ok(())
}
