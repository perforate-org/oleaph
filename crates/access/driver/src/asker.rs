//! For whom a graph is asked.

use std::sync::Arc;

use oleaph_client::Shards;
use oleaph_crypto::Principal;
use oleaph_query::{Known, Queries};

/// For whom a graph is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Asker {
    /// The program itself, which the space is open to.
    Program,
    /// A user of it, who sees and does what they were granted: who they are,
    /// or `None` for one who did not sign in.
    User(Option<Principal>),
}

impl Asker {
    /// The queries of what `shards` hold, by the names that are `known`, asked
    /// for them.
    pub(crate) fn queries<'shards, S: Shards>(
        self,
        shards: &'shards S,
        known: &Arc<Known>,
    ) -> Queries<'shards, S> {
        let queries = Queries::knowing(shards, Arc::clone(known));
        match self {
            Self::Program => queries,
            Self::User(user) => queries.by(user),
        }
    }
}
