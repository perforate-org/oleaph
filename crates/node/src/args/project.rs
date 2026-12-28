//! What a project has done with its app from its own folder or its own
//! machines, as a command line names it: putting versions of it, and saying
//! whose jobs may.

pub mod deploying;
pub mod job;
pub(crate) mod keyed;
pub mod linking;
pub mod publishing;
pub(crate) mod settings;
pub mod steering;

pub use settings::Unsettled;
