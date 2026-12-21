//! OleaphDB's native graph: the vertices and edges a shard holds, beside
//! its keys.
//!
//! A namespace's graph is cut into virtual graph partitions ([`Vgp`]),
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
//! let mut partitions = Partitions::default();
//! partitions.hold_new(Vgp::new(1))?;
//! partitions.hold_new(Vgp::new(2))?;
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

mod change;
mod id;
mod memory;
mod partitions;

pub use change::{Change, Ends, TooManyLabels};
pub use id::{GlobalVertexId, Vgp};
pub use memory::{PAGE, SharedMemory};
pub use partitions::{Applied, Error, GHOST, Partitions, Removed};
