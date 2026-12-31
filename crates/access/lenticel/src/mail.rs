//! What the apps of a space ask of a daemon (`specs/mailbox`).

mod arrived;
mod courier;
mod fetcher;
mod home;
mod mailbox;
mod running;

pub use self::courier::{Courier, Outbox, Round, Told};
pub use self::fetcher::{Fetcher, Senders};
pub(crate) use self::home::Home;
pub use self::mailbox::{Letter, OleaphMailbox};
pub(crate) use self::mailbox::{Waiting, ended};
pub use self::running::Running;
pub(crate) use self::running::Runs;
