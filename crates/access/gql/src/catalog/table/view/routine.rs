//! Functions that are queries.
//!
//! Nothing calls one: whoever reads a statement that does puts what it says in the place
//! of the call. So one says what it does in SQL, and goes by what the tables are when
//! that is read.

use std::collections::BTreeMap;
use std::fmt;

use leaph_gql::ast::ValueType;
use leaph_sql::schema::Volatility;
use leaph_sql::{OnNull, Param, Routine, type_name};
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use super::Virtual;
use crate::catalog::name::Name;
use crate::catalog::source::text;
use crate::catalog::table::choice;
use crate::catalog::table::kind::{Enumerations, Kind};
use crate::catalog::table::undeclared::{Quoted, Undeclared};

/// What tells a function from all others: what it is called, and the types of the values
/// that it takes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Callee {
    name: Name,
    /// As PostgreSQL writes them.
    takes: Vec<Box<str>>,
}

impl Callee {
    /// The function called `name` that takes values of the types `takes`; `None` when one
    /// of them has no name.
    pub(crate) fn new<'t>(
        name: Name,
        takes: impl IntoIterator<Item = &'t ValueType>,
    ) -> Option<Self> {
        let takes = takes.into_iter().map(|of| Some(type_name(of)?.into()));
        let takes = takes.collect::<Option<_>>()?;
        Some(Self { name, takes })
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The types of what it takes, as PostgreSQL writes them.
    #[must_use]
    pub fn takes(&self) -> &[Box<str>] {
        &self.takes
    }

    /// The one called `now` that takes the same.
    pub(crate) fn recalled(&self, now: Name) -> Self {
        Self {
            name: now,
            takes: self.takes.clone(),
        }
    }

    /// Appends `name | count u32 | text*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        put_count(out, self.takes.len())?;
        let mut takes = self.takes.iter();
        takes.try_for_each(|of| put_bytes(out, of.as_bytes()))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let takes = (0..reader.read::<u32>()?).map(|_| Ok(text(reader)?.into()));
        let takes = takes.collect::<Result<_, DecodeError>>()?;
        Ok(Self { name, takes })
    }
}

impl fmt::Display for Callee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", Quoted(&self.name), self.takes.join(","))
    }
}

/// One of the values that a function takes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Taken {
    name: Option<Box<str>>,
    kind: Kind,
    /// What it is in SQL where a call does not say.
    default: Option<Box<str>>,
}

/// A function that is a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    takes: Vec<Taken>,
    returns: Kind,
    on_null: OnNull,
    volatility: Volatility,
    /// What it does, as the statement said it that declared it.
    written: Box<str>,
    /// The query that this is.
    query: Virtual,
}

impl Function {
    /// The one that `routine` is, whose query is `query`; `None` when a type of its values
    /// cannot be kept.
    pub(crate) fn new(
        routine: &Routine,
        (volatility, written): (Volatility, &str),
        query: Virtual,
    ) -> Option<Self> {
        let takes = routine.params().iter().map(|param| {
            Some(Taken {
                name: param.name().map(Into::into),
                kind: Kind::new(param.value_type())?,
                default: param.default().map(Into::into),
            })
        });
        Some(Self {
            takes: takes.collect::<Option<_>>()?,
            returns: Kind::new(routine.returns())?,
            on_null: routine.on_null(),
            volatility,
            written: written.into(),
            query,
        })
    }

    /// It for whoever reads a statement, by the enumerated types that there are; `None`
    /// when one of its own is not there.
    pub(crate) fn routine(&self, name: &Name, types: &Enumerations) -> Option<Routine> {
        let of = |kind: &Kind| Some(kind.by(types).ok()?.says().clone());
        let params = self.takes.iter().map(|taken| {
            let name = taken.name.as_deref().map(str::to_owned);
            let param = Param::new(name, of(&taken.kind)?);
            Some(match &taken.default {
                Some(default) => param.or(default.to_string()),
                None => param,
            })
        });
        Some(Routine::new(
            name.to_string(),
            params.collect::<Option<_>>()?,
            of(&self.returns)?,
            self.on_null,
            self.query.query().to_owned(),
        ))
    }

