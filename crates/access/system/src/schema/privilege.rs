//! What those may do with a table who do not own it.
//!
//! `PostgreSQL` says apart what someone may do with a table or with a column of
//! it, and with which of its rows, for which it has policies. A permit says
//! both at once.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_gql::{Allowed, Catalog, Extent, Permit, Proviso, Right, Rows, Selected, Value};

use super::column::Column;
use crate::cell::Cell as _;
use crate::object::{Oid, Sort};
use crate::said::condition::condition;
use crate::said::{ENDS, quoted};
use crate::schema::roles::{Conditions, Roles, Standing};

/// Something to do with the rows of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Privilege {
    Insert,
    Select,
    Update,
    Delete,
}

/// What of a table a privilege is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part<'c> {
    /// All of its columns, those to come among them.
    Whole,
    /// This one.
    Column(&'c str),
}

impl Privilege {
    /// All of them, as `PostgreSQL` sorts them in a list of who may do what.
    pub(crate) const ALL: [Self; 4] = [Self::Insert, Self::Select, Self::Update, Self::Delete];

    /// What a `GRANT` calls it.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Select => "SELECT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
        }
    }

    /// The letter for it in a list of who may do what.
    const fn letter(self) -> char {
        match self {
            Self::Insert => 'a',
            Self::Select => 'r',
            Self::Update => 'w',
            Self::Delete => 'd',
        }
    }

    /// The one that `word` is.
    pub(crate) fn named(word: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|one| one.word().eq_ignore_ascii_case(word))
    }

    /// Whether `right` lets one do it with some of the columns of a row, or
    /// with the row; to read is not to select, as it shows no row.
    const fn is_of_rows(self, right: &Right) -> bool {
        matches!(
            (self, right),
            (Self::Insert, Right::Create(_))
                | (Self::Select, Right::See | Right::Select(_))
                | (Self::Update, Right::Update(_))
                | (Self::Delete, Right::Delete)
        )
    }

    /// The columns that `right` lets one do it with, once they may do it with
    /// the row.
    const fn extent(self, right: &Right) -> Option<&Extent> {
        match (self, right) {
            (Self::Insert, Right::Create(extent))
            | (Self::Select, Right::Read(extent) | Right::Select(extent))
            | (Self::Update, Right::Update(extent)) => Some(extent),
            (Self::Delete, Right::Delete) => Some(&Extent::All),
            _ => None,
        }
    }
}

/// What someone may do with a table, or everyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holder {
    /// Everyone, where nobody is named.
    name: Option<String>,
    rows: Rows,
    permits: Vec<Permit>,
}

impl Holder {
    /// Their name, if that is somebody.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Whether they may do as `privilege` says with `part` of some rows.
    pub(crate) fn may(&self, privilege: Privilege, part: Part<'_>) -> bool {
        let rights = || self.permits.iter().map(Permit::right);
        if !rights().any(|right| privilege.is_of_rows(right)) {
            return false;
        }
        if let (Rows::Edges(_), Part::Column(name)) = (self.rows, part)
            && ENDS.contains(&name)
        {
            // Whoever sees an edge, or makes one, sees or says its ends, which
            // stay as they are.
            return matches!(privilege, Privilege::Select | Privilege::Insert);
        }
        let mut extents = rights().filter_map(|right| privilege.extent(right));
        extents.any(|extent| match (extent, part) {
            (Extent::All, _) => true,
            (Extent::Property(property), Part::Column(name)) => property.as_str() == name,
            (Extent::Property(_), Part::Whole) => false,
        })
    }

    /// Whether they may take the numbers that `column` of some rows has: that is
    /// for whoever may make such a row, or write the column.
    pub(crate) fn may_count(&self, column: &str) -> bool {
        let mut rights = self.permits.iter().map(Permit::right);
        rights.any(|right| Privilege::Insert.is_of_rows(right))
            || self.may(Privilege::Update, Part::Column(column))
    }

