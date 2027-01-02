//! What is made of the rows of a table before they are written, and done once they are.
//!
//! A trigger calls a function of steps, as SQL has it. What that comes to goes by what the
//! function and the columns are when a row is written: so the table keeps what was declared,
//! and whoever writes makes the rest of it. Before, it is one expression of what the row was and
//! is to be ([`super::reactions`]); afterwards, statements of their own.

use std::fmt::Write as _;
use std::io;

use leaph_sql::schema::{Level, Timing, TriggerEvent, Version, recalled};
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_data::PropertyId;

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::source::text;
use crate::catalog::table::view::Instead;
use crate::catalog::table::{Rows, Table, Undeclared, choice};

/// The events, in the order in which `PostgreSQL` says them.
const EVENTS: [TriggerEvent; 3] = [
    TriggerEvent::Insert,
    TriggerEvent::Delete,
    TriggerEvent::Update,
];

/// Which rows a trigger is for, of those that its events are done to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct When {
    /// The condition in SQL, as it was declared.
    written: Box<str>,
    /// The columns that it reads.
    reads: Vec<PropertyId>,
}

impl When {
    /// Those that meet what is `written`, which `reads` these columns.
    pub(crate) const fn new(written: Box<str>, reads: Vec<PropertyId>) -> Self {
        Self { written, reads }
    }

    /// The condition in SQL, as it was declared.
    pub(crate) const fn written(&self) -> &str {
        &self.written
    }
}

/// When a trigger calls its function, and for what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Calls {
    timing: Timing,
    level: Level,
    /// What the function calls the tables of all the rows as they were and as they are.
    tables: [Option<Box<str>>; 2],
}

impl Calls {
    /// What declares them, but for the events, in the two places that SQL has for it.
    fn written(&self, quoted: impl Fn(&str) -> String) -> [String; 2] {
        let versions = Version::ALL.iter().zip(&self.tables);
        let named = versions.filter_map(|(version, name)| {
            let version = version.name().to_ascii_uppercase();
            Some(format!(" {version} TABLE AS {}", quoted(name.as_deref()?)))
        });
        let named: String = named.collect();
        let named = if named.is_empty() {
            named
        } else {
            format!(" REFERENCING{named}")
        };
        let level = format!("{named} FOR EACH {}", self.level.name());
        [self.timing.name().to_owned(), level]
    }

    /// Appends `timing u8 | level u8 | (is_named u8 name?)*`, the latter of both tables.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(u8::from(self.timing == Timing::After));
        out.push(u8::from(self.level == Level::Statement));
        self.tables.iter().try_for_each(|name| {
            out.push(u8::from(name.is_some()));
            let name = name.iter();
            let mut name = name.map(|name| name.as_bytes());
            name.try_for_each(|name| put_bytes(out, name))
        })
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let timing = choice(reader, [Timing::Before, Timing::After])?;
        let level = choice(reader, [Level::Row, Level::Statement])?;
        let mut name = || {
            let is_named = choice(reader, [false, true])?;
            is_named.then(|| Ok(text(reader)?.into())).transpose()
        };
        Ok(Self {
            timing,
            level,
            tables: [name()?, name()?],
        })
    }
}

/// A call of a function for each row that something is done to, or for all of them, before that
/// is done or afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    name: Name,
    calls: Calls,
    /// What is done to the rows, in the order of [`EVENTS`].
    events: Vec<TriggerEvent>,
    /// The columns of which an update is to say something, or any if these are none.
    of: Vec<PropertyId>,
    when: Option<When>,
    function: Name,
    arguments: Vec<Box<str>>,
}

impl Trigger {
    /// The one called `name` that calls `function` before each row is written that one of
    /// `events` is done to, or an update of the columns `of` alone, if there are any.
    pub(crate) fn new(
        name: Name,
        (events, of): (&[TriggerEvent], Vec<PropertyId>),
        function: Name,
    ) -> Self {
        let events = EVENTS.into_iter().filter(|event| events.contains(event));
        Self {
            name,
            calls: Calls {
                timing: Timing::Before,
                level: Level::Row,
                tables: [None, None],
            },
            events: events.collect(),
            of,
            when: None,
            function,
            arguments: Vec::new(),
        }
    }

    /// It, called as `timing` and `level` say, whose function calls the `tables` of all the rows
    /// as they were and as they are so, if it has a name for them.
    pub(crate) fn called(
        self,
        (timing, level): (Timing, Level),
        tables: [Option<&str>; 2],
    ) -> Self {
        let tables = tables.map(|name| name.map(Into::into));
        let calls = Calls {
            timing,
            level,
            tables,
        };
        Self { calls, ..self }
    }

    /// It, for the rows alone that meet `when`, if there is such a condition.
    pub(crate) fn meeting(self, when: Option<When>) -> Self {
        Self { when, ..self }
    }

    /// It, whose function is told `arguments`.
    pub(crate) fn telling(self, arguments: impl IntoIterator<Item = Box<str>>) -> Self {
        let arguments = arguments.into_iter().collect();
        Self { arguments, ..self }
    }

