//! Types that are another type and rules that their values keep to.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::ast::ValueType;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use super::choice;
use super::column::Need;
use super::column::preset::{Filling, Preset};
use super::kind::{Enumerations, Kind};
use super::undeclared::Undeclared;
use crate::catalog::name::Name;
use crate::catalog::source::text;

/// What is not false of any value of a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    name: Name,
    /// It in SQL, where a value is called `VALUE`.
    written: String,
    /// The types of the space that it names.
    types: Vec<Name>,
    /// What the functions are called that it calls.
    calls: BTreeSet<Name>,
}

impl Check {
    /// The one called `name`, `written` so, which names `types`.
    pub(crate) const fn new(name: Name, written: String, types: Vec<Name>) -> Self {
        Self {
            name,
            written,
            types,
            calls: BTreeSet::new(),
        }
    }

    /// It, which calls functions that are called `calls`.
    pub(crate) fn calling(self, calls: BTreeSet<Name>) -> Self {
        Self { calls, ..self }
    }

    /// What the functions are called that it calls.
    pub(crate) const fn calls(&self) -> &BTreeSet<Name> {
        &self.calls
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// It, called `now`.
    pub(crate) fn recalled(&self, now: Name) -> Self {
        Self {
            name: now,
            ..self.clone()
        }
    }

    /// It in SQL, as it was declared.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }
}

/// A type that is another and rules that its values keep to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    /// The type of the values in the end, which is no domain.
    kind: Kind,
    /// The domain that it is one of, whose rules its values keep to as well.
    over: Option<Name>,
    need: Need,
    /// What a column of it has by default that says no other.
    preset: Option<Preset>,
    /// By their names.
    checks: Vec<Check>,
    /// The version of the catalog that it came with.
    since: u64,
    /// That of the one in which it came to say what it does.
    said: u64,
}

impl Domain {
    /// One of values of `kind`, of those of the domain `over`, if it is one of such.
    pub(crate) const fn new(kind: Kind, over: Option<Name>) -> Self {
        Self {
            kind,
            over,
            need: Need::Optional,
            preset: None,
            checks: Vec::new(),
            since: 0,
            said: 0,
        }
    }

    /// It, whose values may be nothing as `need` says.
    pub(crate) fn needed(self, need: Need) -> Self {
        Self { need, ..self }
    }

    /// It, of which columns have `preset` by default.
    pub(crate) fn preset_to(self, preset: Option<Preset>) -> Self {
        Self { preset, ..self }
    }

    /// It with `checks` for its own.
    pub(crate) fn checking(self, mut checks: Vec<Check>) -> Self {
        checks.sort_by(|one, other| one.name.cmp(&other.name));
        Self { checks, ..self }
    }

    /// One of the same values, of which `checks` alone are not false.
    pub(crate) fn alone(&self, checks: Vec<Check>) -> Self {
        Self::new(self.kind.clone(), None).checking(checks)
    }

    /// It, whose values are of what is called so in `types`.
    pub(in crate::catalog::table) fn of_kind_in(
        &self,
        types: &Enumerations,
    ) -> Result<Self, Undeclared> {
        Ok(Self {
            kind: self.kind.by(types)?,
            ..self.clone()
        })
    }

    /// The type of the values in the end, which is no domain.
    #[must_use]
    pub fn kind(&self) -> &ValueType {
        self.kind.says()
    }

    /// The domain that it is one of, if it is.
    #[must_use]
    pub const fn over(&self) -> Option<&Name> {
        self.over.as_ref()
    }

    /// Whether there is a value wherever there is one of it, by its own rules.
    #[must_use]
    pub const fn need(&self) -> Need {
        self.need
    }

