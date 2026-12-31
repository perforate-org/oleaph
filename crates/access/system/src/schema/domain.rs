//! Types that are another type and rules that their values keep to.

use oleaph_gql::{Name, Need, Value};

use super::column::Column;
use super::typed::Typed;
use crate::cell::Cell as _;
use crate::home::Home;
use crate::object::Oid;

/// A domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Domain {
    /// What the catalog calls it.
    called: Name,
    typed: Typed,
    /// Its values, as a column of the type below it has them.
    value: Column,
}

/// What a domain has that no other type does.
#[derive(Debug, Clone)]
pub(crate) struct Ruled {
    need: Need,
    /// The type below it, and how that is made more precise.
    below: (Oid, i32),
    preset: Option<String>,
}

impl Ruled {
    /// What a type has that is no domain.
    pub(crate) const NONE: Self = Self {
        need: Need::Optional,
        below: (Oid::NONE, -1),
        preset: None,
    };

    /// Its part of the row of `pg_type`.
    pub(crate) fn row(&self) -> [(&'static str, Value); 5] {
        [
            ("typnotnull", (self.need == Need::Required).cell()),
            ("typbasetype", self.below.0.cell()),
            ("typtypmod", self.below.1.cell()),
            // `pg_get_expr` shows it as it is.
            ("typdefaultbin", self.preset.as_deref().cell()),
            ("typdefault", self.preset.as_deref().cell()),
        ]
    }
}

impl Domain {
    /// The one that the catalog calls `name`, which is `typed`, of what `value` has.
    pub(super) fn new(name: &Name, typed: Typed, value: Column) -> Self {
        Self {
            called: name.clone(),
            typed,
            value,
        }
    }

    /// Whether the catalog calls it `name`.
    pub(crate) fn is_called(&self, name: &Name) -> bool {
        self.called == *name
    }

    /// What it is called.
    pub(super) const fn typed(&self) -> &Typed {
        &self.typed
    }

    /// What it is known by.
    pub(crate) const fn oid(&self) -> Oid {
        self.typed.oid()
    }

    /// Its name, and the schema that it is in.
    pub(crate) fn placed(&self) -> (&str, &Home) {
        (self.typed.name(), self.typed.home())
    }

    /// How long a value is, and how it is aligned and stored, and its category.
    pub(crate) fn lies(&self) -> (i16, [char; 3]) {
        self.value.lies()
    }

    /// What its values are compared by.
    pub(crate) fn compared(&self) -> Oid {
        self.value.compared()
    }

    /// What it has that no other type does.
    pub(crate) fn ruled(&self) -> Ruled {
        Ruled {
            need: self.value.need(),
            below: self.value.type_id(),
            preset: self.value.preset().map(str::to_owned),
        }
    }

    /// What it goes by that is declared as well, if it does: its row of `pg_depend`, where
    /// types are known by `types`.
    pub(crate) fn dependency(&self, types: Oid) -> Option<[(&'static str, Value); 7]> {
        let below = self.value.of_declared()?;
        Some([
            ("classid", types.cell()),
            ("objid", self.typed.oid().cell()),
            ("objsubid", 0_i32.cell()),
            ("refclassid", types.cell()),
            ("refobjid", below.oid().cell()),
            ("refobjsubid", 0_i32.cell()),
            ("deptype", 'n'.cell()),
        ])
    }

    /// Its row of `information_schema.domains`.
    pub(crate) fn information(&self, database: &str) -> Vec<(&'static str, Value)> {
        let own = [
            ("domain_catalog", database.cell()),
            ("domain_schema", self.typed.home().name().cell()),
            ("domain_name", self.typed.name().cell()),
            ("domain_default", self.value.preset().cell()),
            ("dtd_identifier", "1".cell()),
        ];
        own.into_iter().chain(self.value.says(database)).collect()
    }
}
