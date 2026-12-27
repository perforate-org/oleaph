//! Puts an app and its files in place.
//!
//! Whatever built the app leaves it in a folder of one shape ([`Built`]), and
//! [`deploy`] puts what that holds at a [`Destination`]: first which files the
//! version has, then those that are not there yet, each also in Brotli where
//! that is smaller and as what changed since the versions before, and only then
//! the app, so that no page points to a file that is not there.

mod bucket;
mod built;
mod contents;
mod files;
mod name;
mod off;
mod shape;

pub use bucket::{Bucket, Taken, Unrecorded};
pub use built::{Built, Misplaced, Unbuilt};
pub use contents::{Contents, Families, Stray};
pub use files::Files;
pub use name::{FileName, Misnamed};

use std::collections::BTreeSet;
use std::future::Future;

use oleaph_objects::ObjectKey;
use oleaph_storage::{AppName, Debut, Digest, Edition, Editions};

/// Where an app and its files go.
pub trait Destination: Sync {
    /// Why it did not do what it was asked.
    type Error: From<Unbuilt> + Send;

    /// The files of the versions of `app` before, of which browsers may still
    /// have some.
    fn before(
        &self,
        app: &AppName,
    ) -> impl Future<Output = Result<Vec<Families>, Self::Error>> + Send;

    /// Notes that the version `edition` of `app`, which is to come, has the
    /// files of `contents`, none of which it removes from then on.
    fn record(
        &self,
        app: &AppName,
        edition: Edition,
        contents: &Contents,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Those of `keys` that it does not have.
    fn lacking(
        &self,
        keys: BTreeSet<ObjectKey>,
    ) -> impl Future<Output = Result<BTreeSet<ObjectKey>, Self::Error>> + Send;

    /// The file `name`, if it is there.
    fn file(
        &self,
        name: &FileName,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Self::Error>> + Send;

    /// Keeps `body` at `key`. A file comes before the smaller forms of it,
    /// whose keys start with its name.
    fn keep(
        &self,
        key: &ObjectKey,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Puts `version` in place as its `debut` says, now that its files are
    /// there: the versions of the app that are kept from then on.
    fn place(
        &self,
        version: Version<'_>,
    ) -> impl Future<Output = Result<Editions, Self::Error>> + Send;

    /// Removes the files that no version of `app` which is kept has any more,
    /// `kept` being those that are: how many it removed. One that sees to it
    /// by itself has nothing to do here.
    fn tidy(
        &self,
        app: &AppName,
        kept: &Editions,
    ) -> impl Future<Output = Result<usize, Self::Error>> + Send;
}

/// A version of an app that is ready to be put in place.
#[derive(Debug)]
#[non_exhaustive]
pub struct Version<'a> {
    /// The app.
    pub app: &'a AppName,
    /// Whether it is to run, or to be tried beside the one that does.
    pub debut: Debut,
    /// Its body.
    pub body: Vec<u8>,
}

/// What [`deploy`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deployed {
    /// The version that was put in place.
    pub edition: Edition,
    /// How its files came to be there.
    pub files: Files,
    /// How many files, in all their forms, it removed of versions that are
    /// not kept.
    pub removed: usize,
}

/// Puts what `built` holds at `to` as `app`, to run or to be tried as `debut`
/// says.
///
/// # Errors
///
/// When the folder changed meanwhile, or `to` fails: the version that runs
/// is then the one before, unless it says otherwise.
pub async fn deploy<D: Destination>(
    built: &Built,
    to: &D,
    (app, debut): (&AppName, Debut),
) -> Result<Deployed, D::Error> {
    let body = built.body()?;
    let edition = Edition::of(Digest::component(&body));
    let files = files::put(built, to, (app, edition)).await?;
    let kept = to.place(Version { app, debut, body }).await?;
    let removed = to.tidy(app, &kept).await?;
    Ok(Deployed {
        edition,
        files,
        removed,
    })
}

#[cfg(test)]
mod tests;
