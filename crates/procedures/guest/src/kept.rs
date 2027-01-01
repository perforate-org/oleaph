//! What an app keeps besides maps, each reached through a call: sets, cells,
//! volumes, journals, queues, limits, structures of its own, objects in buckets, words on who signed in, and jobs that run
//! every so often; and how what it keeps is set up, and changed later.

pub(crate) mod cache;
pub(crate) mod cell;
pub(crate) mod every;
pub(crate) mod limit;
pub(crate) mod migrations;
pub(crate) mod objects;
pub(crate) mod records;
pub(crate) mod scope;
pub(crate) mod set;
pub(crate) mod setup;
pub(crate) mod volume;
pub(crate) mod word;
