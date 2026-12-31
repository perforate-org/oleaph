//! What is asked, for whom, and by what names.

use std::sync::Arc;

use oleaph_client::{Client, Shards};
use oleaph_crypto::Principal;
use oleaph_doors::Load;
use oleaph_net::{Wall, Way};
use oleaph_query::{Known, Queries, Room};

/// What a cluster is asked through.
pub(crate) type Reached = Arc<Client<Way, Wall>>;

/// The names that queries have read, and what those take their memory of.
#[derive(Debug, Clone)]
pub(crate) struct Names {
    known: Arc<Known>,
    memory: Memory,
}

/// Whose memory queries take.
#[derive(Debug, Clone, Copy)]
enum Memory {
    /// The program's own.
    Own,
    /// That of a node, which others are answered with too.
    Shared,
}

impl Names {
    /// None yet, for a program's own queries.
    pub(crate) fn own() -> Self {
        Self {
            known: Arc::new(Known::nothing()),
            memory: Memory::Own,
        }
    }

    /// Those that are `known`, for the queries that a node answers for others.
    pub(crate) fn shared(known: Known) -> Self {
        Self {
            known: Arc::new(known),
            memory: Memory::Shared,
        }
    }

    /// The queries of what `shards` hold, by these names.
    pub(crate) fn queries<'shards, S: Shards>(&self, shards: &'shards S) -> Queries<'shards, S> {
        let queries = Queries::knowing(shards, Arc::clone(&self.known));
        match self.memory {
            Memory::Own => queries,
            Memory::Shared => queries.in_room(Room::sharing(Load::from(None))),
        }
    }
}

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
    /// The queries of what `shards` hold, by `names`, asked for them.
    pub(crate) fn queries<'shards, S: Shards>(
        self,
        shards: &'shards S,
        names: &Names,
    ) -> Queries<'shards, S> {
        let queries = names.queries(shards);
        match self {
            Self::Program => queries,
            Self::User(user) => queries.by(user),
        }
    }
}
