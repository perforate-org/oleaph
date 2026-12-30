//! What the apps of a space ask of a daemon (`specs/mailbox`).

mod arrived;
mod courier;
mod mailbox;

pub use self::courier::{Courier, Outbox, Round, Told};
pub use self::mailbox::{Letter, OleaphMailbox};
pub(crate) use self::mailbox::{Waiting, ended};