    /// What they may do that `may` says of, as `PostgreSQL` writes it where
    /// `owner` granted it; `None` when that is nothing.
    fn listed(&self, owner: &str, may: impl Fn(Privilege) -> bool) -> Option<String> {
        let letters = Privilege::ALL.into_iter().filter(|one| may(*one));
        let letters: String = letters.map(Privilege::letter).collect();
        let name = self.name().map(quoted).unwrap_or_default();
        (!letters.is_empty()).then(|| format!("{name}={letters}/{}", quoted(owner)))
    }

    /// On which conditions they may do as `privilege` says with a row, one of
    /// which is enough; one that is none is always so.
    fn conditions(&self, privilege: Privilege) -> BTreeSet<Option<&Proviso>> {
        let permits = self.permits.iter();
        let permits = permits.filter(|permit| privilege.is_of_rows(permit.right()));
        permits.map(Permit::condition).collect()
    }
}

/// Which rows of a table someone may do something with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Policy {
    name: String,
    /// Everyone, where nobody is named.
    holder: Option<String>,
    privilege: Privilege,
    asks: String,
}

impl Policy {
    /// Whom it is for, if that is somebody.
    fn holder(&self) -> Option<&str> {
        self.holder.as_deref()
    }

    /// What it asks of a row that is there, and of one that is to be.
    fn asks(&self) -> [Option<&str>; 2] {
        let asks = Some(&*self.asks);
        match self.privilege {
            Privilege::Insert => [None, asks],
            // That is also asked of what an update leaves.
            Privilege::Select | Privilege::Update | Privilege::Delete => [asks, None],
        }
    }

    /// Its row of `pg_policy`, as the `nth` of all and one of the `table`.
    pub(crate) fn row(
        &self,
        (nth, table): (usize, Oid),
        roles: &Roles,
    ) -> [(&'static str, Value); 8] {
        let role = self.holder().and_then(|name| roles.named(name));
        let [there, to_be] = self.asks();
        [
            ("oid", Oid::of_policy(nth).cell()),
            ("polname", self.name.as_str().cell()),
            ("polrelid", table.cell()),
            ("polcmd", self.privilege.letter().cell()),
            ("polpermissive", true.cell()),
            ("polroles", vec![role.unwrap_or(Oid::NONE)].cell()),
            ("polqual", there.cell()),
            ("polwithcheck", to_be.cell()),
        ]
    }

    /// What its row of `pg_policies` says of it.
    pub(crate) fn told(&self) -> [(&'static str, Value); 6] {
        let [there, to_be] = self.asks();
        [
            ("policyname", self.name.as_str().cell()),
            ("permissive", "PERMISSIVE".cell()),
            ("roles", vec![self.holder().unwrap_or("public")].cell()),
            ("cmd", self.privilege.word().cell()),
            ("qual", there.cell()),
            ("with_check", to_be.cell()),
        ]
    }
}

/// Who may do what with one table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Guarded {
    /// Also those who may do nothing with it, but with another.
    holders: Vec<Holder>,
    /// None, unless some may do something with some of the rows alone.
    policies: Vec<Policy>,
}

impl Guarded {
    /// Those who may do something with the table of `rows` in `catalog`, by
    /// `standing`.
    fn of(catalog: &Catalog, rows: Rows, standing: &Standing, roles: &Roles) -> Self {
        let named = catalog.called(rows);
        let of = match rows {
            Rows::Nodes(_) => [Selected::AllNodes, Selected::Nodes(named.clone())],
            Rows::Edges(_) => [Selected::AllEdges, Selected::Edges(named.clone())],
        };
        let holders = standing.granted().iter().filter_map(|(name, allowed)| {
            // The owner may do all.
            let is_owner = name.as_deref() == Some(roles.owner());
            (!is_owner).then(|| Holder {
                name: name.clone(),
                rows,
                permits: permits(allowed, &of, standing.conditions()),
            })
        });
        let holders: Vec<_> = holders.collect();
        Self {
            policies: policies(&holders, named.as_str()),
            holders,
        }
    }
}

/// What of `allowed` is for one of `of`, on the `conditions` that are told.
fn permits(allowed: &Allowed, of: &[Selected], conditions: Conditions) -> Vec<Permit> {
    let permits = allowed.iter().filter(|permit| of.contains(permit.of()));
    let permits = permits.map(|permit| match conditions {
        Conditions::Told => permit.clone(),
        Conditions::Hidden => Permit::new(permit.of().clone(), permit.right().clone()),
    });
    permits.collect()
}

/// The policies of the table that is `called` so.
fn policies(holders: &[Holder], called: &str) -> Vec<Policy> {
    let is_of_all = |holder: &Holder| {
        let mut of = Privilege::ALL.into_iter();
        of.all(|privilege| holder.conditions(privilege).iter().all(Option::is_none))
    };
    if holders.iter().all(is_of_all) {
        return Vec::new();
    }
    let each = holders.iter().flat_map(|holder| {
        let of = Privilege::ALL.into_iter();
        of.flat_map(move |privilege| {
            let conditions = holder.conditions(privilege).into_iter();
            conditions.map(move |when| (holder, privilege, when))
        })
    });
    let policies = each.enumerate();
    let policies = policies.map(|(nth, (holder, privilege, when))| {
        let asks = when.map(|when| condition(when, called));
        Policy {
            name: format!(
                "{}_{}",
                privilege.word().to_ascii_lowercase(),
                nth.saturating_add(1)
            ),
            holder: holder.name.clone(),
            privilege,
            asks: asks.unwrap_or_else(|| "true".to_owned()),
        }
    });
    policies.collect()
}

/// Who may do what with each table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Privileges(BTreeMap<Oid, Guarded>);

impl Privileges {
    /// Those with the tables in `catalog`, by `standing`.
    pub(super) fn of(catalog: &Catalog, standing: &Standing, roles: &Roles) -> Self {
        let tables = catalog.standing();
        let guarded = tables.filter_map(|(rows, _)| {
            let table = Oid::of(Sort::Table, rows, 0)?;
            Some((table, Guarded::of(catalog, rows, standing, roles)))
        });
        Self(guarded.collect())
    }