    /// What a column of it has by default that says no other.
    #[must_use]
    pub fn filling(&self) -> Option<Filling<'_>> {
        self.preset.as_ref().map(Preset::filling)
    }

    /// Its own rules, by their names.
    #[must_use]
    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    /// Whether every value that `before` may have may be one of it as well, as its rules
    /// were all there.
    pub(crate) fn is_as_wide_as(&self, before: &Self) -> bool {
        let there: BTreeSet<_> = before.checks.iter().map(Check::written).collect();
        let mut checks = self.checks.iter();
        let is_needed = self.need == Need::Required && before.need == Need::Optional;
        !is_needed && checks.all(|check| there.contains(check.written()))
    }

    /// The version of the catalog that it came with: no other type has it.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.since
    }

    /// The types of the space that it goes by.
    fn names(&self) -> impl Iterator<Item = &Name> {
        let types = self.checks.iter().flat_map(|check| &check.types);
        types.chain(&self.over).chain(self.kind.enumerated())
    }

    /// It, which says what it does from the catalog of `version` on.
    fn saying(self, version: u64) -> Self {
        Self {
            said: version,
            ..self
        }
    }

    /// Appends `type | has_over u8 name? | need u8 | has_preset u8 preset? | checks
    /// u32 (name | written | types u32 name* | calls u32 name*)* | since u64 | said u64`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.kind.encode(out)?;
        out.push(u8::from(self.over.is_some()));
        self.over.iter().try_for_each(|over| over.encode(out))?;
        out.push(match self.need {
            Need::Optional => 0,
            Need::Required => 1,
        });
        out.push(u8::from(self.preset.is_some()));
        self.preset
            .iter()
            .try_for_each(|preset| preset.encode(out))?;
        put_count(out, self.checks.len())?;
        for check in &self.checks {
            check.name.encode(out)?;
            put_bytes(out, check.written.as_bytes())?;
            put_count(out, check.types.len())?;
            check.types.iter().try_for_each(|of| of.encode(out))?;
            put_count(out, check.calls.len())?;
            check.calls.iter().try_for_each(|of| of.encode(out))?;
        }
        out.extend_from_slice(&self.since.to_le_bytes());
        out.extend_from_slice(&self.said.to_le_bytes());
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>, types: &Enumerations) -> Result<Self, DecodeError> {
        let kind = Kind::decode(reader, types)?;
        let over = choice(reader, [false, true])?;
        let over = over.then(|| Name::decode(reader)).transpose()?;
        let need = choice(reader, [Need::Optional, Need::Required])?;
        let is_preset = choice(reader, [false, true])?;
        let preset = is_preset.then(|| Preset::decode(reader)).transpose()?;
        let checks = (0..reader.read::<u32>()?).map(|_| {
            let name = Name::decode(reader)?;
            let written = text(reader)?.to_owned();
            let named = (0..reader.read::<u32>()?).map(|_| Name::decode(reader));
            let check = Check::new(name, written, named.collect::<Result<_, _>>()?);
            let calls = (0..reader.read::<u32>()?).map(|_| Name::decode(reader));
            Ok(check.calling(calls.collect::<Result<_, _>>()?))
        });
        Ok(Self {
            checks: checks.collect::<Result<_, DecodeError>>()?,
            kind,
            over,
            need,
            preset,
            since: reader.read()?,
            said: reader.read()?,
        })
    }
}

/// The domains of a space, by name. No two names differ in case alone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Domains(BTreeMap<Name, Domain>);

