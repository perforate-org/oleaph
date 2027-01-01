//! A database in memory, for the tests of an app: they run as any test
//! does, with no node and no Wasm.
//!
//! Turn on the feature `testing` for the tests alone, in
//! `[dev-dependencies]`: with it, the crate asks this database and never a
//! node.
//!
//! ```
//! use oleaph_procedure::testing::TestDb;
//! use oleaph_procedure::{Error, Set};
//!
//! # fn main() -> Result<(), Error> {
//! let likes = Set::<String>::named("likes").of(&7);
//! let mut db = TestDb::new();
//! let ann = "ann".to_owned();
//! assert!(db.update(|update| likes.insert(update, &ann))?);
//! assert!(db.query(|query| likes.contains(query, &ann))?);
//! # Ok(())
//! # }
//! ```
//!
//! It holds keys and values, so maps, sets, cells, journals, queues, limits,
//! volumes and what is made of them work, and it takes an app's words on who
//! signed in. The graph, search, files and what an app sends are not there.

use std::time::Duration;

use crate::area::memory::Held;
use crate::area::pages;
use crate::call::{Query, Update, handling};

/// The database of a test, with a clock that stands until
/// [`Self::advance`].
#[derive(Debug, Clone, Default)]
pub struct TestDb {
    held: Held,
}

impl TestDb {
    /// An empty database, whose clock is at 0.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// What `run` does as a procedure that writes: none of its writes apply
    /// when it fails.
    ///
    /// # Errors
    ///
    /// What `run` fails with.
    pub fn update<T, E>(
        &mut self,
        run: impl FnOnce(&mut Update<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let (ran, held) = instance(self.held.clone(), || run(&mut handling()));
        if ran.is_ok() {
            self.held = held;
        }
        ran
    }

    /// What `run` does as a procedure that only reads: one that writes
    /// nevertheless, through [`handling`], is refused.
    pub fn query<T>(&self, run: impl FnOnce(&Query<'_>) -> T) -> T {
        let held = self.held.clone().read_only();
        instance(held, || run(&handling())).0
    }

    /// Has `length` pass: [`Query::now`] says so, and values expire.
    pub fn advance(&mut self, length: Duration) {
        self.held.advance(length);
    }

    /// Has the app write the format `writing`, or its newest: see
    /// [`Held::write_in`].
    #[cfg(test)]
    pub(crate) const fn write_in(&mut self, writing: Option<u32>) {
        self.held.write_in(writing);
    }
}

/// What `run` answers as the one call of an instance of a component over
/// `held`, and what that then holds: an instance knows no page at first, and
/// what it knows ends with it.
pub(crate) fn instance<T>(held: Held, run: impl FnOnce() -> T) -> (T, Held) {
    pages::apart(|| held.run(run))
}

#[cfg(test)]
mod tests;
