//! Where the documents go.

use std::future::Future;

/// What keeps the documents of a followed table. Nothing else changes
/// them.
///
/// What it was told to do is there after a crash once it answers. An error
/// is what it says of itself; the same is asked again later.
pub trait Sink: Send + Sync {
    /// The record that was last [saved](Self::save), if any.
    fn load(&self) -> impl Future<Output = Result<Option<String>, String>> + Send;

    /// Keeps `record`, by which the table is followed on after a restart.
    fn save(&self, record: String) -> impl Future<Output = Result<(), String>> + Send;

    /// The documents called `ids`, in this order, as they were given.
    fn stored(
        &self,
        ids: Vec<String>,
    ) -> impl Future<Output = Result<Vec<Option<String>>, String>> + Send;

    /// Keeps the document of each of `changes` under its id, or removes what
    /// is there where it has none. Tells how many it cannot keep, as they
    /// are called or are; under such an id there is nothing afterwards.
    fn apply(
        &self,
        changes: Vec<(String, Option<String>)>,
    ) -> impl Future<Output = Result<u64, String>> + Send;

    /// Some of the ids there are, from the first after `after` on in its own
    /// order; none after the last.
    fn ids(
        &self,
        after: Option<String>,
    ) -> impl Future<Output = Result<Vec<String>, String>> + Send;

    /// Removes every document.
    fn clear(&self) -> impl Future<Output = Result<(), String>> + Send;
}
