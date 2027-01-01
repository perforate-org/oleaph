//! Oleaph DB procedures in Rust.
//!
//! A procedure runs inside the database, as a shard applies a call: on
//! every replica alike, on the keys under the prefixes the call declares,
//! and its writes apply together or, when it fails, not at all. This
//! crate builds one into a Wasm component of the `oleaph:db` world.
//!
//! It reads and writes the same [`Map`]s a client does, laid out as
//! `oleaph-data` says, so what one writes the other reads. A procedure
//! is a [`Query`], which only reads, or an [`Update`], which also writes;
//! a call that may not write is refused every write.
//!
//! ```no_run
//! use oleaph_procedure::{Call, Failed, Map, Procedures};
//!
//! struct Game;
//!
//! fn stamina() -> Map<String, i64> {
//!     Map::named("stamina")
//! }
//!
//! impl Procedures for Game {
//!     fn call(mut call: Call) -> Result<Vec<u8>, Failed> {
//!         let player = call.text(0)?;
//!         match call.name() {
//!             // Spends 10 stamina when the player has that much.
//!             "spend" => {
//!                 let mut update = call.update();
//!                 let left = update.get(&stamina(), &player)?.unwrap_or(0);
//!                 if left < 10 {
//!                     return Err(Failed::with("not enough stamina"));
//!                 }
//!                 Ok(update.add(&stamina(), &player, -10)?.to_string().into_bytes())
//!             }
//!             _ => Err(Failed::with("no such procedure")),
//!         }
//!     }
//! }
//!
//! oleaph_procedure::procedures!(Game);
//! ```
//!
//! Build it for `wasm32-unknown-unknown` as a `cdylib`, and make the
//! module a component with `wasm-tools component new`.
//!
//! # Sets, cells, journals, queues, limits, volumes and types of an app's own
//!
//! A [`Set`] is whether something is there and a [`Cell`] is one value. A
//! [`Journal`] is records that are only ever added, a [`Queue`] is values in
//! line, a [`Limit`] is how often something may be done, and a [`Volume`] is
//! bytes that an app lays out itself. `of` gives one of each for every key:
//! `likes.of(&post)`. An app makes types of its own of these with
//! [`Structure`]. The feature `testing` has a database in memory for its tests.
//!
//! # The graph
//!
//! A procedure reads and changes the space's graph through
//! [`Query::graph`] and [`Update::graph`], under the names a client's
//! typed graph has, once an operator grants its app `read-graph` or
//! `write-graph`:
//!
//! ```no_run
//! use oleaph_procedure::{Call, EdgeLabel, Failed, Map, NodeId, NodeLabel, Property};
//!
//! const PLAYER: NodeLabel = NodeLabel::new(0);
//! const FRIEND: EdgeLabel = EdgeLabel::new(0);
//! const LEVEL: Property<u32> = Property::new(0);
//!
//! /// Adds a player, a friend of the one who invited them.
//! fn invited(call: &mut Call, by: NodeId, name: &String) -> Result<NodeId, Failed> {
//!     let mut update = call.update();
//!     let mut graph = update.graph();
//!     let player = graph.add_node_near(&[by], &[PLAYER])?;
//!     graph.set_property(player, LEVEL, 1)?;
//!     graph.add_edge(by, player, FRIEND)?;
//!     update.put(&Map::named("name"), &player, name)?;
//!     Ok(player)
//! }
//! ```
//!
//! [`Graph::sub_graph`] and [`GraphMut::sub_graph`] give a part of it, which is
//! a graph too, in which nothing else is there:
//!
//! ```no_run
//! use oleaph_procedure::{EdgeLabel, Graph, NodeLabel, Property, SubGraph};
//!
//! const PLAYER: NodeLabel = NodeLabel::new(0);
//! const FRIEND: EdgeLabel = EdgeLabel::new(0);
//! const LEVEL: Property<u32> = Property::new(0);
//!
//! /// The players of level 10 or more, and who are friends of these.
//! fn veterans<'call>(graph: &Graph<'call>) -> Graph<'call> {
//!     let players = SubGraph::default().nodes_where(PLAYER, LEVEL, |level| level >= 10);
//!     graph.sub_graph(players.edges(FRIEND))
//! }
//! ```
//!
//! A call runs on the shard that holds its keys. One that reaches for a
//! node of another runs again, across both, and does the same there. A
//! timer, a message and an outcall's answer start calls that stay on their
//! shard, and write nothing once they reach for a node of another.
//!
//! With the feature `gql`, a procedure also asks the graph a query of the
//! language GQL, by the names the space gave its labels and properties:
//!
//! ```ignore
//! let answer = call.query().gql(
//!     "MATCH (p:Player {name: $name})-[:FRIEND]->(f) RETURN f.name AS name",
//!     [("name", "ann".into())],
//! )?;
//! ```
//!
//! [`Query::sql`] asks the same graph in SQL, in which each label is a table:
//!
//! ```ignore
//! let young = call.query().sql("SELECT name FROM player WHERE age < $1", [30_i64.into()])?;
//! ```
//!
//! Both see what the call changed before. A [`Statement`](gql::Statement) asks
//! or changes one thing without a word of either, by the same names:
//!
//! ```ignore
//! let friend = "FRIEND".parse()?;
//! update.ask(&Statement::add_edge([ann, bob], &friend, &BTreeMap::new()))?;
//! ```
//!
//! [`Update::graph`] goes by the numbers that a program chose, below 32,768. It
//! is refused ([`Refusal::Reserved`]) a change to what goes by a name, whose
//! records and indexes queries and statements keep. A node that it removes
//! takes all of its own with it.
//!
//! # Search
//!
//! Where an operator made the space searchable, a procedure or a handler
//! that only reads searches the values of its app's maps with
//! [`Query::search`]: by their words, and by their meaning on a node that has
//! a model. It is answered as if the map had no keys but those asked for, so
//! an app may search what one of its users keeps and tell them nothing of
//! the others:
//!
//! ```ignore
//! let theirs = (account, 0)..=(account, u64::MAX);
//! let hits = handling().search(&notes(), "green tea", &theirs, 20)?;
//! ```
//!
//! # Logs
//!
//! What a call says through the crate [`log`] is kept on the nodes that ran
//! it, at the level it was said at, for `oleaph logs` and the console. With
//! values beside the message the line is JSON, to be searched by them
//! (`oleaph logs shop --where user=5`):
//!
//! ```no_run
//! use oleaph_procedure::log::{debug, warn};
//!
//! debug!("asked for the cart");
//! warn!(user = 5, left = 0; "sold out");
//! ```
//!
//! With the feature `tracing`, so is what it says through the crate `tracing`,
//! with the values of the spans that it is in. The line below tells of the
//! `user` too, and of the spans as `buy:pay`:
//!
//! ```no_run
//! # #[cfg(feature = "tracing")] {
//! let _buy = tracing::info_span!("buy", user = 5).entered();
//! let _pay = tracing::info_span!("pay", order = 71).entered();
//! tracing::warn!(left = 0, "sold out");
//! # }
//! ```
//!
//! An app says it from the moment that it has its [`Call`], or first asks for
//! [`handling`]. What it says at `trace` is not kept.
//!
//! # An HTTP handler
//!
//! An app may answer HTTP requests instead, with any framework that
//! exports `wasi:http/incoming-handler`. The database gives it every
//! request under `/<space>/<app>/` and asks for the rest of the path;
//! the header `x-forwarded-prefix` says where it is mounted,
//! `/<space>/<app>`, for the links of a page it serves.
//! The handler reads and writes the same maps through [`handling`]. A
//! `GET` or `HEAD` only reads. With axum, through `wstd-axum`:
//!
//! ```ignore
//! use axum::Router;
//! use axum::routing::get;
//! use oleaph_procedure::{Map, handling};
//!
//! fn visits() -> Map<String, i64> {
//!     Map::named("visits")
//! }
//!
//! #[wstd_axum::http_server]
//! fn main() -> Router {
//!     Router::new().route(
//!         "/hello/{name}",
//!         axum::routing::post(|axum::extract::Path(name): axum::extract::Path<String>| async move {
//!             let seen = handling().add(&visits(), &name, 1).unwrap_or_default();
//!             format!("hello {name}, visit {seen}")
//!         }),
//!     )
//! }
//! ```
//!
//! Build it for `wasm32-wasip2` as a binary: the target makes it a
//! component. A handler runs as a procedure does, so the following hold:
//! - Its clocks stand still at the moment the request runs, and waiting
//!   on them fails.
//! - Its randomness is the same on every replica.
//! - It cannot make HTTP requests itself.
//! - None of its writes apply when it answers a server error (a status of
//!   500 to 599), as when it traps: an error that comes up halfway leaves
//!   nothing half done. Any other answer keeps them.
//! - What it calls out, sends or sets a timer for answers to a procedure
//!   of the app ([`Procedures`]), which is also where an [`Every`] job runs.

