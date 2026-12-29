//! `GRANT` and `REVOKE`, in GQL and in SQL, as the permits that they come to.
//!
//! In SQL, what one may do with a table is what they may do with what carries its
//! label. A row is seen by whoever may select any of its columns, so the two
//! are one permit; and a `REVOKE` takes back all that it names, be it nothing.

mod filter;
pub(crate) mod granting;

use leaph_gql::ast::ElementKind;
use leaph_sql::granting::{Action, Columns, Grantee, On, Privilege, Share};
use leaph_sql::{Lowered, SqlError, Verb};

use self::granting::{Granting, Whom, refused};
use super::Unfit;
use super::indexing::named;
use super::tables::Named as Schema;
use super::text::Text;
use super::views::by;
use crate::catalog::Catalog;
use crate::catalog::permit::condition::Proviso;
use crate::catalog::permit::{Extent, Permit, Right, Selected};
use crate::plan::lower::Refused;

/// A statement that parsed, which says who may do what.
#[derive(Debug)]
pub struct Permitting(Said);

/// What it says, by its language.
#[derive(Debug)]
enum Said {
    /// GQL, which is of labels, be they there or not.
    Gql(Granting),
    /// SQL, which is of the tables that there are, and how it reads without them.
    Sql(Text, Box<leaph_sql::Parsed>),
}

/// What a statement comes to, one [`Granting`] for each that it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission(Vec<Granting>);

impl Permitting {
    pub(super) const fn gql(granting: Granting) -> Self {
        Self(Said::Gql(granting))
    }

    /// `text`, which reads as `parsed`, if that grants anything or takes it back.
    pub(super) fn sql(text: &Text, parsed: Box<leaph_sql::Parsed>) -> Self {
        Self(Said::Sql(text.clone(), parsed))
    }

    /// What kind of statement it is.
    #[must_use]
    pub fn verb(&self) -> Verb {
        match &self.0 {
            Said::Gql(Granting::Grant { .. }) => Verb::Grant,
            Said::Gql(Granting::Revoke { .. } | Granting::Clear { .. }) => Verb::Revoke,
            Said::Sql(_, parsed) => parsed.verb(),
        }
    }
}

impl Permission {
    /// What `permitting` comes to where the tables there are be those in
    /// `catalog`.
    ///
    /// # Errors
    ///
    /// [`Unfit::Sql`] for a table or a column that is not there, and
    /// [`Unfit::Refused`] for a condition that no permit has.
    pub fn of(permitting: &Permitting, catalog: &Catalog) -> Result<Self, Unfit> {
        let sql = match &permitting.0 {
            Said::Gql(granting) => return Ok(Self(vec![granting.clone()])),
            Said::Sql(text, _) => by(text, catalog)?,
        };
        let Lowered::Granting(said) = sql.lower(&Schema::new(catalog))? else {
            return Err(SqlError::GrantStatement.into());
        };
        let permits = match (&said.on, said.action) {
            (On::Tables(shares), _) => {
                let permits: Result<Vec<_>, _> = shares.iter().map(shared).collect();
                permits?.concat()
            }
            (On::All(privileges), action) => {
                let nodes = catalog.node_labels();
                let nodes = nodes.map(|(_, label)| Selected::Nodes(label.clone()));
                let edges = catalog.edge_labels();
                let edges = edges.map(|(_, label)| Selected::Edges(label.clone()));
                // Who may do something with whatever there is keeps none of it.
                let whole = match action {
                    Action::Grant => None,
                    Action::Revoke => Some([Selected::AllNodes, Selected::AllEdges]),
                };
                let tables = nodes.chain(edges).chain(whole.into_iter().flatten());
                let permits = tables.map(|of| permits(&of, privileges, None));
                permits.collect::<Result<Vec<_>, _>>()?.concat()
            }
        };
        let each = said.whom.iter().map(|whom| {
            let whom = match whom {
                Grantee::Public => Whom::Everyone,
                Grantee::Named(name) => Whom::Principal(name.clone()),
            };
            let permits = permits.clone();
            match said.action {
                Action::Grant => Granting::Grant { to: whom, permits },
                Action::Revoke => Granting::Clear {
                    from: whom,
                    permits,
                },
            }
        });
        Ok(Self(each.collect()))
    }

    /// Each that it comes to.
    pub fn iter(&self) -> impl Iterator<Item = &Granting> {
        self.0.iter()
    }
}

/// The permits that `share` stands for.
fn shared(share: &Share) -> Result<Vec<Permit>, Refused> {
    let label = named(&share.table)?;
    let of = match share.kind {
        ElementKind::Node => Selected::Nodes(label),
        ElementKind::Edge => Selected::Edges(label),
    };
    let cases = share.condition.as_ref().map(filter::cases).transpose()?;
    permits(&of, &share.privileges, cases.as_deref())
}

/// The permits for `privileges` on what is selected by `of`, where one of `cases`
/// is so of it, if there are any.
fn permits(
    of: &Selected,
    privileges: &[Privilege],
    cases: Option<&[Proviso]>,
) -> Result<Vec<Permit>, Refused> {
    let mut permits = Vec::new();
    for privilege in privileges {
        for right in rights(privilege)? {
            let always = Permit::new(of.clone(), right);
            let Some(cases) = cases else {
                permits.push(always);
                continue;
            };
            for case in cases {
                permits.push(always.clone().when(case.clone()).map_err(refused)?);
            }
        }
    }
    Ok(permits)
}

/// What `privilege` lets one do.
fn rights(privilege: &Privilege) -> Result<Vec<Right>, Refused> {
    let each = |columns: &Columns, right: fn(Extent) -> Right| match columns {
        Columns::All => Ok(vec![right(Extent::All)]),
        Columns::These(names) => {
            let names = names.iter();
            let rights = names.map(|name| Ok(right(Extent::Property(named(name)?))));
            rights.collect()
        }
    };
    match privilege {
        Privilege::Select(Columns::These(names)) if names.is_empty() => Ok(vec![Right::See]),
        Privilege::Select(columns) => each(columns, Right::Select),
        Privilege::Insert(Columns::These(names)) if names.is_empty() => Err(Refused::Unsupported(
            "INSERT on the ends of an edge alone".to_owned(),
        )),
        Privilege::Insert(columns) => each(columns, Right::Create),
        Privilege::Update(columns) => each(columns, Right::Update),
        Privilege::Delete => Ok(vec![Right::Delete]),
    }
}

#[cfg(test)]
mod tests;
