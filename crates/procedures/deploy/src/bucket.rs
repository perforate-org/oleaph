//! A bucket of Oleaph Storage that keeps the files of apps.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use oleaph_coding::{Since, is_packed};
use oleaph_objects::{
    BucketName, Catalog, Listing, Moment, ObjectKey, Refused, Store, Upload, When,
};
use oleaph_storage::{AppName, Edition, Editions};
use serde::{Deserialize, Serialize};

use crate::contents::{Contents, Families};
use crate::name::FileName;
use crate::off::off;
use crate::shape::Shape;

/// How long the files of a version that is not kept any more stay, for pages
/// that are open.
const STAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where a bucket says which files the versions put there have, each version
/// under a key of its own.
const RECORDS: &str = "versions/";

/// How many objects are read, or removed, at once.
const AT_ONCE: usize = 8;

/// Why a bucket did not do what it was asked.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unrecorded {
    /// The bucket failed.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// What it says of a version does not read: something else wrote it.
    #[error("the bucket's {at} is not what `oleaph deploy` wrote: {why}")]
    Illegible {
        /// Where it says so.
        at: ObjectKey,
        /// What is wrong with it.
        why: serde_json::Error,
    },
}

/// What a bucket did with what it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Taken {
    /// It keeps it.
    Kept,
    /// It is not what its key says, and the bucket does not keep it.
    Other,
    /// It is a form of a file that is not there, or of what changed since one
    /// that is not: the bucket cannot tell, and does not keep it.
    Early,
}

/// A version whose files a bucket has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    contents: Contents,
    /// When it was put there last, in milliseconds since 1970.
    recorded: u64,
    /// When it was first found to be kept no longer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<u64>,
}

/// Where the records of the versions of `app` lie.
fn records(app: &AppName) -> String {
    format!("{RECORDS}{app}/")
}

/// Which version of which app the record at `key` is of, if it is one.
fn recorded_at(key: &ObjectKey) -> Option<(AppName, Edition)> {
    let (app, version) = key.as_str().strip_prefix(RECORDS)?.split_once('/')?;
    let edition = version.strip_suffix(".json")?.parse().ok()?;
    Some((app.parse().ok()?, edition))
}

/// A bucket that keeps the files of apps, and which of them each version has.
///
/// Those of older versions stay while the versions are kept, and for a day
/// more; of what else the bucket holds it removes nothing.
///
/// Several may deploy to it at once: a version is [recorded](Self::record)
/// before its files are sent, under a key of its own, and what a record names
/// is not removed. A deploy that finds a file there in the very moment in
/// which another, that cannot know of it yet, removes it with a version a day
/// gone is left without it, until the version is deployed again.
#[derive(Debug, Clone)]
pub struct Bucket<S> {
    catalog: Catalog<S>,
    name: BucketName,
}

impl<S: Store> Bucket<S> {
    /// The bucket `name` of `catalog`, made if it is not there.
    ///
    /// # Errors
    ///
    /// When the store fails, or an app made the bucket for itself.
    pub async fn open(catalog: Catalog<S>, name: BucketName) -> Result<Self, Unrecorded> {
        match catalog.bucket(&name).await {
            Err(Refused::NoSuchBucket) => catalog.create(&name, SystemTime::now()).await?,
            found => drop(found?),
        }
        Ok(Self { catalog, name })
    }

