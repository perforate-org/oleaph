//! The folder that a build leaves.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use oleaph_objects::{BucketName, Catalog, Store};
use oleaph_storage::{AppName, Digest, Edition};
use serde::Deserialize;

use crate::Destination;
use crate::bucket::{Bucket, Unrecorded};
use crate::contents::{Contents, Families};
use crate::name::{FileName, Misnamed};
use crate::shape::{BACK, Shape};

/// The one shape of the folder there is so far.
const FORMAT: u32 = 1;

/// Why a folder is not one that a build left.
#[derive(Debug, thiserror::Error)]
#[error("{}: {why}", at.display())]
pub struct Unbuilt {
    at: PathBuf,
    why: io::Error,
}

impl Unbuilt {
    fn new(at: &Path, why: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self {
            at: at.to_owned(),
            why: io::Error::other(why),
        }
    }
}

/// The files of a build are for another bucket than the one they may go to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the build's files are for the bucket {0}")]
pub struct Misplaced(BucketName);

/// What `app.json` says.
#[derive(Debug, Deserialize)]
struct Manifest {
    format: u32,
    bucket: Option<String>,
    #[serde(default)]
    families: Families,
}

/// What a build left in a folder, for [`deploy`](crate::deploy):
///
/// - `app.wasm`: the app.
/// - `files/<name>`: the files that Oleaph Storage is to keep, if there are
///   any, each named as a [`FileName`] is.
/// - `app.json`: `{"format": 1, "bucket": "site", "families": {"/page.*.js":
///   ["<name>"]}}`. The bucket is the one that the app answers from, which one
///   with files needs. The families say which files take the place of others in
///   the next version, by a name that stays: browsers that have the older one
///   are sent what changed. They may be left out.
///
/// It is read as what someone else may have made: every file must hold what its
/// name says, no link is followed, and nothing else may lie there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    folder: PathBuf,
    bucket: Option<BucketName>,
    contents: Contents,
}

impl Built {
    /// What lies in `folder`.
    ///
    /// # Errors
    ///
    /// When it is not such a folder, or a file does not hold what its name
    /// says.
    pub fn open(folder: impl Into<PathBuf>) -> Result<Self, Unbuilt> {
        let folder = folder.into();
        let at = folder.join("app.json");
        let Manifest {
            format,
            bucket,
            families,
        } = serde_json::from_slice(&plain(&at)?).map_err(|error| Unbuilt::new(&at, error))?;
        if format != FORMAT {
            let why = format!("it is of format {format}, and this `oleaph` reads {FORMAT}");
            return Err(Unbuilt::new(&at, why));
        }
        let bucket = bucket
            .map(|name| name.parse())
            .transpose()
            .map_err(|error: oleaph_objects::BadBucketName| Unbuilt::new(&at, error))?;
        let names = named(&folder.join("files"))?;
        if bucket.is_none() && !names.is_empty() {
            return Err(Unbuilt::new(&at, "it names no bucket for the files"));
        }
        let contents = Contents::new(names, families).map_err(|error| Unbuilt::new(&at, error))?;
        let built = Self {
            folder,
            bucket,
            contents,
        };
        for name in built.contents.names() {
            let _whole = built.file(name)?;
        }
        Ok(built)
    }

    /// The bucket that the app answers from, among those of `catalog`, made if
    /// it is not there: none if the app has no files.
    ///
    /// # Errors
    ///
    /// Those of [`Bucket::open`].
    pub async fn bucket<S: Store>(
        &self,
        catalog: Catalog<S>,
    ) -> Result<Option<Bucket<S>>, Unrecorded> {
        match &self.bucket {
            Some(name) => Ok(Some(Bucket::open(catalog, name.clone()).await?)),
            None => Ok(None),
        }
    }

