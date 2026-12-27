//! What a node tells the others of itself.

use std::fmt;

/// What sees how this node fares, for the other nodes that ask.
pub trait Telling: Send + Sync + fmt::Debug {
    /// How it fares now, in a form that whoever asks knows to read: this
    /// crate only carries it. It waits for no other node.
    fn tell(&self) -> Vec<u8>;
}