impl Domains {
    /// Each with its name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Name, &Domain)> {
        self.0.iter()
    }

    /// The one that is called `name`, whatever the case of its ASCII letters.
    pub(crate) fn get(&self, name: &Name) -> Option<(&Name, &Domain)> {
        let exact = self.0.get_key_value(name);
        exact.or_else(|| self.iter().find(|(other, _)| other.is_same(name)))
    }

    /// As [`Self::get`], where there has to be one.
    pub(in crate::catalog::table) fn found(
        &self,
        name: &Name,
    ) -> Result<(&Name, &Domain), Undeclared> {
        self.get(name)
            .ok_or_else(|| Undeclared::NoType(name.clone()))
    }

    /// The one called `name`, and before it those that it is one of, the one that is
    /// one of no other first.
    pub(crate) fn chain(&self, name: &Name) -> Vec<&Domain> {
        let mut chain = Vec::new();
        let mut next = Some(name);
        // None is one of a later one, so there are no more steps than domains.
        for _ in 0..self.0.len() {
            let Some((_, domain)) = next.and_then(|over| self.get(over)) else {
                break;
            };
            chain.insert(0, domain);
            next = domain.over.as_ref();
        }
        chain
    }

    /// The version of the catalog in which the one called `name` came to say what it
    /// does, also by those that it is one of; `None` when there is none.
    pub(crate) fn said(&self, name: &Name) -> Option<u64> {
        let chain = self.chain(name);
        chain.iter().map(|domain| domain.said).max()
    }

    /// What a column of the one called `name` has by default that says no other.
    pub(crate) fn preset(&self, name: &Name) -> Option<Preset> {
        let chain = self.chain(name);
        let mut presets = chain
            .iter()
            .rev()
            .filter_map(|domain| domain.preset.as_ref());
        presets.next().cloned()
    }

    /// Whether the one called `name` is the type called `of`, or says something by that,
    /// itself or by what it goes by.
    pub(crate) fn goes_by(&self, name: &Name, of: &Name) -> bool {
        let by = self.only(&BTreeSet::from([name]));
        name.is_same(of) || by.types().any(|by| by.is_same(of))
    }

    /// The first that goes by the type called `name` itself, which may be a domain.
    pub(crate) fn by(&self, name: &Name) -> Option<&Name> {
        let goes_by = |domain: &Domain| domain.names().any(|of| of.is_same(name));
        let mut all = self.iter();
        all.find(|(_, domain)| goes_by(domain)).map(|(by, _)| by)
    }

    /// The first with a rule that names the type called `name`.
    pub(crate) fn told_by(&self, name: &Name) -> Option<&Name> {
        let is_told = |domain: &Domain| {
            let mut types = domain.checks.iter().flat_map(|check| &check.types);
            types.any(|of| of.is_same(name))
        };
        let mut all = self.iter();
        all.find(|(_, domain)| is_told(domain)).map(|(by, _)| by)
    }

    /// These and `domain`, called `name`, of the catalog of `version`.
    pub(in crate::catalog::table) fn with(
        &self,
        name: &Name,
        domain: Domain,
        version: u64,
    ) -> Result<Self, Undeclared> {
        if let Some((there, _)) = self.get(name) {
            return Err(Undeclared::TypeExists(there.clone()));
        }
        let since = version;
        let domain = Domain { since, ..domain };
        Ok(self.having(name, domain.saying(version)))
    }

    /// These, where the one called `name` is `domain` from the catalog of `version` on.
    pub(in crate::catalog::table) fn turned(
        &self,
        name: &Name,
        domain: Domain,
        version: u64,
    ) -> Result<Self, Undeclared> {
        let (name, _) = self.found(name)?;
        Ok(self.having(name, domain.saying(version)))
    }

    /// These, where the one called just `name` is `domain`.
    fn having(&self, name: &Name, domain: Domain) -> Self {
        let mut next = self.clone();
        let _before = next.0.insert(name.clone(), domain);
        next
    }

    /// These, where the one called just `name` is called `now`, also by those that
    /// are one of it.
    pub(in crate::catalog::table) fn renamed(
        &self,
        name: &Name,
        now: &Name,
    ) -> Result<Self, Undeclared> {
        let (_, there) = self.found(name)?;
        let others = self.without(name);
        if let Some((taken, _)) = others.get(now) {
            return Err(Undeclared::TypeExists(taken.clone()));
        }
        let mut next = others.having(now, there.clone());
        for domain in next.0.values_mut() {
            if domain.over.as_ref() == Some(name) {
                domain.over = Some(now.clone());
            }
        }
        Ok(next)
    }

    /// These, and those of `others` that are called as none of these is, each of a version of
    /// its own after `last`, which is then that of the last one.
    pub(in crate::catalog::table) fn borrowing(&self, others: &Self, last: &mut u64) -> Self {
        let new = others.iter().filter(|(name, _)| self.get(name).is_none());
        let mut all = self.clone();
        for (name, of) in new {
            *last = last.saturating_add(1);
            let since = *last;
            let _none = all.0.insert(
                name.clone(),
                Domain {
                    since,
                    ..of.clone()
                },
            );
        }
        all
    }

    /// These without the one called just `name`.
    pub(in crate::catalog::table) fn without(&self, name: &Name) -> Self {
        let mut fewer = self.clone();
        let _gone = fewer.0.remove(name);
        fewer
    }

    /// Those of `names`, and those that these go by.
    pub(in crate::catalog::table) fn only(&self, names: &BTreeSet<&Name>) -> Self {
        let mut only = Self::default();
        let mut next: Vec<_> = names.iter().copied().collect();
        // Each is looked at once, for the names that it goes by.
        while let Some(name) = next.pop() {
            let there = self.get(name);
            let there = there.filter(|(called, _)| !only.0.contains_key(*called));
            if let Some((called, domain)) = there {
                next.extend(domain.names());
                only = only.having(called, domain.clone());
            }
        }
        only
    }

    /// What the functions are called that a value of the types `names` is put to, if they
    /// are domains.
    pub(crate) fn calls(&self, names: &BTreeSet<&Name>) -> BTreeSet<Name> {
        let only = self.only(names);
        let checks = only.0.values().flat_map(Domain::checks);
        checks.flat_map(Check::calls).cloned().collect()
    }

    /// The types of the space that they go by, domains and others.
    pub(in crate::catalog::table) fn types(&self) -> impl Iterator<Item = &Name> {
        self.0.values().flat_map(Domain::names)
    }

    /// These, where the type below each is what `change` makes of it.
    pub(in crate::catalog::table) fn rekind(
        &mut self,
        change: impl Fn(&Kind) -> Result<Kind, Undeclared>,
    ) -> Result<(), Undeclared> {
        for domain in self.0.values_mut() {
            domain.kind = change(&domain.kind)?;
        }
        Ok(())
    }

    /// Appends `count u32 | (name | domain)*`, the names ascending.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|(name, domain)| {
            name.encode(out)?;
            domain.encode(out)
        })
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`, where `types`
    /// are the enumerated ones that there are.
    pub(in crate::catalog::table) fn decode(
        reader: &mut Reader<'_>,
        types: &Enumerations,
    ) -> Result<Self, DecodeError> {
        let mut domains = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let name = Name::decode(reader)?;
            let domain = Domain::decode(reader, types)?;
            if domains.get(&name).is_some() {
                return Err(DecodeError::Invalid);
            }
            domains = domains.having(&name, domain);
        }
        Ok(domains)
    }
}