mod area;
mod call;
mod card;
mod error;
mod graph;
mod kept;
mod outcall;
mod said;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[doc(hidden)]
#[expect(
    clippy::exhaustive_enums,
    clippy::exhaustive_structs,
    clippy::mem_forget,
    clippy::same_length_and_capacity,
    clippy::too_many_arguments,
    reason = "wit-bindgen generates this code, which lends and takes back the guest's memory"
)]
pub mod __bindings {
    wit_bindgen::generate!({
        path: "../wasm/wit",
        world: "keeping-procedures",
        pub_export_macro: true,
        export_macro_name: "__export",
        default_bindings_module: "oleaph_procedure::__bindings",
    });
}

pub use area::place::{Placed, Shared};
pub use area::search::Hit;
pub use call::caller::{Caller, Principal};
pub use call::word::{NotGiven, Word, WordId};
#[cfg(feature = "gql")]
pub use call::{Cached, ForCaller};
pub use call::{Call, Query, Update, handling};
pub use card::{Card, Kind, RequestLimit};
pub use error::{Error, Failed, Refusal};
#[cfg(feature = "gql")]
pub use graph::gql;
pub use graph::{Graph, GraphMut, SubGraph};
pub use kept::cache::{Cache, Caches};
pub use kept::cell::Cell;
pub use kept::data::changes::Changing;
pub use kept::data::migrations::{Migrations, Visited};
pub use kept::data::setup::Setup;
pub use kept::data::structure::{Structure, Structures};
pub use kept::every::{Due, Every};
pub use kept::limit::{Limit, Taken};
pub use kept::objects::{Bucket, Fault, Object, Upload, Voucher, When};
pub use kept::records::journal::Journal;
pub use kept::records::queue::Queue;
pub use kept::scope::Scope;
pub use kept::set::Set;
pub use kept::volume::Volume;
pub use lara_graph::{Direction, EdgeLabel, NodeLabel, Property, Value as GraphValue, ValueKind};
pub use log;
pub use oleaph_data::{
    Counter, Key, KeyPart, KeyReader, Malformed, Map, NodeId, Range, Raw, ScopeKey, ScopePart,
    Value,
};
pub use outcall::{
    Answer, Fired, Message, Method, Reply, Request, Response, Returned, Timer, Unanswered,
};
pub use said::Said;

