//! Where the tables and indexes of a space are changed.
//!
//! What a change takes, and in what order, is the same everywhere
//! ([`Tabling`](crate::tabling::Tabling), [`Indexing`](crate::indexing::Indexing)).
//! By itself it takes many transactions, while everyone reads and writes on
//! ([`Live`]). In a transaction with other queries nobody sees any of it before
//! the end ([`Within`]).

mod live;
mod within;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use oleaph_gql::{
    Alteration, Carriers, Catalog, Dependents, IndexId, Recounting, Renaming, Rows, Sequence,
};

pub(crate) use self::live::{Clearing, Live};
pub(crate) use self::within::{Own, Within};
use crate::catalogs::Error;
use crate::numbers::Onward;
use crate::unanswered::Unanswered;

/// The number that a row has already which its sequence comes to last, by that.
pub(crate) type Greatest = BTreeMap<Sequence, i64>;

/// What is done with each row of a table that is new.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Pass {
    /// It is looked at.
    Look,
    /// It is made to keep to the table.
    Adapt,
}

/// What there may be of a table that goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
    /// Nothing.
    Nothing,
    /// Any of its rows, which nobody is to see from then on. They are
    /// [cleared away](Live::clear_away) later.
    Rows,
}

/// What a transaction does to all rows of tables at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Whole {
    /// Has none be left of all these, and as this says, of the edges beside them
    /// that are of no table.
    Emptied(BTreeSet<Rows>, Dependents),
    /// Has something be called otherwise, and what rows have lie where that says.
    Renamed(Renaming),
    /// Has a sequence count otherwise, from where it came to on.
    Recounted(Recounting),
    /// Has rows have in a column what is said of what they have before it is altered.
    Worked(Rows, Box<Alteration>),
}

/// A space, as its tables and indexes are changed.
///
/// Each step fails with an [`Unanswered`] that says why.
pub(crate) trait Site: Send {
    /// The catalog as it is now.
    fn read(&mut self) -> impl Future<Output = Result<Arc<Catalog>, Unanswered>> + Send;

    /// The catalog with `change` made to it.
    fn change<E: Send>(
        &mut self,
        change: impl Fn(&Catalog) -> Result<Catalog, E> + Send + Sync,
    ) -> impl Future<Output = Result<Arc<Catalog>, Unanswered>> + Send
    where
        Error: From<E>;

    /// Has everyone who changes something from here on know of `catalog`.
    fn mark(
        &mut self,
        catalog: &Arc<Catalog>,
    ) -> impl Future<Output = Result<(), Unanswered>> + Send;

    /// Has everyone who asks something from here on learn that `catalog` is
    /// there, or once anyone sees any of this.
    fn tell(
        &mut self,
        catalog: &Arc<Catalog>,
    ) -> impl Future<Output = Result<(), Unanswered>> + Send;

    /// Goes through all that is of the table of `rows` in `catalog` as `pass`
    /// says: the greatest number that is in a column which numbers them, as
    /// far as it looked at that.
    fn each(
        &mut self,
        rows: Rows,
        catalog: &Arc<Catalog>,
        pass: Pass,
    ) -> impl Future<Output = Result<Greatest, Unanswered>> + Send;

    /// Has all that has the label of `rows`, which nothing gets any more, be ready
    /// to go with it, and says what is left of that.
    /// `beside` says whether edges of no table go with what they are at: it fails
    /// where they do not and there are some.
    fn vacate(
        &mut self,
        rows: Rows,
        beside: Dependents,
    ) -> impl Future<Output = Result<Left, Unanswered>> + Send;

    /// Does `work`, of which nobody may see a part.
    fn whole(&mut self, work: Whole) -> impl Future<Output = Result<(), Unanswered>> + Send;

    /// Adds each of `carriers` to index `id`, which is being built in
    /// `catalog`.
    fn fill(
        &mut self,
        of: (IndexId, Carriers),
        catalog: &Arc<Catalog>,
    ) -> impl Future<Output = Result<(), Unanswered>> + Send;

    /// Has index `id` go, and its entries, whatever became of it so far.
    fn end(&mut self, id: IndexId) -> impl Future<Output = Result<(), Unanswered>> + Send;

    /// Has `sequence` go on as `onward` says.
    fn go_on(
        &mut self,
        sequence: Sequence,
        onward: Onward,
    ) -> impl Future<Output = Result<(), Unanswered>> + Send;

    /// Lets go of how many of each of `sequences` were taken.
    fn forget(
        &mut self,
        sequences: Vec<Sequence>,
    ) -> impl Future<Output = Result<(), Unanswered>> + Send;
}
