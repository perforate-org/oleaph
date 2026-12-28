//! Queries that SQL reads as if they were tables.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use super::Undeclared;
use crate::catalog::name::Name;

/// A query that is kept by a name. It has no rows of its own: whoever reads it
/// asks the query, and sees by it what they would see without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Virtual {
    query: Box<str>,
    /// What its columns are called, each once.
    columns: Vec<Name>,
    /// The tables and views that the query names, as it names them.
    sources: BTreeMap<Name, Vec<(Name, Regard)>>,
    /// The enumerated types that the query names.
    types: BTreeSet<Name>,
    /// The version of the catalog that it came with.
    since: u64,
}

/// What a query has to do with a column of a table that it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Regard {
    /// It may read it.
    Read,
    /// It does not, but the column was there when the query was written, and it
    /// means what it did then.
    Passed,
}

/// What becomes of a view that is there when one is to have its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Instead {
    /// It stays, and the new one does not come.
    Stays,
    /// The new one takes its place.
    Goes,
}

const READ: u8 = 0;
const PASSED: u8 = 1;

impl Regard {
    const fn tag(self) -> u8 {
        match self {
            Self::Read => READ,
            Self::Passed => PASSED,
        }
    }

    const fn of(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            READ => Ok(Self::Read),
            PASSED => Ok(Self::Passed),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Virtual {
    /// That of `query`, whose columns are called `columns`, each something else.
    pub(crate) fn new(
        query: &str,
        columns: Vec<Name>,
        sources: BTreeMap<Name, Vec<(Name, Regard)>>,
    ) -> Self {
        Self {
            query: query.into(),
            columns,
            sources,
            types: BTreeSet::new(),
            since: 0,
        }
    }

    /// It, whose query names the enumerated types `types`.
    pub(crate) fn typed(self, types: BTreeSet<Name>) -> Self {
        Self { types, ..self }
    }

    /// The enumerated types that the query names.
    pub(crate) fn types(&self) -> impl Iterator<Item = &Name> {
        self.types.iter()
    }

    /// The query, as it was written.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// What its columns are called.
    #[must_use]
    pub fn columns(&self) -> &[Name] {
        &self.columns
    }

    /// The version of the catalog that it came with: no other has it.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.since
    }

    /// What the query names, as it does, and what it knows of the columns of
    /// each.
    pub fn sources(&self) -> impl Iterator<Item = (&Name, &[(Name, Regard)])> {
        let sources = self.sources.iter();
        sources.map(|(name, columns)| (name, columns.as_slice()))
    }

    /// Whether the query may read `column` of the table called `table`, or that
    /// table at all.
    pub(crate) fn reads(&self, table: &Name, column: Option<&Name>) -> bool {
        let mut named = self.sources.iter().filter(|(name, _)| name.is_same(table));
        named.any(|(_, columns)| {
            column.is_none_or(|column| columns.contains(&(column.clone(), Regard::Read)))
        })
    }
}

/// The views of a space, by name. No two names differ in case alone, and none
/// reads itself, also not by way of others.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Virtuals(BTreeMap<Name, Virtual>);

impl Virtuals {
    /// Each with its name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Name, &Virtual)> {
        self.0.iter()
    }

    /// The one that is called `name`, whatever the case of its ASCII letters.
    pub(crate) fn get(&self, name: &Name) -> Option<(&Name, &Virtual)> {
        let exact = self.0.get_key_value(name);
        exact.or_else(|| self.iter().find(|(other, _)| other.is_same(name)))
    }

    /// The first that reads `column` of what is called `table`, or that at all.
    pub(crate) fn reader(&self, table: &Name, column: Option<&Name>) -> Option<&Name> {
        let mut readers = self.iter().filter(|(_, view)| view.reads(table, column));
        readers.next().map(|(name, _)| name)
    }

    /// The first that names the enumerated type called `name`.
    pub(crate) fn typed_by(&self, name: &Name) -> Option<&Name> {
        let mut views = self.iter();
        let found = views.find(|(_, view)| view.types().any(|of| of.is_same(name)));
        found.map(|(view, _)| view)
    }

    /// Those that a query reads which names `names`, also by way of others.
    pub(crate) fn read_by(&self, names: impl IntoIterator<Item = Name>) -> Self {
        let mut read = Self::default();
        let mut left: Vec<_> = names.into_iter().collect();
        while let Some(name) = left.pop() {
            if let Some((name, view)) = self.get(&name)
                && read.0.insert(name.clone(), view.clone()).is_none()
            {
                left.extend(view.sources.keys().cloned());
            }
        }
        read
    }