    /// What it is called: no other of its table is.
    #[must_use]
    pub fn name(&self) -> Name {
        self.name.clone()
    }

    /// When it calls its function.
    #[must_use]
    pub const fn timing(&self) -> Timing {
        self.calls.timing
    }

    /// What it calls its function for.
    #[must_use]
    pub const fn level(&self) -> Level {
        self.calls.level
    }

    /// What its function calls the table of all the rows that are this `version`, if anything.
    #[must_use]
    pub fn table_of(&self, version: Version) -> Option<&str> {
        let [old, new] = &self.calls.tables;
        match version {
            Version::Old => old.as_deref(),
            Version::New => new.as_deref(),
        }
    }

    /// What is done to the rows that it is for.
    pub fn events(&self) -> impl Iterator<Item = TriggerEvent> {
        self.events.iter().copied()
    }

    /// The columns of which an update is to say something, or any if these are none.
    pub fn of(&self) -> impl Iterator<Item = PropertyId> {
        self.of.iter().copied()
    }

    /// The condition of the rows that it is for, in SQL.
    #[must_use]
    pub fn when(&self) -> Option<&str> {
        self.when.as_ref().map(When::written)
    }

    /// The function that it calls.
    #[must_use]
    pub fn function(&self) -> Name {
        self.function.clone()
    }

    /// What that is told.
    pub fn arguments(&self) -> impl Iterator<Item = &str> {
        self.arguments.iter().map(AsRef::as_ref)
    }

    /// The columns that it names, whatever its function does.
    fn reads(&self) -> impl Iterator<Item = PropertyId> {
        let when = self.when.iter().flat_map(|when| &when.reads);
        self.of.iter().chain(when).copied()
    }

    /// Whether it names the column for `property`.
    pub(in crate::catalog::table) fn has(&self, property: PropertyId) -> bool {
        self.reads().any(|read| read == property)
    }

    /// Whether `is_so` of each column that it names.
    pub(in crate::catalog::table) fn names_only(&self, is_so: impl Fn(PropertyId) -> bool) -> bool {
        self.reads().all(is_so)
    }

    /// It, where the column for the first of two properties is that for the second, and has
    /// the second of `names` for the first.
    fn moved(
        &self,
        [from, to]: [PropertyId; 2],
        names: [&Name; 2],
    ) -> Result<Self, leaph_sql::SqlError> {
        let mut moved = self.clone();
        let all = moved.of.iter_mut();
        let conditions = moved.when.iter_mut();
        for read in all.chain(conditions.flat_map(|when| &mut when.reads)) {
            if *read == from {
                *read = to;
            }
        }
        if let Some(when) = &mut moved.when {
            when.written = recalled(&when.written, names.map(Name::as_str))?.into();
        }
        Ok(moved)
    }

    /// What declares it, for the table that SQL has as `table`, where `quoted` says how that
    /// has a name, `spelt` one with its schema, and `column` what a column is called.
    pub(crate) fn statement(
        &self,
        table: &str,
        (quoted, spelt): (impl Fn(&str) -> String, impl Fn(&Name) -> String),
        column: impl Fn(PropertyId) -> Name,
    ) -> String {
        let events = self.events.iter().map(|event| {
            let columns = self.of.iter().map(|of| quoted(column(*of).as_str()));
            let columns: Vec<_> = columns.collect();
            if *event == TriggerEvent::Update && !columns.is_empty() {
                format!("UPDATE OF {}", columns.join(", "))
            } else {
                event.name().to_owned()
            }
        });
        let events = events.collect::<Vec<_>>().join(" OR ");
        let name = quoted(self.name.as_str());
        let [timing, level] = self.calls.written(&quoted);
        let mut statement = format!("CREATE TRIGGER {name} {timing} {events} ON {table}{level}");
        if let Some(when) = self.when() {
            let _always = write!(statement, " WHEN ({when})");
        }
        let arguments = self.arguments();
        let arguments = arguments.map(|told| format!("'{}'", told.replace('\'', "''")));
        let arguments = arguments.collect::<Vec<_>>().join(", ");
        let function = spelt(&self.function);
        let _always = write!(statement, " EXECUTE FUNCTION {function}({arguments})");
        statement
    }

