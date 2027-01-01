//! What there is to do to a table at a time.

use oleaph_data::PropertyId;

use super::Alteration;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::table::constraint::condition::{Binds, Condition};
use crate::catalog::table::constraint::key::Key;
use crate::catalog::table::constraint::reference::Reference;
use crate::catalog::table::preset::Occasion;
use crate::catalog::table::{Column, Openness, Table};

/// What is declared of a new column, or of several.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that there is")]
pub struct More {
    /// The keys that they are.
    pub keys: Vec<Key>,
    /// How they name rows of tables.
    pub references: Vec<Reference>,
    /// What rows meet by them.
    pub conditions: Vec<Condition>,
}

/// What is to become of a table (`specs/tables`).
#[derive(Debug, Clone, Copy)]
pub(in crate::catalog) enum Step<'a> {
    /// There is to be this one.
    Declare(&'a Table),
    /// It is to have this column as well, which goes by the name, and what is
    /// declared of it.
    Widen((&'a Column, &'a Occasion), &'a More, &'a Name),
    /// It is to be without the column for this property, which goes by the
    /// name.
    Narrow(PropertyId, &'a Name),
    /// It has this key as well, which an index sees to already.
    Bind(&'a Key),
    /// One of its columns, which goes by the name, is to be another.
    Alter(&'a Alteration, &'a Name),
    /// Its rows name others by this as well.
    Refer(&'a Reference),
    /// Its rows meet this as well.
    Require(&'a Condition),
    /// Its reference or its condition of this name binds these from here on.
    Prove(&'a Name, Binds),
    /// It is to be without the key, the reference or the condition of this name.
    Unbind(&'a Name),
    /// It takes what this says from here on.
    Open(Openness),
    /// Nothing is to get its label any more.
    Leave,
    /// What it began by this mark came through, or came to nothing where it
    /// was to go.
    Settle(Mark),
    /// It goes: what it began by this mark is that nothing has its label, or
    /// never came to hold.
    Remove(Mark),
}
