//! What a shard watches for nodes that keep answers up to date.
//!
//! A node that shows an answer for as long as someone looks at it has to
//! learn when it may be another. The leader of each shard that the question
//! went to notes what it read there ([`Reads`]) and *watches* it: whatever it
//! applies from then on is compared with what is watched, and the first write
//! to some of it is told to the node, once ([`Watches`]). The node then asks
//! the question again. That is `specs/live/live.qnt`.
//!
//! It also keeps results that calls worked out from what they read of the shard
//! ([`Shelf`]), and lets go of each in the step that changes something it was
//! made from, so that a call that finds one finds what working it out again
//! would come to. That
//! is `specs/results/results.qnt`. What makes room for others there is for a
//! [`Room`] to say, as it is wherever else such things are kept.
//!
//! And it holds keys for calls of apps that await the answer to a request which
//! cannot be taken back ([`Holds`]).
//!
//! None of it is state that replicas agree on, or that outlives a replica. A
//! node learns by the [`Reign`] that a replica tells each time that it no longer
//! watches what it was asked to, and takes all of that to have changed.

mod holds;
mod index;
mod reads;
mod recent;
mod results;
mod room;
mod shelf;
mod stretch;
mod underway;
mod watches;

pub use holds::{Claim, Flight, Holds, Patience};
pub use reads::{Reads, Recorded, Recorder};
pub use room::{Name, Room};
pub use shelf::Shelf;
pub use watches::{
    Heard, Holder, Noting, Number, Placed, Reign, Seen, Watched, Watches, Word, Words,
};

#[cfg(test)]
pub(crate) mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{GlobalVertexId, GraphRead, Spot, Spots, Vgp};
    use oleaph_storage::{End, Span};
    use proptest::collection::vec;
    use proptest::prelude::*;

    /// The spots that the labels of the vertex `node` are read at.
    pub(crate) fn labels(node: u32) -> Spots {
        let vertex = GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        Spot::read_by(&GraphRead::Labels(vertex)).unwrap()
    }

    /// Keys of few letters, so that many meet.
    pub(crate) fn key() -> impl Strategy<Value = Vec<u8>> {
        vec(0_u8..3, 0..4)
    }

    pub(crate) fn span() -> impl Strategy<Value = Span> {
        let other = proptest::option::weighted(0.8, key());
        (key(), other).prop_map(|(one, other)| {
            let (start, end) = match other {
                Some(other) if other != one => {
                    (one.clone().min(other.clone()), End::Before(one.max(other)))
                }
                _ => (one, End::Unbounded),
            };
            Span::new(start, end).unwrap()
        })
    }
}