/// A component's procedures: each call runs [`Procedures::call`] in a new
/// instance, so it keeps nothing between calls but what it writes.
pub trait Procedures {
    /// Runs the procedure `call` names: its reply, or why it failed, and
    /// then none of its writes apply.
    ///
    /// # Errors
    ///
    /// Whatever it fails with, which the caller gets as the call's error.
    fn call(call: Call) -> Result<Vec<u8>, Failed>;

    /// What the app does once, before its first call: nothing unless it says.
    #[must_use]
    fn setup() -> Option<Setup> {
        None
    }

    /// How the data that the app keeps changed since its first version: not
    /// at all unless it says. See [`Migrations`].
    #[must_use]
    fn migrations() -> Migrations {
        Migrations::new()
    }

    /// The caches of the app: none unless it names them. See [`Cache`].
    #[must_use]
    fn caches() -> Caches {
        Caches::new()
    }

    /// How often each may ask the app for something over HTTP: as often as
    /// they like unless it says.
    #[must_use]
    fn limits() -> Vec<RequestLimit> {
        Vec::new()
    }

    /// The cards of the procedures a question may be answered by: none
    /// unless it names some.
    #[must_use]
    fn catalog() -> Vec<Card> {
        Vec::new()
    }
}

/// Exports `$procedures`, a type that implements [`Procedures`], as the
/// component's procedures. A component exports one.
#[macro_export]
macro_rules! procedures {
    ($procedures:ty) => {
        #[doc(hidden)]
        struct __OleaphProcedures;

        impl $crate::__bindings::Guest for __OleaphProcedures {
            fn call(
                name: ::std::string::String,
                prefixes: ::std::vec::Vec<::std::vec::Vec<u8>>,
                args: ::std::vec::Vec<::std::vec::Vec<u8>>,
            ) -> ::std::result::Result<::std::vec::Vec<u8>, ::std::vec::Vec<u8>> {
                let procedures = |call| {
                    $crate::Setup::__call(
                        <$procedures as $crate::Procedures>::setup(),
                        call,
                        <$procedures as $crate::Procedures>::call,
                    )
                };
                let procedures =
                    |call| <$procedures as $crate::Procedures>::caches().__call(call, procedures);
                <$procedures as $crate::Procedures>::migrations()
                    .__call($crate::Call::__new(name, prefixes, args), procedures)
                    .map_err($crate::Failed::into_bytes)
            }

            fn catalog() -> ::std::vec::Vec<$crate::__bindings::oleaph::db::cards::Card> {
                let cards = $crate::Setup::__cards(
                    <$procedures as $crate::Procedures>::setup(),
                    <$procedures as $crate::Procedures>::catalog(),
                );
                let cards = $crate::RequestLimit::__cards(
                    &<$procedures as $crate::Procedures>::limits(),
                    cards,
                );
                <$procedures as $crate::Procedures>::migrations()
                    .__cards(cards)
                    .into_iter()
                    .map($crate::Card::__into_inner)
                    .collect()
            }
        }

        $crate::__bindings::__export!(__OleaphProcedures);
    };
}
