//! The folder that a build leaves.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use oleaph_objects::{BucketName, Catalog, ObjectKey, Store};
use oleaph_storage::{AppName, Debut};
use serde::Deserialize;

use crate::bucket::{Bucket, Unrecorded};
use crate::name::{FileName, Misnamed};
use crate::shape::{BACK, Shape};
use crate::{Families, Version};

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
    names: BTreeSet<FileName>,
    families: Families,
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
            .map_err(|error: oleaph_objects::Misnamed| Unbuilt::new(&at, error))?;
        let names = named(&folder.join("files"))?;
        if bucket.is_none() && !names.is_empty() {
            return Err(Unbuilt::new(&at, "it names no bucket for the files"));
        }
        if let Some(name) = families
            .values()
            .flatten()
            .find(|name| !names.contains(name))
        {
            return Err(Unbuilt::new(
                &at,
                format!("it names {name}, which is not there"),
            ));
        }
        let built = Self {
            folder,
            bucket,
            names,
            families,
        };
        for name in &built.names {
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

    /// The names of its files, in order.
    #[must_use]
    pub const fn names(&self) -> &BTreeSet<FileName> {
        &self.names
    }

    /// Whether it is the app alone, without files.
    pub(crate) fn is_bare(&self) -> bool {
        self.names.is_empty()
    }

    /// The app as the version of `app` that is to come as `debut` says, all
    /// that is there for it being at `keys`.
    pub(crate) fn version<'a>(
        &'a self,
        (app, debut): (&'a AppName, Debut),
        keys: BTreeSet<ObjectKey>,
    ) -> Result<Version<'a>, Unbuilt> {
        Ok(Version {
            app,
            debut,
            body: plain(&self.folder.join("app.wasm"))?,
            keys,
            families: &self.families,
        })
    }

    /// The forms that each file may be in, `before` being the files of the
    /// versions before, the last one last.
    pub(crate) fn shapes(&self, before: &[Families]) -> BTreeMap<FileName, Vec<Shape>> {
        let mut olders: BTreeMap<&FileName, BTreeSet<&FileName>> = BTreeMap::new();
        for (family, names) in &self.families {
            let last = before.iter().rev().take(BACK);
            let older = last.filter_map(|one| one.get(family)).flatten();
            let older: BTreeSet<&FileName> = older.collect();
            for name in names {
                let others = older.iter().copied().filter(|older| *older != name);
                olders.entry(name).or_default().extend(others);
            }
        }
        let names = self.names.iter();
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
