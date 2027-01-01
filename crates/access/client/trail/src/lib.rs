//! What a space changes, in the order it does, of all its shards.
//!
//! Each replica of a shard keeps what each version changed while the space has
//! it do so ([`oleaph_feed`]), and knows of a moment up to which nothing more
//! commits there. A [`Follower`] asks every shard, and tells of what committed
//! up to the earliest of those moments: a transaction across shards commits at
//! one moment on all of them, so it is told of whole.
//!
//! A shard that is split tells what it changed before, and the new one what it
//! did since. Each answer says what the shard is by the end of the time it
//! is of, so a [`Follower`] that knows an older one learns of the others before
//! it tells of any of that time. That is `specs/changes/changes.qnt`.
//!
//! A [`Trail`] tells first what the space holds, for whoever has nothing yet.

mod follower;
mod shown;
mod trail;

pub use follower::{Error, Follower, Moment};
pub use shown::Shown;
pub use trail::{Known, Trail};

#[cfg(test)]
mod tests;