    /// That its files may go to the bucket `given`, if there is one: without
    /// files it needs none.
    ///
    /// # Errors
    ///
    /// When the app answers from another.
    pub fn suits(&self, given: Option<&BucketName>) -> Result<(), Misplaced> {
        match &self.bucket {
            Some(own) if !self.contents.names().is_empty() && given != Some(own) => {
                Err(Misplaced(own.clone()))
            }
            _ => Ok(()),
        }
    }

    /// The list of its files as JSON, which reads as [`Contents`].
    ///
    /// # Errors
    ///
    /// None that is known: it is of names alone.
    pub fn list(&self) -> Result<Vec<u8>, Unbuilt> {
        serde_json::to_vec(&self.contents).map_err(|error| Unbuilt::new(&self.folder, error))
    }

    /// What names the app's body.
    ///
    /// # Errors
    ///
    /// When it is not there any more.
    pub fn digest(&self) -> Result<Digest, Unbuilt> {
        Ok(Digest::component(&self.body()?))
    }

    /// The app's body.
    ///
    /// # Errors
    ///
    /// When it is not there any more.
    pub fn body(&self) -> Result<Vec<u8>, Unbuilt> {
        plain(&self.folder.join("app.wasm"))
    }

    /// Notes at `to` which files it has, as the version `edition` of `app`: the
    /// forms that each of them may be in there. Without files there is nothing
    /// to note.
    pub(crate) async fn announce<D: Destination>(
        &self,
        to: &D,
        (app, edition): (&AppName, Edition),
    ) -> Result<BTreeMap<FileName, Vec<Shape>>, D::Error> {
        if self.contents.names().is_empty() {
            return Ok(BTreeMap::new());
        }
        let shapes = self.shapes(&to.before(app).await?);
        to.record(app, edition, &self.contents).await?;
        Ok(shapes)
    }

    /// The forms that each file may be in, `before` being the files of the
    /// versions before, the last one last.
    fn shapes(&self, before: &[Families]) -> BTreeMap<FileName, Vec<Shape>> {
        let mut olders: BTreeMap<&FileName, BTreeSet<&FileName>> = BTreeMap::new();
        for (family, names) in self.contents.families() {
            let last = before.iter().rev().take(BACK);
            let older = last.filter_map(|one| one.get(family)).flatten();
            let older: BTreeSet<&FileName> = older.collect();
            for name in names {
                let others = older.iter().copied().filter(|older| *older != name);
                olders.entry(name).or_default().extend(others);
            }
        }
        let names = self.contents.names().iter();
        names
            .map(|name| {
                let olders = olders.remove(name).unwrap_or_default();
                (name.clone(), Shape::all(name, olders))
            })
            .collect()
    }

    /// The file `name`, which is as its name says.
    pub(crate) fn file(&self, name: &FileName) -> Result<Vec<u8>, Unbuilt> {
        let at = self.folder.join("files").join(name.to_string());
        let body = plain(&at)?;
        if name.names(&body) {
            Ok(body)
        } else {
            Err(Unbuilt::new(&at, "it does not hold what its name says"))
        }
    }
}

/// The bytes of the file at `at`, which is no link.
fn plain(at: &Path) -> Result<Vec<u8>, Unbuilt> {
    let read = || {
        if at.symlink_metadata()?.is_file() {
            std::fs::read(at)
        } else {
            Err(io::Error::other("not a file"))
        }
    };
    read().map_err(|error| Unbuilt::new(at, error))
}

/// The names of the files in the directory `at`: none if it is not there.
fn named(at: &Path) -> Result<BTreeSet<FileName>, Unbuilt> {
    let unread = |error: io::Error| Unbuilt::new(at, error);
    match at.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(unread(error)),
        Ok(there) if !there.is_dir() => return Err(Unbuilt::new(at, "not a directory")),
        Ok(_) => {}
    }
    std::fs::read_dir(at)
        .map_err(unread)?
        .map(|entry| {
            let entry = entry.map_err(unread)?;
            let name = entry.file_name();
            let name = name.to_str().ok_or(Misnamed).and_then(str::parse);
            name.map_err(|error| Unbuilt::new(&entry.path(), error))
        })
        .collect()
}
