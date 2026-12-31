//! What the apps of a node print and come to, and what happens to the node,
//! kept on its disk for some days, and searched there.
//!
//! It is no part of any shard's state: each node keeps what it ran itself,
//! and none of it goes through the log of a shard. Nothing waits for the
//! disk either. A call hands its [`Entry`] to a thread that writes, and goes
//! on; when more comes than that thread writes, or than an app may have
//! kept, whole entries are dropped and counted. A crash of the process takes
//! the last second with it.
//!
//! ```text
//! <dir>/<space>/<app>/<hour>-<begun>    blocks, one after the other
//! <dir>/@node/<hour>-<begun>            those of the node itself
//! ```
//!
//! An hour is counted from the Unix epoch, and is that in which the calls in
//! the file began; `begun` is when the file was, later than any before it, so
//! that whoever reads on finds what is new. A block holds the entries of up to a second, or 256 KiB
//! of them, compressed, behind a summary that tells whether a search has to
//! read it: there is no index. Whole files are removed, the oldest first,
//! once they are too old or take too much room.

mod block;
mod entry;
mod files;
mod gauge;
mod journal;
mod limits;
mod lines;
mod moment;
mod owner;
mod query;
mod request;
mod tail;
mod writer;

pub use entry::{Effort, Entry, Fact, Outcome, Record, Records, Trigger, Work};
pub use journal::{Journal, wrong};
pub use limits::Limits;
pub use lines::{Level, Line, Lines, plain};
pub use moment::Moment;
pub use owner::{BadPlace, Owner, Place};
pub use query::{BadCondition, Condition, Found, Query};
pub use request::{BadRequestId, RequestId};
pub use tail::{Later, Position};
pub use writer::{Keeping, Logs};
