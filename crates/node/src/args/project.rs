//! What a project has done with its app from its own folder or its own
//! machines, as a command line names it: putting versions of it, and having a
//! repository's jobs put them.

pub mod deploying;
pub mod following;
pub mod job;
pub(crate) mod keyed;
pub mod linking;
pub mod radicle;
pub(crate) mod settings;
mod unattended;

pub use settings::Unsettled;
