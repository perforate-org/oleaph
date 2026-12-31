//! Why what is declared stays as it is.

use crate::catalog::layout::Unlaid;
use crate::catalog::name::Name;
use crate::catalog::table::rows::{Owner, Rows};

/// Why the tables do not change. They are as they were.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Undeclared {
    /// The label is declared.
    #[error("there is a table called {0}")]
    Exists(Name),
    /// It is not.
    #[error("there is no table called {0}")]
    Missing(Name),
    /// The table has that column.
    #[error("the table has a column called {0}")]
    ColumnExists(Name),
    /// It has none of that name.
    #[error("the table has no column called {0}")]
    NoColumn(Name),
    /// It has a key or an index of that name.
    #[error("the table has a constraint called {0}")]
    KeyExists(Name),
    /// It has no key of that name.
    #[error("the table has no constraint called {0}")]
    NoKey(Name),
    /// Rows of a table name some of it by the reference of this name, which needs
    /// what is to go.
    #[error("the constraint {1} needs that")]
    Referred(Rows, Name),
    /// Another column of the table is computed of that one.
    #[error("the column {0} is computed of that")]
    Computing(Name),
    /// What rows are to name others by has no key of theirs to be held against.
    #[error("the constraint {0} is not to a key of a table that there is")]
    Unreferred(Name),
    /// It has one already that says which row is meant.
    #[error("the table {0} has a primary key")]
    Keyed(Name),
    /// A row may have nothing in a column of what is to say which row is meant.
    #[error("a primary key is of columns that are NOT NULL, which the table {0} has others among")]
    Nullable(Name),
    /// There is no index that sees to what a key says.
    #[error("no index has the rows of the table {0} by that key")]
    Unkept(Name),
    /// The index sees to it that two rows of the table do not have the same.
    #[error("the table {0} needs that index")]
    Kept(Name),
    /// Someone declares or drops something of it, or began to.
    #[error("the table {0} is still being changed: try again, or drop what was begun")]
    Busy(Name),
    /// Edges are to go from or to its rows.
    #[error("the edges of the table {0} go between rows of this one")]
    Needed(Name),
    /// Something carries the label of a table that was to go.
    #[error("the table {0} is not empty")]
    Occupied(Name),
    /// How the edges of the table have their properties with them stays as it
    /// is from the first on.
    #[error("the edges of the table {0} have other columns stored inline already")]
    Laid(Name),
    /// The columns that are to be with the edges do not go there.
    #[error("{0}")]
    Unlaid(#[from] Unlaid),
    /// There is a sequence of that name.
    #[error("there is a sequence called {0}")]
    SequenceExists(Name),
    /// There is none.
    #[error("there is no sequence called {0}")]
    NoSequence(Name),
    /// A column has the next number of the sequence as its default.
    #[error("the default of a column needs the sequence {0}")]
    Numbering(Name),
    /// There is an index of that name.
    #[error("there is an index called {0}")]
    IndexExists(Name),
    /// There is no index of that name.
    #[error("there is no index called {0}")]
    NoIndex(Name),
    /// There is a view of that name.
    #[error("there is a view called {0}")]
    ViewExists(Name),
    /// There is none.
    #[error("there is no view called {0}")]
    NoView(Name),
    /// That view reads what is to go or to be of another type.
    #[error("the view {0} needs that")]
    Viewed(Name),
    /// It is no table whose rows a query says.
    #[error("\"{0}\" is not a materialized view")]
    NoQuery(Name),
    /// It is one, and what was to be done is done to other tables alone.
    #[error("\"{0}\" is not a table")]
    Queried(Name),
    /// The view that is to take the place of one lacks some of its columns, or has
    /// them in other places, by other names or of other types.
    #[error("the view {0} is to keep the columns that it has, and may have more after them")]
    Reshaped(Name),
    /// The view is to read itself.
    #[error("the view {0} would read itself")]
    Endless(Name),
    /// What a comment is to be on is gone.
    #[error("what the comment is on is not there any more")]
    Unsaid,
    /// The sequence that a column is to have numbers of is gone, or the column
    /// that is to own one.
    #[error("a sequence or the column that it goes with is not there any more")]
    Unnumbered,
    /// There is an enumerated type of that name.
    #[error("there is a type called {0}")]
    TypeExists(Name),
    /// There is none.
    #[error("there is no type called {0}")]
    NoType(Name),
    /// Values of a column are of the enumerated type.
    #[error("a column of the table {0} needs the type {2}")]
    Typed(Name, Owner, Name),
    /// A domain goes by the type.
    #[error("the domain {0} goes by it")]
    Confined(Name),
    /// The type has that label.
    #[error("the type has the label \"{0}\"")]
    LabelExists(Box<str>),
    /// It has none like that.
    #[error("the type has no label \"{0}\"")]
    NoLabel(Box<str>),
    /// There is a schema of that name.
    #[error("there is a schema called {0}")]
    SchemaExists(Name),
    /// There is none.
    #[error("there is no schema called {0}")]
    NoSchema(Name),
    /// With its schema the name of that is too long.
    #[error("{0} would be too long a name with that schema")]
    Unnamed(Name),
    /// Something is in it that was not to go.
    #[error("{1} is in the schema {0}")]
    Housing(Name, Name),
    /// What is in no schema has a name as if it were in this one.
    #[error("there is something called {1}, as what is in a schema {0} would be")]
    Unhoused(Name, Name),
    /// The program that numbers the label itself puts it on vertices and
    /// edges without a word to any table.
    #[error("the label {0} is one that a program numbered: no table can be made of it")]
    Foreign(u16),
}