    /// What the values that it takes are called, their types, and what each is in SQL
    /// where a call does not say.
    pub fn takes(&self) -> impl Iterator<Item = (Option<&str>, &ValueType, Option<&str>)> {
        self.takes.iter().map(|taken| {
            (
                taken.name.as_deref(),
                taken.kind.says(),
                taken.default.as_deref(),
            )
        })
    }

    /// The type of what it gives.
    #[must_use]
    pub fn returns(&self) -> &ValueType {
        self.returns.says()
    }

    /// What it gives where one of the values that it takes is null.
    #[must_use]
    pub const fn on_null(&self) -> OnNull {
        self.on_null
    }

    /// What it says of how long what it gives stays the same.
    #[must_use]
    pub const fn volatility(&self) -> Volatility {
        self.volatility
    }

    /// What it does, as the statement said it that declared it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// The version of the catalog that it came with: no other has it.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.query.since()
    }

    /// The enumerated types that it goes by.
    pub(crate) fn types(&self) -> impl Iterator<Item = &Name> {
        let taken = self.takes.iter().map(|taken| &taken.kind);
        let own = taken.chain([&self.returns]).filter_map(Kind::enumerated);
        own.chain(self.query.types())
    }

    /// All that is written of it that is SQL.
    pub(super) fn texts(&self) -> impl Iterator<Item = &str> {
        let defaults = self
            .takes
            .iter()
            .filter_map(|taken| taken.default.as_deref());
        defaults.chain([self.query.query()])
    }

    /// The query that it is.
    pub(crate) const fn query(&self) -> &Virtual {
        &self.query
    }

    /// Nothing, if it may take the place of `before`, which is called `callee`.
    fn fits(&self, before: &Self, callee: &Callee) -> Result<(), Undeclared> {
        if type_name(self.returns()) != type_name(before.returns()) {
            return Err(Undeclared::Returning(callee.clone()));
        }
        for (now, was) in self.takes.iter().zip(&before.takes) {
            if let Some(name) = was.name.as_ref().filter(|_| now.name != was.name) {
                return Err(Undeclared::Taking(name.clone(), callee.clone()));
            }
            if was.default.is_some() && now.default.is_none() {
                return Err(Undeclared::Omitting(callee.clone()));
            }
        }
        Ok(())
    }

    /// Appends `count u32 | (is_named u8 name? | kind | is_default u8 text?)* | kind |
    /// on_null u8 | volatility u8 | written | query`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.takes.len())?;
        for taken in &self.takes {
            put_some(out, taken.name.as_deref())?;
            taken.kind.encode(out)?;
            put_some(out, taken.default.as_deref())?;
        }
        self.returns.encode(out)?;
        out.push(match self.on_null {
            OnNull::Called => 0,
            OnNull::Null => 1,
        });
        out.push(match self.volatility {
            Volatility::Immutable => 0,
            Volatility::Stable => 1,
            Volatility::Volatile => 2,
        });
        put_bytes(out, self.written.as_bytes())?;
        self.query.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`, where `types` are
    /// the enumerated ones that there are.
    fn decode(reader: &mut Reader<'_>, types: &Enumerations) -> Result<Self, DecodeError> {
        let takes = (0..reader.read::<u32>()?).map(|_| {
            Ok(Taken {
                name: some(reader)?,
                kind: Kind::decode(reader, types)?,
                default: some(reader)?,
            })
        });
        Ok(Self {
            takes: takes.collect::<Result<_, DecodeError>>()?,
            returns: Kind::decode(reader, types)?,
            on_null: choice(reader, [OnNull::Called, OnNull::Null])?,
            volatility: choice(
                reader,
                [
                    Volatility::Immutable,
                    Volatility::Stable,
                    Volatility::Volatile,
                ],
            )?,
            written: text(reader)?.into(),
            query: Virtual::decode(reader)?,
        })
    }
}

/// Appends `is_some u8 text?`.
fn put_some(out: &mut Vec<u8>, text: Option<&str>) -> std::io::Result<()> {
    out.push(u8::from(text.is_some()));
    text.map_or(Ok(()), |text| put_bytes(out, text.as_bytes()))
}

/// Takes what [`put_some`] appended off the front of `reader`.
fn some(reader: &mut Reader<'_>) -> Result<Option<Box<str>>, DecodeError> {
    let is_some = choice(reader, [false, true])?;
    is_some.then(|| text(reader).map(Into::into)).transpose()
}

/// The functions of a space.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Functions(BTreeMap<Callee, Function>);

impl Functions {
    /// Each, with what tells it from the others.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Callee, &Function)> {
        self.0.iter()
    }

    /// What tells the first from the others that `is_it`.
    pub(super) fn first(&self, is_it: impl Fn(&Function) -> bool) -> Option<&Callee> {
        let mut all = self.0.iter();
        all.find(|(_, function)| is_it(function))
            .map(|(callee, _)| callee)
    }

    /// Those that are called `name`.
    pub(crate) fn called(&self, name: &Name) -> impl Iterator<Item = (&Callee, &Function)> {
        self.iter().filter(move |(callee, _)| callee.name == *name)
    }

    /// Whether one is called `name`.
    pub(crate) fn has(&self, name: &Name) -> bool {
        self.called(name).next().is_some()
    }

    /// The one that `callee` tells from the others.
    pub(crate) fn get(&self, callee: &Callee) -> Option<&Function> {
        self.0.get(callee)
    }

    /// These and `function`, which `callee` tells from them, of the catalog of `version`.
    /// One that it takes the place of leaves that its version.
    ///
    /// # Errors
    ///
    /// [`Undeclared::FunctionExists`] unless that one goes, and when it is called otherwise
    /// than that: [`Undeclared::Returning`], [`Undeclared::Taking`] and
    /// [`Undeclared::Omitting`].
    pub(super) fn with(
        &self,
        (callee, function): (&Callee, &Function),
        instead: super::Instead,
        version: u64,
    ) -> Result<Self, Undeclared> {
        let before = self.0.get(callee);
        if before.is_some() && instead == super::Instead::Stays {
            return Err(Undeclared::FunctionExists(callee.clone()));
        }
        before.map_or(Ok(()), |before| function.fits(before, callee))?;
        let since = before.map_or(version, Function::since);
        let query = function.query.clone().came_with(since);
        let mut next = self.clone();
        let function = Function {
            query,
            ..function.clone()
        };
        let _before = next.0.insert(callee.clone(), function);
        Ok(next)
    }

    /// These, where the one that `callee` tells from the others is called `now`.
    pub(super) fn renamed(&self, callee: &Callee, now: &Name) -> Self {
        let mut next = self.clone();
        if let Some(function) = next.0.remove(callee) {
            let _none = next.0.insert(callee.recalled(now.clone()), function);
        }
        next
    }

    /// These, where `others` are all that there are by their names.
    pub(super) fn borrowing(&self, others: &Self) -> Self {
        let own = self.iter().filter(|(callee, _)| !others.has(&callee.name));
        let all = own.chain(others.iter());
        Self(
            all.map(|(callee, one)| (callee.clone(), one.clone()))
                .collect(),
        )
    }

    /// Takes `function` up, which `callee` tells from these, and gives the one that was
    /// there.
    pub(super) fn take(&mut self, callee: &Callee, function: &Function) -> Option<Function> {
        self.0.insert(callee.clone(), function.clone())
    }

    /// Takes the one away that `callee` tells from the others, if it is there.
    pub(super) fn lose(&mut self, callee: &Callee) -> Option<()> {
        self.0.remove(callee).map(drop)
    }

    /// Appends `count u32 | (callee | function)*`, ascending.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (callee, function) in &self.0 {
            callee.encode(out)?;
            function.encode(out)?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`, where `types` are
    /// the enumerated ones that there are.
    pub(super) fn decode(
        reader: &mut Reader<'_>,
        types: &Enumerations,
    ) -> Result<Self, DecodeError> {
        let mut functions = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let callee = Callee::decode(reader)?;
            let last = functions.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= callee) {
                return Err(DecodeError::Invalid);
            }
            let function = Function::decode(reader, types)?;
            let _none = functions.0.insert(callee, function);
        }
        Ok(functions)
    }
}