    /// Those of `keys` that it does not have.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn lacking(
        &self,
        mut keys: BTreeSet<ObjectKey>,
    ) -> Result<BTreeSet<ObjectKey>, Unrecorded> {
        for key in self.keys(&Listing::all()).await? {
            let _there = keys.remove(&key);
        }
        Ok(keys)
    }

    /// Where each form of the files `names` lies that it has.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn there(
        &self,
        names: &BTreeSet<FileName>,
    ) -> Result<BTreeSet<ObjectKey>, Unrecorded> {
        let keys = self.keys(&Listing::all()).await?.into_iter();
        let of_them = |key: &ObjectKey| Shape::at(key).is_some_and(|(of, _)| names.contains(&of));
        Ok(keys.filter(of_them).collect())
    }

    /// The files of the versions of `app` that it has, the last one last.
    ///
    /// # Errors
    ///
    /// When the store fails, or what the bucket says of them does not read.
    pub async fn before(&self, app: &AppName) -> Result<Vec<Families>, Unrecorded> {
        let recorded = self.recorded(records(app)).await?;
        let mut recorded: Vec<Record> = recorded.into_values().map(|(_, one)| one).collect();
        recorded.sort_by_key(|one| one.recorded);
        let families = recorded.iter().map(|one| one.contents.families().clone());
        Ok(families.collect())
    }

    /// The apps that it has the files of a version of.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn apps(&self) -> Result<BTreeSet<AppName>, Unrecorded> {
        let keys = self.keys(&Listing::all().under(RECORDS.to_owned())).await?;
        let of = |key: &ObjectKey| recorded_at(key).map(|(app, _)| app);
        Ok(keys.iter().filter_map(of).collect())
    }

    /// The file `name`, if it is there.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn file(&self, name: &FileName) -> Result<Option<Vec<u8>>, Unrecorded> {
        match name.to_string().parse() {
            Ok(key) => Ok(self.read(&key).await?),
            Err(_) => Ok(None),
        }
    }

    /// Keeps `body` at `key`.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn keep(&self, key: &ObjectKey, body: Vec<u8>) -> Result<(), Unrecorded> {
        // Whoever asks is told its type by the app, which points to it.
        let upload = Upload::of(body);
        let at = (&self.name, key);
        let now = SystemTime::now();
        let _entry = self.catalog.put(at, upload, When::Always, now).await?;
        Ok(())
    }

    /// Keeps `body` at `key`, if it is what the key says: a file, or a smaller
    /// form of one that is there. It is for what someone sent who may put
    /// nothing else there: whoever reads the key trusts it.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn take(&self, key: &ObjectKey, body: Vec<u8>) -> Result<Taken, Unrecorded> {
        let Some((name, shape)) = Shape::at(key) else {
            return Ok(Taken::Other);
        };
        let is_it = match shape {
            Shape::Whole(_) => name.names(&body),
            Shape::Brotli(_) => {
                let Some(whole) = self.file(&name).await? else {
                    return Ok(Taken::Early);
                };
                let coded = body.clone();
                off(move || Some(is_packed(&coded, &whole))).await == Some(true)
            }
            Shape::Since(_, older) => {
                let (whole, older) = (self.file(&name).await?, self.file(&older).await?);
                let (Some(whole), Some(older)) = (whole, older) else {
                    return Ok(Taken::Early);
                };
                let coded = body.clone();
                let made = move || Since::whole(&coded, &older, whole.len()).ok();
                off(made).await.is_some_and(|made| name.names(&made))
            }
        };
        if !is_it {
            return Ok(Taken::Other);
        }
        self.keep(key, body).await?;
        Ok(Taken::Kept)
    }

    /// Notes that the version `edition` of `app` has the files of `contents`,
    /// as of `now`. That comes before the files are looked for or sent, so that
    /// nothing removes them meanwhile, and whatever happens then, they are known
    /// to be its.
    ///
    /// # Errors
    ///
    /// When the store fails.
    pub async fn record(
        &self,
        app: &AppName,
        edition: Edition,
        contents: &Contents,
        now: SystemTime,
    ) -> Result<(), Unrecorded> {
        let record = Record {
            contents: contents.clone(),
            recorded: Moment::of(now).millis(),
            replaced: None,
        };
        // No name of an app is so long that there is no such key.
        match format!("{}{edition}.json", records(app)).parse() {
            Ok(at) => self.say(&at, &record).await,
            Err(_) => Ok(()),
        }
    }

    /// Removes the files that only versions of `app` have which are not among
    /// `kept` and were not a day ago, as of `now`: how many, each form of a file
    /// being one.
    ///
    /// # Errors
    ///
    /// Those of [`Bucket::before`].
    pub async fn tidy(
        &self,
        app: &AppName,
        kept: &Editions,
        now: SystemTime,
    ) -> Result<usize, Unrecorded> {
        let kept = kept
            .roles()
            .map(|(_, digest)| Edition::of(digest))
            .collect();
        self.clear(app, &kept, now).await
    }

    /// Removes the files that only versions of `app` have, which is installed no
    /// more, as [`tidy`](Self::tidy) does.
    ///
    /// # Errors
    ///
    /// Those of [`Bucket::before`].
    pub async fn leave(&self, app: &AppName, now: SystemTime) -> Result<usize, Unrecorded> {
        self.clear(app, &BTreeSet::new(), now).await
    }

    /// Removes the files of the versions of `app` that are not among `kept`.
    async fn clear(
        &self,
        app: &AppName,
        kept: &BTreeSet<Edition>,
        now: SystemTime,
    ) -> Result<usize, Unrecorded> {
        let now = Moment::of(now).millis();
        let stay = u64::try_from(STAY.as_millis()).unwrap_or(u64::MAX);
        let mut gone = BTreeSet::new();
        for (at, (edition, mut record)) in self.recorded(records(app)).await? {
            let replaced = if kept.contains(&edition) {
                None
            } else {
                record.replaced.or(Some(now))
            };
            if replaced.is_some_and(|then| now.saturating_sub(then) >= stay) {
                let _new = gone.insert(at);
            } else if replaced != record.replaced {
                record.replaced = replaced;
                self.say(&at, &record).await?;
            }
        }
        if gone.is_empty() {
            return Ok(0);
        }
        let keys = self.keys(&Listing::all()).await?;
        // Read last of all, to know of every deploy that began by now.
        let recorded = self.recorded(RECORDS.to_owned()).await?;
        let (mut old, mut used, mut done) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
        for (at, (_, record)) in recorded {
            let names = record.contents.names().iter().cloned();
            if gone.contains(&at) && record.replaced.is_some() {
                old.extend(names);
                done.push(at);
            } else {
                used.extend(names);
            }
        }
        let any = |of: &BTreeSet<FileName>, key: &ObjectKey| {
            FileName::behind(key).any(|file| of.contains(&file))
        };
        let of_old = |key: &ObjectKey| any(&old, key) && !any(&used, key);
        let unused: Vec<ObjectKey> = keys.into_iter().filter(of_old).collect();
        let removed = unused.len();
        self.remove(unused).await?;
        // They go last, so that what one could not remove the next one does.
        self.remove(done).await?;
        Ok(removed)
    }

    /// The versions whose records lie under `prefix`, by where they do.
    async fn recorded(
        &self,
        prefix: String,
    ) -> Result<BTreeMap<ObjectKey, (Edition, Record)>, Unrecorded> {
        let keys = self.keys(&Listing::all().under(prefix)).await?;
        let of_versions = keys.into_iter().filter_map(|at| {
            let (_, edition) = recorded_at(&at)?;
            Some((at, edition))
        });
        let mut reading = stream::iter(of_versions)
            .map(|(at, edition)| async move {
                let said = self.read(&at).await?;
                Ok::<_, Unrecorded>((at, edition, said))
            })
            .buffer_unordered(AT_ONCE);
        let mut recorded = BTreeMap::new();
        while let Some((at, edition, said)) = reading.try_next().await? {
            // One that another deploy removed meanwhile is none.
            let Some(said) = said else { continue };
            match serde_json::from_slice(&said) {
                Ok(record) => drop(recorded.insert(at, (edition, record))),
                Err(why) => return Err(Unrecorded::Illegible { at, why }),
            }
        }
        Ok(recorded)
    }

    /// Writes `record` at `at`.
    async fn say(&self, at: &ObjectKey, record: &Record) -> Result<(), Unrecorded> {
        match serde_json::to_vec(record) {
            Ok(said) => self.keep(at, said).await,
            Err(why) => Err(Unrecorded::Illegible {
                at: at.clone(),
                why,
            }),
        }
    }

    /// Every key that `listing` starts to list.
    async fn keys(&self, listing: &Listing) -> Result<Vec<ObjectKey>, Refused> {
        let mut keys = Vec::new();
        let mut next = listing.clone();
        loop {
            let listed = self.catalog.list(&self.name, next).await?;
            keys.extend(listed.objects().iter().map(|(key, _)| key.clone()));
            let Some(resume) = listed.next() else {
                return Ok(keys);
            };
            next = listing.clone().resuming(resume.clone());
        }
    }

    async fn remove(&self, keys: Vec<ObjectKey>) -> Result<(), Refused> {
        stream::iter(keys)
            .map(|key| async move { self.catalog.delete(&self.name, &key).await })
            .buffer_unordered(AT_ONCE)
            .try_for_each(|_gone| async { Ok(()) })
            .await
    }

    async fn read(&self, key: &ObjectKey) -> Result<Option<Vec<u8>>, Refused> {
        let at = (&self.name, key);
        let entry = match self.catalog.get(&self.name, key).await {
            Err(Refused::NoSuchKey) => return Ok(None),
            entry => entry?,
        };
        let whole = 0..entry.size();
        self.catalog.read(at, &entry, whole).await.map(Some)
    }
}
