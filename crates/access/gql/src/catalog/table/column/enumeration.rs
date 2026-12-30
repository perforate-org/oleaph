//! Types whose values are labels, in the order that they are declared in.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::ast::Enumeration;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::name::Name;
use crate::catalog::table::Undeclared;

/// The labels of a type, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enumerated {
    /// It, for whoever reads SQL.
    says: Enumeration,
    /// The version of the catalog that it came with.
    since: u64,
}

impl Enumerated {
    /// What it is called, and its labels, the least of them first.
    #[must_use]
    pub const fn says(&self) -> &Enumeration {
        &self.says
    }

    /// The version of the catalog that it came with: no other has it.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.since
    }
}

/// The enumerated types of a space, by name. No two names differ in case alone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Enumerations(BTreeMap<Name, Enumerated>);

impl Enumerations {
    /// Each with its name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Name, &Enumerated)> {
        self.0.iter()
    }

    /// The one that is called `name`, whatever the case of its ASCII letters.
    pub(crate) fn get(&self, name: &Name) -> Option<(&Name, &Enumerated)> {
        let exact = self.0.get_key_value(name);
        exact.or_else(|| self.iter().find(|(other, _)| other.is_same(name)))
    }

    /// As [`Self::get`], where there has to be one.
    pub(in crate::catalog::table) fn found(
        &self,
        name: &Name,
    ) -> Result<(&Name, &Enumerated), Undeclared> {
        self.get(name)
            .ok_or_else(|| Undeclared::NoType(name.clone()))
    }

    /// These and one of `labels`, called `name`, of the catalog of `version`.
    pub(in crate::catalog::table) fn with(
        &self,
        name: &Name,
        labels: Vec<String>,
        version: u64,
    ) -> Result<Self, Undeclared> {
        if let Some((there, _)) = self.get(name) {
            return Err(Undeclared::TypeExists(there.clone()));
        }
        Ok(self.having(name, labels, version))
    }

    /// These, where the one called `name` has `labels`.
    pub(in crate::catalog::table) fn labelled(
        &self,
        name: &Name,
        labels: Vec<String>,
    ) -> Result<Self, Undeclared> {
        let (name, there) = self.found(name)?;
        Ok(self.having(name, labels, there.since))
    }

    /// These, where the one called `name` is called `now`.
    pub(in crate::catalog::table) fn renamed(
        &self,
        name: &Name,
        now: &Name,
    ) -> Result<Self, Undeclared> {
        let (name, there) = self.found(name)?;
        let others = self.without(name);
        if let Some((taken, _)) = others.get(now) {
            return Err(Undeclared::TypeExists(taken.clone()));
        }
        Ok(others.having(now, there.says.labels().to_vec(), there.since))
    }

    /// These without the one called just `name`.
    pub(in crate::catalog::table) fn without(&self, name: &Name) -> Self {
        let mut fewer = self.clone();
        let _gone = fewer.0.remove(name);
        fewer
    }

    /// Those of `names`.
    pub(in crate::catalog::table) fn only(&self, names: &BTreeSet<&Name>) -> Self {
        let all = names.iter().filter_map(|name| self.get(name));
        Self(all.map(|(name, of)| (name.clone(), of.clone())).collect())
    }

    fn having(&self, name: &Name, labels: Vec<String>, since: u64) -> Self {
        let says = Enumeration::new(name.to_string(), labels);
        let mut next = self.clone();
        let _before = next.0.insert(name.clone(), Enumerated { says, since });
        next
    }

    /// Appends `count u32 | (name | since u64 | count u32 | label*)*`, the names
    /// ascending.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (name, of) in &self.0 {
            name.encode(out)?;
            out.extend_from_slice(&of.since.to_le_bytes());
            let labels = of.says.labels();
            put_count(out, labels.len())?;
            let mut labels = labels.iter();
            labels.try_for_each(|label| put_bytes(out, label.as_bytes()))?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut types = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let name = Name::decode(reader)?;
            let since = reader.read()?;
            let labels = (0..reader.read::<u32>()?).map(|_| label(reader));
            let labels = labels.collect::<Result<Vec<_>, _>>()?;
            let each: BTreeSet<_> = labels.iter().collect();
            if each.len() != labels.len() || types.get(&name).is_some() {
                return Err(DecodeError::Invalid);
            }
            types = types.having(&name, labels, since);
        }
        Ok(types)
    }
}

/// The label at the front of `reader`.
pub(in crate::catalog::table) fn label(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    let label = std::str::from_utf8(reader.bytes()?);
    label.map(str::to_owned).map_err(|_| DecodeError::Invalid)
}