    /// Who was granted something, and what of it is for `table`, besides its owner.
    pub(crate) fn holders(&self, table: Oid) -> &[Holder] {
        self.0.get(&table).map_or(&[], |guarded| &guarded.holders)
    }

    /// Which rows of which table they may do it with, where that is some.
    pub(crate) fn policies(&self) -> impl Iterator<Item = (Oid, &Policy)> {
        self.0.iter().flat_map(|(table, guarded)| {
            let policies = guarded.policies.iter();
            policies.map(|policy| (*table, policy))
        })
    }

    /// Whether `table` has any.
    pub(crate) fn is_secured(&self, table: Oid) -> bool {
        let guarded = self.0.get(&table);
        guarded.is_some_and(|guarded| !guarded.policies.is_empty())
    }

    /// Who may do what with all of `table`, which is of `owner`, as `PostgreSQL`
    /// lists it: `None` where that is the owner alone.
    pub(crate) fn listed(&self, table: Oid, owner: &str) -> Option<Vec<String>> {
        let holders = self.holders(table).iter();
        let others = holders.filter_map(|holder| {
            holder.listed(owner, |privilege| holder.may(privilege, Part::Whole))
        });
        let others: Vec<_> = others.collect();
        let letters: String = Privilege::ALL.map(Privilege::letter).into_iter().collect();
        let name = quoted(owner);
        let own = format!("{name}={letters}/{name}");
        (!others.is_empty()).then(|| std::iter::once(own).chain(others).collect())
    }

    /// Who may do what with `column` of `table` that they may not with all of
    /// it, in the same way.
    pub(crate) fn listed_for(
        &self,
        table: Oid,
        column: &Column,
        owner: &str,
    ) -> Option<Vec<String>> {
        let holders = self.holders(table).iter();
        let listed = holders.filter_map(|holder| {
            holder.listed(owner, |privilege| {
                holder.may(privilege, Part::Column(column.name()))
                    && !holder.may(privilege, Part::Whole)
            })
        });
        let listed: Vec<_> = listed.collect();
        (!listed.is_empty()).then_some(listed)
    }
}
