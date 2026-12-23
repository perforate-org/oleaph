//! The vertices that parts of transactions not decided yet add.
//!
//! A call that runs away from the graph says what number a vertex it adds
//! has, and its reply or its keys may tell it. A partition numbers its nodes
//! in turn, the ghosts among them, so a number kept only in mind would be
//! taken by the next edge to come. So a partition adds the node as it
//! prepares the part: a ghost of no vertex, which no read and no edge takes
//! for a vertex. It becomes one as the part commits, and is removed if it
//! does not; its number is then no vertex's.

use lara_graph::memory::Memory;
use lara_graph::{Error, Graph, NodeId};

use super::{GHOST, STANDS_FOR};

/// Keeps the next number of `graph`.
///
/// # Errors
///
/// When it has no room.
pub(super) fn reserve<M: Memory>(graph: &mut Graph<M>) -> Result<(), Error> {
    let node = graph.add_node()?;
    graph.add_node_label(node, GHOST).map(drop)
}

/// Makes `node` of `graph`, a number kept, a vertex with no labels.
///
/// # Errors
///
/// [`Error::UnknownNode`] when it is not kept.
pub(super) fn fill<M: Memory>(graph: &mut Graph<M>, node: NodeId) -> Result<(), Error> {
    check(graph, node)?;
    graph.remove_node_label(node, GHOST).map(drop)
}

/// Gives up `node` of `graph`, a number kept.
///
/// # Errors
///
/// [`Error::UnknownNode`] when it is not kept.
pub(super) fn give_up<M: Memory>(graph: &mut Graph<M>, node: NodeId) -> Result<(), Error> {
    check(graph, node)?;
    graph.remove_node(node)
}

/// Checks that `node` of `graph` is a number kept: a ghost of no vertex.
fn check<M: Memory>(graph: &Graph<M>, node: NodeId) -> Result<(), Error> {
    if graph.has_node_label(node, GHOST)? && graph.property(node, STANDS_FOR)?.is_none() {
        Ok(())
    } else {
        Err(Error::UnknownNode)
    }
}
