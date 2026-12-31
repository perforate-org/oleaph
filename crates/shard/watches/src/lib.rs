//! What a shard watches for nodes that keep answers up to date.
//!
//! A node that shows an answer for as long as someone looks at it has to
//! learn when it may be another. The leader of each shard that the question
//! went to notes what it read there ([`Reads`]) and *watches* it: whatever it
//! applies from then on is compared with what is watched, and the first write
//! to some of it is told to the node, once ([`Watches`]). The node then asks
//! the question again. That is `specs/live/live.qnt`.
//!
//! None of it is state that replicas agree on, or that outlives a replica. A
//! node learns by the [`Reign`] that a replica tells each time that it no longer
//! watches what it was asked to, and takes all of that to have changed.

mod index;
mod reads;
mod recent;
mod stretch;
mod watches;

pub use reads::{Reads, Recorded, Recorder};
pub use watches::{
    Heard, Holder, Noting, Number, Placed, Reign, Seen, Watched, Watches, Word, Words,
};

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_storage::{End, Span};
    use proptest::collection::vec;
    use proptest::prelude::*;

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
