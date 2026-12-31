//! What the types are called that a catalog declares.

use oleaph_gql::Need;

use crate::home::{Home, Placed};
use crate::object::Oid;

/// A type that is declared, or that of the arrays of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Typed {
    id: Oid,
    placed: Placed,
    /// The same as a statement has it.
    spoken: String,
}

/// A domain that the values of a column are of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Domained {
    typed: Typed,
    /// Whether there is a value wherever there is one of it, by its own rules.
    need: Need,
}

impl Typed {
    /// The one known by `id` that is `placed` so, and that a statement has as `spoken`.
    pub(super) const fn new(id: Oid, placed: Placed, spoken: String) -> Self {
        Self { id, placed, spoken }
    }

    /// What it is known by.
    pub(crate) const fn oid(&self) -> Oid {
        self.id
    }

    /// Its name.
    pub(crate) fn name(&self) -> &str {
        self.placed.name()
    }

    /// The same as a statement has it.
    pub(crate) fn spoken(&self) -> &str {
        &self.spoken
    }

    /// Where it is.
    pub(crate) const fn placed(&self) -> &Placed {
        &self.placed
    }

    /// The schema that it is in.
    pub(crate) const fn home(&self) -> &Home {
        self.placed.home()
    }
}

impl Domained {
    /// `typed`, whose values may be nothing as `need` says.
    pub(super) const fn new(typed: Typed, need: Need) -> Self {
        Self { typed, need }
    }

    /// What it is called.
    pub(crate) const fn typed(&self) -> &Typed {
        &self.typed
    }

    /// Whether there is a value wherever there is one of it, by its own rules.
    pub(super) const fn need(&self) -> Need {
        self.need
    }
}
