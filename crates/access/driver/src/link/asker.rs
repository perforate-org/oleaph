//! What is asked, for whom, and by what names.

use std::sync::Arc;

use oleaph_client::{Client, Shards};
use oleaph_crypto::Principal;
use oleaph_query::{Known, Queries, Room};
use oleaph_storage::Delivery;

use crate::ground::{Wall, Way};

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
    /// That of a node, which others are answered with too, a room of it each.
    Shared(fn() -> Room),
}

impl Names {
    /// None yet, for a program's own queries.
    pub(crate) fn own() -> Self {
        Self {
            known: Arc::new(Known::nothing()),
            memory: Memory::Own,
        }
    }

    /// Those that are `known`, for the queries that a node answers for others,
    /// each with the memory of one of the `rooms`.
    pub(crate) fn shared(known: Known, rooms: fn() -> Room) -> Self {
        Self {
            known: Arc::new(known),
            memory: Memory::Shared(rooms),
        }
    }

    /// The queries of what `shards` hold, by these names.
    pub(crate) fn queries<'shards, S: Shards>(&self, shards: &'shards S) -> Queries<'shards, S> {
        let queries = Queries::knowing(shards, Arc::clone(&self.known));
        match self.memory {
            Memory::Own => queries,
            Memory::Shared(rooms) => queries.in_room(rooms()),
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
    /// A user, whose request changes what it changes once, however often it
    /// comes.
    Once(Principal, Delivery),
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
            Self::Once(user, delivery) => queries.signed(user, delivery),
        }
    }
}

/// How a graph is asked: for whom, and with whose memory.
#[derive(Debug, Clone)]
pub(crate) struct Asking {
    asker: Asker,
    /// What the answers take their memory of, if it is one request's own.
    room: Option<Room>,
}

impl Asking {
    /// For `asker`, with the memory of any other.
    pub(crate) const fn of(asker: Asker) -> Self {
        Self { asker, room: None }
    }

    /// The same, with the memory of `room`.
    pub(crate) fn within(self, room: Room) -> Self {
        let room = Some(room);
        Self { room, ..self }
    }

    /// For whom.
    pub(crate) const fn asker(&self) -> Asker {
        self.asker
    }

    /// The same, for `asker`.
    pub(crate) fn by(&self, asker: Asker) -> Self {
        let room = self.room.clone();
        Self { asker, room }
    }

    /// The queries of what `shards` hold, by `names`, asked so.
    pub(crate) fn queries<'shards, S: Shards>(
        &self,
        shards: &'shards S,
        names: &Names,
    ) -> Queries<'shards, S> {
        let queries = self.asker.queries(shards, names);
        match &self.room {
            Some(room) => queries.in_room(room.clone()),
            None => queries,
        }
    }
}