    /// These and `view`, called `name`, of the catalog of `version`. One that it
    /// takes the place of leaves its name and its version to it.
    ///
    /// # Errors
    ///
    /// [`Undeclared::ViewExists`] unless that one goes, [`Undeclared::Reshaped`]
    /// when that has other columns, and [`Undeclared::Endless`].
    pub(crate) fn with(
        &self,
        (name, view): (&Name, &Virtual),
        instead: Instead,
        version: u64,
    ) -> Result<Self, Undeclared> {
        let there = self.get(name);
        if let Some((there, _)) = there.filter(|_| instead == Instead::Stays) {
            return Err(Undeclared::ViewExists(there.clone()));
        }
        if there.is_some_and(|(_, before)| !view.columns.starts_with(&before.columns)) {
            return Err(Undeclared::Reshaped(name.clone()));
        }
        let (name, since) = there.map_or((name, version), |(there, before)| (there, before.since));
        let read = self.read_by(view.sources.keys().cloned());
        if view.reads(name, None) || read.get(name).is_some() {
            return Err(Undeclared::Endless(name.clone()));
        }
        let view = Virtual {
            since,
            ..view.clone()
        };
        let mut next = self.clone();
        let _before = next.0.insert(name.clone(), view);
        Ok(next)
    }

    /// These without the one called `name`, and without those that read it, also
    /// by way of others.
    pub(crate) fn without(&self, name: &Name) -> Self {
        let mut next = self.clone();
        let mut left = vec![name.clone()];
        while let Some(gone) = left.pop() {
            let _gone = next.0.remove(&gone);
            let readers = next.iter().filter(|(_, view)| view.reads(&gone, None));
            left.extend(readers.map(|(reader, _)| reader.clone()));
        }
        next
    }

    /// Those of which each reads only what `is_there`, a table and a column of
    /// it, or a view that is left itself, and names only what `is_type`.
    pub(crate) fn only(
        &self,
        is_there: impl Fn(&Name, Option<&Name>) -> bool,
        is_type: impl Fn(&Name) -> bool,
    ) -> Self {
        let mut left = self.clone();
        let is_told = |view: &Virtual| view.types().all(&is_type);
        left.0.retain(|_, view| is_told(view));
        let lost = |among: &Self| {
            let is_left = |source: &Name| among.get(source).is_some();
            let mut lost = among.iter().filter(|(_, view)| {
                let mut sources = view.sources();
                !sources.all(|of| is_left(of.0) || is_whole(of, &is_there))
            });
            lost.next().map(|(name, _)| name.clone())
        };
        // Each time there is one fewer.
        while let Some(name) = lost(&left) {
            let _gone = left.0.remove(&name);
        }
        left
    }

    /// Appends `count u32 | (name | since u64 | query | columns | types |
    /// sources)*`, the names ascending. The columns and the types are `count u32 |
    /// name*`, the sources
    /// `count u32 | (name | count u32 | (name | regard u8)*)*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (name, view) in &self.0 {
            name.encode(out)?;
            out.extend_from_slice(&view.since.to_le_bytes());
            put_bytes(out, view.query.as_bytes())?;
            put_count(out, view.columns.len())?;
            for column in &view.columns {
                column.encode(out)?;
            }
            put_count(out, view.types.len())?;
            view.types().try_for_each(|of| of.encode(out))?;
            put_count(out, view.sources.len())?;
            let mut sources = view.sources();
            sources.try_for_each(|source| put_source(out, source))?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut views = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let name = Name::decode(reader)?;
            if views.get(&name).is_some() {
                return Err(DecodeError::Invalid);
            }
            let _none = views.0.insert(name, view(reader)?);
        }
        Ok(views)
    }
}

/// Whether `is_there` says so of the table `source` and of all that is read of it.
fn is_whole(
    (source, columns): (&Name, &[(Name, Regard)]),
    is_there: impl Fn(&Name, Option<&Name>) -> bool,
) -> bool {
    let mut read = columns.iter().filter(|(_, how)| *how == Regard::Read);
    is_there(source, None) && read.all(|(column, _)| is_there(source, Some(column)))
}

/// Appends `source`, one that a view names, with what it knows of its columns.
fn put_source(
    out: &mut Vec<u8>,
    (source, columns): (&Name, &[(Name, Regard)]),
) -> std::io::Result<()> {
    source.encode(out)?;
    put_count(out, columns.len())?;
    for (column, regard) in columns {
        column.encode(out)?;
        out.push(regard.tag());
    }
    Ok(())
}

/// What [`Virtuals::encode`] appended after the name of a view.
fn view(reader: &mut Reader<'_>) -> Result<Virtual, DecodeError> {
    let since = reader.read()?;
    let query = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    let columns = 0..reader.read::<u32>()?;
    let columns = columns
        .map(|_| Name::decode(reader))
        .collect::<Result<_, _>>()?;
    let types = 0..reader.read::<u32>()?;
    let types = types
        .map(|_| Name::decode(reader))
        .collect::<Result<_, _>>()?;
    let mut sources = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let source = Name::decode(reader)?;
        let known = 0..reader.read::<u32>()?;
        let known = known.map(|_| Ok((Name::decode(reader)?, Regard::of(reader.read()?)?)));
        let _before = sources.insert(source, known.collect::<Result<_, DecodeError>>()?);
    }
    Ok(Virtual {
        query: query.into(),
        columns,
        sources,
        types,
        since,
    })
}

#[cfg(test)]
mod tests;
