//! Oleaph DB's native graph: the vertices and edges a shard holds, beside
//! its keys.
//!
//! A space's graph is cut into virtual graph partitions ([`Vgp`]),
//! each one [`lara_graph::Graph`], which a shard holds whole. A vertex is
//! named by its partition and its node there ([`GlobalVertexId`]), so the
//! name is the node's own number and never changes. An edge between two
//! partitions is an edge in each, to a ghost that stands for the other end
//! ([`GHOST`]).
//!
//! Replicas change their partitions only by [`Partitions::apply`], one
//! [`Change`] at a time, in the order their log gives.
//!
//! ```
//! use lara_graph::{Direction, EdgeLabel};
//! use oleaph_graph::{Applied, Change, Ends, Partitions, Vgp};
//!
//! const FOLLOWS: EdgeLabel = EdgeLabel::new(0);
//!
//! // A change holds the partitions it names, empty, if they are not yet.
//! let mut partitions: Partitions = Partitions::default();
//! let add = |vgp| Change::AddNode { vgp: Vgp::new(vgp), labels: Vec::new() };
//! let (Applied::Added(alice), Applied::Added(bob)) =
//!     (partitions.apply(&add(1))?, partitions.apply(&add(2))?)
//! else {
//!     unreachable!("a node change adds a vertex");
//! };
//! partitions.apply(&Change::AddEdge(Ends::new(alice, FOLLOWS, bob)))?;
//! assert_eq!(partitions.neighbors(alice, FOLLOWS, Direction::Outgoing)?, [bob]);
//! assert_eq!(partitions.neighbors(bob, FOLLOWS, Direction::Incoming)?, [alice]);
//! # Ok::<(), oleaph_graph::Error>(())
//! ```

#![cfg_attr(
    not(feature = "replica"),
    expect(
        dead_code,
        reason = "only the stored graph of a replica uses some of it"
    )
)]

mod ask;
mod change;
pub mod found;
mod id;
mod intent;
mod partitions;
mod read;
mod refusal;
mod removal;
#[cfg(feature = "replica")]
mod roots;
mod value;

pub use ask::{
    AnyRead, Ask, Degree, EdgesBetween, EdgesDirected, Incident, NodeLabels, PropertiesOf,
    PropertyOf,
};
pub use change::deed::Deed;
pub use change::intents::EdgeIntents;

pub use change::place::{Opening, Place};
pub use change::row::Row;
pub use change::seen::Sightings;
pub use change::spot::{Spot, Spots};
pub use change::{Change, TooManyLabels};
pub use found::{Fans, Finding, Found, TooMany};
pub use id::{Ends, FIRST_NAMED, GlobalVertexId, Step, Tract, Vgp, is_named};
pub use intent::EdgeIntent;
pub use partitions::apart::Apart;
pub use partitions::apart::answer::Answer;
pub use partitions::apart::gathered::Gathered;
pub use partitions::apart::made::Made;
pub use partitions::apart::past::Past;
pub use partitions::chunks::{Assembly, CHUNK_PAGES, Keeping, Mark, Taken};
pub use partitions::draft::{Draft, Drafted, Touched};
#[cfg(feature = "replica")]
pub use partitions::memory::Swap;
pub use partitions::memory::{PAGE, SharedMemory};
pub use partitions::sheet::{Checking, Layer, Sheet};
#[cfg(feature = "replica")]
pub use partitions::stored::{
    Checkpointed, Freezing, REGION_PAGES, Staged, Staging, Stored, StoredError, Written,
};
pub use partitions::tract::afresh::Writing;
pub use partitions::{Applied, Effect, Error, GHOST, Labeled, Partitions, Removed};
pub use read::{Common, GraphRead, Neighbors, Roster};
pub use refusal::{Failure, Refusal};
pub use removal::{MOST_EDGES, Removal};
#[cfg(feature = "replica")]
pub use roots::{Listed, Paged, Prints, Renewal, Roots, Unpaged, Unrenewed, patch, patched};
pub use value::{
    AnyProperty, AtEdge, Bounds, EdgeType, EdgeValue, Keeper, PropertyType, PropertyValue,
    UnderProperty, Unkept, ValueType,
};
