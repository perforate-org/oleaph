//! A bucket of Oleaph Storage that keeps the files of apps.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use oleaph_objects::{
    BucketName, Catalog, Listing, Moment, ObjectKey, Refused, Store, Upload, When,
};
use oleaph_storage::{AppName, Digest, Edition, Editions};
use serde::{Deserialize, Serialize};

use crate::name::FileName;
use crate::{Families, Version};

/// How long the files of a version that is not kept any more stay, for pages
/// that are open.
const STAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where a bucket says which files the versions put there have.
const RECORD: &str = "versions.json";

/// How many files are removed at once.
const AT_ONCE: usize = 8;

/// Why a bucket did not do what it was asked.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unrecorded {
    /// The bucket failed.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// What it says of the versions does not read: something else wrote it.
    #[error("the bucket's {RECORD} is not what `oleaph deploy` wrote: {0}")]
    Illegible(#[from] serde_json::Error),
}

/// A version whose files a bucket has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Recorded {
    app: String,
    /// As `oleaph apps` names it.
    version: String,
    keys: BTreeSet<String>,
    #[serde(default)]
    families: Families,
    /// When it was first found to be kept no longer, in milliseconds since
    /// 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<u64>,
}

impl Recorded {
    fn is(&self, app: &AppName) -> bool {
        self.app == app.as_str()
    }
}

/// A bucket that keeps the files of apps, and which of them each version has.
///
/// Those of older versions stay while the versions are kept, and for a day
/// more; of what else the bucket holds it removes nothing.
///
/// It is told one thing at a time: of two deploys at once, one may not be
/// recorded.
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
        let mut listing = Listing::all();
        loop {
            let listed = self.catalog.list(&self.name, listing).await?;
            for (key, _) in listed.objects() {
                let _there = keys.remove(key);
            }
            let Some(next) = listed.next() else {
                return Ok(keys);
            };
            listing = Listing::all().resuming(next.clone());
        }
    }

    /// The files of the versions of `app` that it has, the last one last.
    ///
    /// # Errors
    ///
    /// When the store fails, or what the bucket says of them does not read.
    pub async fn before(&self, app: &AppName) -> Result<Vec<Families>, Unrecorded> {
        let recorded = self.recorded().await?.into_iter();
        let of_it = recorded.filter(|one| one.is(app));
        Ok(of_it.map(|one| one.families).collect())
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

    /// Notes which files `version` has, before it is put in place: whatever
    /// happens then, they are known to be its.
    ///
    /// # Errors
    ///
    /// Those of [`Bucket::before`].
    pub async fn record(&self, version: &Version<'_>) -> Result<(), Unrecorded> {
        let edition = Edition::of(Digest::component(&version.body)).to_string();
        let same = |one: &mut Recorded| one.is(version.app) && one.version == edition;
        let mut recorded = self.recorded().await?;
        // Put there again, it may have forms since versions that are gone.
        let had = recorded.extract_if(.., same).flat_map(|one| one.keys);
        let keys = version.keys.iter().map(|key| key.as_str().to_owned());
        let keys = had.collect::<Vec<_>>().into_iter().chain(keys).collect();
        recorded.push(Recorded {
            app: version.app.to_string(),
            version: edition,
            keys,
            families: version.families.clone(),
            replaced: None,
        });
        self.say(&recorded).await
    }

    /// Removes the files that only versions of `app` have which are not among
    /// `kept` and were not a day ago, as of `now`: how many.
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
        let kept = kept.all().map(|digest| Edition::of(digest).to_string());
        let kept: BTreeSet<String> = kept.collect();
        let now = Moment::of(now).millis();
        let was = self.recorded().await?;
        let mut recorded = was.clone();
        for one in recorded.iter_mut().filter(|one| one.is(app)) {
            one.replaced = if kept.contains(&one.version) {
                None
            } else {
                one.replaced.or(Some(now))
            };
        }
        if recorded != was {
            self.say(&recorded).await?;
        }
        let stay = u64::try_from(STAY.as_millis()).unwrap_or(u64::MAX);
        let gone = |one: &mut Recorded| {
            let since = one.replaced.map(|then| now.saturating_sub(then));
            since.is_some_and(|since| since >= stay)
        };
        let gone: Vec<Recorded> = recorded.extract_if(.., gone).collect();
        if gone.is_empty() {
            return Ok(0);
        }
        let used: BTreeSet<&String> = recorded.iter().flat_map(|one| &one.keys).collect();
        let old = gone.iter().flat_map(|one| &one.keys);
        let old = old.filter(|key| !used.contains(key));
        let old: BTreeSet<ObjectKey> = old.filter_map(|key| key.parse().ok()).collect();
        let removed = old.len();
        let mut removing = stream::iter(old)
            .map(|key| async move { self.catalog.delete(&self.name, &key).await })
            .buffer_unordered(AT_ONCE);
        while removing.try_next().await?.is_some() {}
        // Said last, so that what one could not remove the next one does.
        self.say(&recorded).await?;
        Ok(removed)
    }

    /// The versions that it has the files of.
    async fn recorded(&self) -> Result<Vec<Recorded>, Unrecorded> {
        let Ok(key) = RECORD.parse() else {
            return Ok(Vec::new());
        };
        let Some(said) = self.read(&key).await? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_slice(&said)?)
    }

    async fn say(&self, recorded: &[Recorded]) -> Result<(), Unrecorded> {
        if let Ok(key) = RECORD.parse() {
            self.keep(&key, serde_json::to_vec(recorded)?).await?;
        }
        Ok(())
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
