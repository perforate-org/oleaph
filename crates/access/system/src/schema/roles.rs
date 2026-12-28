//! Who asks, whom what there is belongs to, and who else was granted
//! something.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_gql::{Allowed, USER, Value};

use crate::object::Oid;
use crate::session::{SOMEONE, text};

/// What the owner of all there is is known by.
pub(crate) const OWNER: Oid = Oid::new(10);

/// What the schema `public` belongs to, as `PostgreSQL` has it: whoever the
/// database belongs to is one of it.
pub(crate) const KEEPER: Oid = Oid::new(6171);

/// What that is called.
pub(crate) const KEEPER_NAME: &str = "pg_database_owner";

/// What whoever has no name is called.
const PUBLIC: &str = "public";

/// Whom what there is belongs to, as far as whoever asks is told, and who may
/// do what with it.
///
/// An owner is told of everyone, and on which conditions. Another is told what
/// everyone may do and what they themselves may, and not that there is a
/// condition: that would tell them that something is hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    asker: Asker,
    /// To everyone where nobody is named.
    granted: Vec<(Option<String>, Allowed)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Asker {
    Owner,
    /// Another, by their name if they have one.
    Other(Option<String>),
}

/// Whether somebody is told on which condition something is granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Conditions {
    Told,
    Hidden,
}

impl Standing {
    /// That of one whom all belongs to, where others were `granted` something:
    /// everyone, or who is named.
    pub fn of_owner(granted: impl IntoIterator<Item = (Option<String>, Allowed)>) -> Self {
        Self {
            asker: Asker::Owner,
            granted: granted.into_iter().collect(),
        }
    }

    /// That of another, called `name` if they have one, who may do what
    /// `everyone` may and what is their `own`.
    #[must_use]
    pub fn of_other(name: Option<String>, everyone: Allowed, own: Allowed) -> Self {
        let own = name.clone().map(|name| (Some(name), own));
        Self {
            asker: Asker::Other(name),
            granted: std::iter::once((None, everyone)).chain(own).collect(),
        }
    }

    /// What was granted to whom.
    pub(crate) fn granted(&self) -> &[(Option<String>, Allowed)] {
        &self.granted
    }

    /// Whether whoever asks is told on which condition.
    pub(crate) const fn conditions(&self) -> Conditions {
        match self.asker {
            Asker::Owner => Conditions::Told,
            Asker::Other(_) => Conditions::Hidden,
        }
    }
}

/// Those whom there is something to tell of, each with a name and what they
/// are known by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Roles {
    owner: String,
    others: BTreeMap<String, Oid>,
    /// Who asks.
    user: String,
}

impl Roles {
    /// Those of `standing`, where `parameters` tell of whoever asks.
    pub(crate) fn of(standing: &Standing, parameters: &BTreeMap<String, Value>) -> Self {
        let said = text(parameters, USER);
        let (owner, user) = match &standing.asker {
            Asker::Owner => {
                let owner = said.unwrap_or(SOMEONE);
                (owner, owner)
            }
            Asker::Other(name) => (SOMEONE, name.as_deref().or(said).unwrap_or(PUBLIC)),
        };
        let granted = standing.granted.iter();
        let granted = granted.filter_map(|(name, _)| name.as_deref());
        let names: BTreeSet<_> = std::iter::once(user).chain(granted).collect();
        let mut ids = BTreeSet::new();
        let others = names.into_iter().filter(|name| *name != owner);
        let others = others.map(|name| {
            let id = Oid::of_role(name, &ids);
            let _new = ids.insert(id);
            (name.to_owned(), id)
        });
        Self {
            others: others.collect(),
            owner: owner.to_owned(),
            user: user.to_owned(),
        }
    }

    /// The name of whom all belongs to.
    pub(crate) fn owner(&self) -> &str {
        &self.owner
    }

    /// The name of who asks.
    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    /// All of them, the owner first.
    pub(crate) fn all(&self) -> impl Iterator<Item = (Oid, &str)> {
        let others = self.others.iter().map(|(name, id)| (*id, &**name));
        std::iter::once((OWNER, self.owner())).chain(others)
    }

    /// The name of the one known by `id`.
    pub(crate) fn known(&self, id: Oid) -> Option<&str> {
        let mut all = self.all().chain([(KEEPER, KEEPER_NAME)]);
        all.find_map(|(known, name)| (known == id).then_some(name))
    }

    /// What the one called `name` is known by.
    pub(crate) fn named(&self, name: &str) -> Option<Oid> {
        if name == self.owner {
            return Some(OWNER);
        }
        self.others.get(name).copied()
    }
}