    /// Appends `name | calls | events | of | is_when u8 (written | reads)? | function |
    /// arguments`, where each event is a bit and each of several begins with their count.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.name.encode(out)?;
        self.calls.encode(out)?;
        put_count(out, self.events.len())?;
        for event in &self.events {
            out.push(match event {
                TriggerEvent::Insert => 0,
                TriggerEvent::Delete => 1,
                TriggerEvent::Update => 2,
            });
        }
        put_columns(out, &self.of)?;
        out.push(u8::from(self.when.is_some()));
        if let Some(when) = &self.when {
            put_bytes(out, when.written.as_bytes())?;
            put_columns(out, &when.reads)?;
        }
        self.function.encode(out)?;
        put_count(out, self.arguments.len())?;
        let mut arguments = self.arguments();
        arguments.try_for_each(|told| put_bytes(out, told.as_bytes()))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let calls = Calls::decode(reader)?;
        let events = (0..reader.read::<u32>()?).map(|_| choice(reader, EVENTS));
        let events = events.collect::<Result<_, _>>()?;
        let of = columns(reader)?;
        let when = choice(reader, [false, true])?;
        let when = when.then(|| Ok(When::new(text(reader)?.into(), columns(reader)?)));
        let when = when.transpose()?;
        let function = Name::decode(reader)?;
        let arguments = (0..reader.read::<u32>()?).map(|_| Ok(text(reader)?.into()));
        Ok(Self {
            arguments: arguments.collect::<Result<_, DecodeError>>()?,
            name,
            calls,
            events,
            of,
            when,
            function,
        })
    }
}

/// Appends `count u32 | (property u16)*`.
fn put_columns(out: &mut Vec<u8>, columns: &[PropertyId]) -> io::Result<()> {
    put_count(out, columns.len())?;
    for column in columns {
        out.extend_from_slice(&column.get().to_le_bytes());
    }
    Ok(())
}

/// Takes what [`put_columns`] appended off the front of `reader`.
fn columns(reader: &mut Reader<'_>) -> Result<Vec<PropertyId>, DecodeError> {
    let columns = (0..reader.read::<u32>()?).map(|_| Ok(PropertyId::new(reader.read()?)));
    columns.collect()
}

/// The next catalog after `held`, where the table of `rows` has `trigger`, also in the place of
/// one of its name if that goes `instead`.
///
/// # Errors
///
/// [`Undeclared::Missing`] and [`Undeclared::Busy`] as for what else is done to the table, and
/// [`Undeclared::TriggerExists`].
pub fn triggered(
    held: &Catalog,
    (rows, trigger): (Rows, &Trigger),
    instead: Instead,
) -> Result<Catalog, Undeclared> {
    of_table(held, rows, |triggers| {
        let there = triggers.iter().position(|one| one.name == trigger.name);
        let mut next = triggers.to_vec();
        match (there.and_then(|there| next.get_mut(there)), instead) {
            (Some(there), Instead::Goes) => *there = trigger.clone(),
            (Some(_), Instead::Stays) => {
                let (name, table) = (trigger.name.clone(), held.called(rows));
                return Err(Undeclared::TriggerExists(name, table));
            }
            (None, _) => next.push(trigger.clone()),
        }
        // That is the order in which they see a row.
        next.sort_by(|one, other| one.name.as_str().cmp(other.name.as_str()));
        Ok(next)
    })
}

/// The next catalog after `held`, where the table of `rows` has no trigger called `name`.
///
/// # Errors
///
/// As [`triggered`], and [`Undeclared::NoTrigger`].
pub fn untriggered(held: &Catalog, rows: Rows, name: &Name) -> Result<Catalog, Undeclared> {
    of_table(held, rows, |triggers| {
        let (gone, left): (Vec<_>, Vec<_>) =
            triggers.iter().cloned().partition(|one| one.name == *name);
        if gone.is_empty() {
            return Err(Undeclared::NoTrigger(name.clone(), held.called(rows)));
        }
        Ok(left)
    })
}

/// The next catalog after `held`, where the table of `rows` has the triggers that `change` makes
/// of its own. Whoever writes by an older one hears of it.
fn of_table(
    held: &Catalog,
    rows: Rows,
    change: impl FnOnce(&[Trigger]) -> Result<Vec<Trigger>, Undeclared>,
) -> Result<Catalog, Undeclared> {
    let name = held.called(rows);
    held.retyped(|tables| {
        let mut table = tables.settled_one(rows, &name)?.clone();
        table.triggers = change(&table.triggers)?;
        Ok(tables.having(rows, table))
    })
}

/// Has the triggers of `table` name the second of two columns for the first, which has the
/// second of `names` for the first.
///
/// # Errors
///
/// [`Undeclared::Firing`] when the condition of one does not read as one any more.
pub(in crate::catalog::table) fn moved(
    table: &mut Table,
    both: [PropertyId; 2],
    (names, called): ([&Name; 2], &Name),
) -> Result<(), Undeclared> {
    for trigger in &mut table.triggers {
        if trigger.has(both[0]) {
            let moved = trigger.moved(both, names);
            let lost = |_| Undeclared::Firing(trigger.name.clone(), called.clone());
            *trigger = moved.map_err(lost)?;
        }
    }
    Ok(())
}

/// The first trigger of `catalog` that calls `function`, with the rows that it is for.
pub(crate) fn calling<'c>(catalog: &'c Catalog, function: &Name) -> Option<(Rows, &'c Trigger)> {
    catalog.each_table().find_map(|(rows, table)| {
        let mut all = table.triggers().iter();
        Some((rows, all.find(|one| one.function == *function)?))
    })
}
