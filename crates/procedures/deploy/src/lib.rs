//! Puts an app and its files in place.
//!
//! Whatever built the app leaves it in a folder of one shape ([`Built`]), and
//! [`deploy`] puts what that holds at a [`Destination`]: first the files that
//! are not there yet, each also in Brotli where that is smaller and as what
//! changed since the versions before, and only then the app, so that no page
//! points to a file that is not there.

mod bucket;
mod built;
mod files;
mod name;
mod shape;

pub use bucket::{Bucket, Unrecorded};
pub use built::{Built, Unbuilt};
pub use files::Files;
pub use name::{FileName, Misnamed};

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;

use oleaph_objects::ObjectKey;
use oleaph_storage::{AppName, Debut, Digest, Edition, Editions};

/// The files of a version that take the place of others in the next one, by
/// what all of them are called.
pub type Families = BTreeMap<String, BTreeSet<FileName>>;

/// Where an app and its files go.
pub trait Destination: Sync {
    /// Why it did not do what it was asked.
    type Error: From<Unbuilt> + Send;

    /// Those of `keys` that it does not have.
    fn lacking(
        &self,
        keys: BTreeSet<ObjectKey>,
    ) -> impl Future<Output = Result<BTreeSet<ObjectKey>, Self::Error>> + Send;

    /// The files of the versions of `app` before, of which browsers may still
    /// have some.
    fn before(
        &self,
        app: &AppName,
    ) -> impl Future<Output = Result<Vec<Families>, Self::Error>> + Send;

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
    /// All that was put there for it: its files, and the smaller forms of
    /// them.
    pub keys: BTreeSet<ObjectKey>,
    /// Which of its files are versions of others.
    pub families: &'a Families,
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
    let (files, keys) = files::put(built, to, app).await?;
    let version = built.version((app, debut), keys)?;
    let edition = Edition::of(Digest::component(&version.body));
    let kept = to.place(version).await?;
    let removed = to.tidy(app, &kept).await?;
    Ok(Deployed {
        edition,
        files,
        removed,
    })
}

#[cfg(test)]
mod tests;
