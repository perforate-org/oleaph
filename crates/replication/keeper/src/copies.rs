//! Reading copies, without the cluster they are of, and bringing them back.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use oleaph_client::ChunkName;
use oleaph_objects::{
    BucketName, Catalog, Copying, Entry, Filling, Moment, ObjectKey, PlaceName, Refused, Store,
    Upload, Uploads, When,
};

use crate::format::bundle::Stretch;
use crate::format::name::PageName;
use crate::format::page::{COPIES, Laid, Object, Placement, folder_of};
use crate::head::{Head, Holds};
use crate::place::{Place, Shelf, aside};
use crate::trouble::Trouble;

/// How many objects are put back at once.
const ABREAST: usize = 8;

/// The copies at some places.
#[derive(Debug, Clone)]
pub struct Copies {
    places: Vec<Place>,
}

/// A copy at a place.
#[derive(Debug)]
#[non_exhaustive]
pub struct Kept {
    /// The place.
    pub place: PlaceName,
    /// What the copy is called, at every place that has one of the bucket.
    pub copy: String,
    /// What it holds, unless none of its pages can be read.
    pub holds: io::Result<Holds>,
}

/// What was brought back of a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Brought {
    /// The place whose copy it was.
    pub place: PlaceName,
    /// The moment that is of.
    pub through: Moment,
    /// How many objects were put.
    pub put: usize,
    /// How many were there already, as they are in the copy.
    pub there: usize,
    /// Those that were there otherwise, and stayed so.
    pub differing: Vec<ObjectKey>,
    /// Those whose bodies the copy lacks, or no place holds whole any more.
    pub lacking: Vec<ObjectKey>,
}

/// How bringing back an object went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Put,
    There,
    Differs,
    Lacks,
}

impl Copies {
    /// The copies at `places`.
    #[must_use]
    pub const fn at(places: Vec<Place>) -> Self {
        Self { places }
    }

    /// The copies there are, each as it was last until `until`, if that is
    /// given.
    ///
    /// # Errors
    ///
    /// When a place cannot be read.
    pub async fn list(&self, until: Option<Moment>) -> io::Result<Vec<Kept>> {
        let places = self.places.clone();
        let read = aside(move || {
            let read = places.iter().map(|place| kept(place, until));
            read.collect::<io::Result<Vec<_>>>()
        });
        Ok(read.await??.into_iter().flatten().collect())
    }

    /// Puts what the copy called `copy` held at `until`, or last, in `bucket`
    /// of `catalog`, as of `now`: the latest that a place has, its chunks from
    /// whichever has them.
    ///
    /// The bucket is made unless it is there. An object that is there stays as
    /// it is, so what was cut short can be done again.
    ///
    /// # Errors
    ///
    /// [`Trouble::NoCopy`], or a place cannot be read, or the bucket not
    /// written.
    pub async fn bring<S: Store>(
        &self,
        (copy, until): (&str, Option<Moment>),
        (catalog, bucket): (&Catalog<S>, &BucketName),
        now: SystemTime,
    ) -> Result<Brought, Trouble> {
        let (places, folder) = (self.places.clone(), folder_of(copy));
        let source = aside(move || Source::open(places, &folder, until)).await??;
        let (place, head) = source.latest().ok_or(Trouble::NoCopy)?;
        let mut brought = Brought {
            place: place.clone(),
            through: head.name().through(),
            put: 0,
            there: 0,
            differing: Vec::new(),
            lacking: head.lacking().cloned().collect(),
        };
        let source = Arc::new(source);
        match catalog.create(bucket, now).await {
            Ok(()) | Err(Refused::BucketExists) => {}
            Err(refused) => return Err(refused.into()),
        }
        let bringing = Bringing {
            catalog,
            bucket,
            source,
            now,
        };
        let mut fates = stream::iter(head.objects())
            .map(async |(key, object)| {
                let fate = bringing.object(key, object).await?;
                Ok::<_, Trouble>((key, fate))
            })
            .buffered(ABREAST);
        while let Some((key, fate)) = fates.try_next().await? {
            match fate {
                Fate::Put => brought.put = brought.put.saturating_add(1),
                Fate::There => brought.there = brought.there.saturating_add(1),
                Fate::Differs => brought.differing.push(key.clone()),
                Fate::Lacks => brought.lacking.push(key.clone()),
            }
        }
        Ok(brought)
    }
}

/// The copies at `place`, each as it was last until `until`.
fn kept(place: &Place, until: Option<Moment>) -> io::Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for copy in place.files().vault().names(COPIES)? {
        let there = Shelf::list(place.clone(), folder_of(&copy))?;
        if let Some(holds) = holds(&there, until).transpose() {
            let place = place.name().clone();
            kept.push(Kept { place, copy, holds });
        }
    }
    Ok(kept)
}

/// What the copy `shelf` held last, until `until`, if it held something then.
fn holds(shelf: &Shelf, until: Option<Moment>) -> io::Result<Option<Holds>> {
    let Some(head) = Head::find(shelf, None, until)? else {
        // Some page is of a moment that was asked for.
        let first = shelf.pages.first().map(PageName::through);
        return match first {
            Some(first) if until.is_none_or(|until| first <= until) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "none of its pages opens: another key sealed them, or they are damaged",
            )),
            _ => Ok(None),
        };
    };
    Ok(Some(head.holds()))
}

/// Where the chunks of a copy are read.
#[derive(Debug)]
struct Source {
    /// The places that have the copy, the one that has the latest first.
    shelves: Vec<(Shelf, Arc<Head>)>,
    /// What was read last.
    stretches: Mutex<VecDeque<Stretch>>,
}

impl Source {
    /// The copy in `folder` of each of `places` as of `until`.
    fn open(places: Vec<Place>, folder: &str, until: Option<Moment>) -> io::Result<Self> {
        let mut shelves = Vec::new();
        for place in places {
            let shelf = Shelf::list(place, folder.to_owned())?;
            if let Some(head) = Head::find(&shelf, None, until)? {
                shelves.push((shelf, head));
            }
        }
        shelves.sort_by_key(|(_, head)| std::cmp::Reverse(head.name().through()));
        Ok(Self {
            shelves,
            stretches: Mutex::default(),
        })
    }

    /// The latest there is.
    fn latest(&self) -> Option<(PlaceName, Arc<Head>)> {
        let (latest, head) = self.shelves.first()?;
        Some((latest.place.name().clone(), Arc::clone(head)))
    }

    /// The bytes of the chunk `name`, if a place has it whole.
    fn chunk(&self, name: &ChunkName) -> io::Result<Option<Vec<u8>>> {
        let is_it = |bytes: &&[u8]| ChunkName::of(bytes) == *name;
        let placements = self.placed(name);
        let mut stretches = self
            .stretches
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut read = placements.iter().flat_map(|placed| {
            let stretches = stretches.iter();
            stretches.filter_map(|stretch| stretch.chunk(placed))
        });
        if let Some(bytes) = read.find(is_it) {
            return Ok(Some(bytes.to_vec()));
        }
        let mut failed = None;
        for (placed, holder) in self.holders(&placements) {
            let stretch = match holder.bundle(&placed.bundle, |it| Stretch::read(it, placed)) {
                Ok(stretch) => stretch.unwrap_or_default(),
                // It is as good as gone there.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => continue,
                // Another place may have it.
                Err(error) => {
                    failed = Some(error);
                    continue;
                }
            };
            if let Some(bytes) = stretch.chunk(placed).filter(is_it).map(<[u8]>::to_vec) {
                stretches.push_front(stretch);
                stretches.truncate(ABREAST);
                drop(stretches);
                return Ok(Some(bytes));
            }
        }
        failed.map_or(Ok(None), Err)
    }

    /// The places that have the bundles of `placed`, each with where the chunk
    /// lies there.
    fn holders<'a>(
        &'a self,
        placed: &'a [Placement],
    ) -> impl Iterator<Item = (&'a Placement, &'a Shelf)> {
        placed.iter().flat_map(|placed| {
            let shelves = self.shelves.iter().map(|(shelf, _)| shelf);
            let having = shelves.filter(|shelf| shelf.bundles.contains(&placed.bundle));
            having.map(move |shelf| (placed, shelf))
        })
    }

    /// Where the chunk `name` lies, as each place says.
    fn placed(&self, name: &ChunkName) -> Vec<Placement> {
        let mut all = Vec::new();
        for (_, head) in &self.shelves {
            all.extend(head.placed(name).filter(|placed| !all.contains(placed)));
        }
        all
    }
}

/// A copy being put in a bucket.
#[derive(Debug)]
struct Bringing<'c, S> {
    catalog: &'c Catalog<S>,
    bucket: &'c BucketName,
    source: Arc<Source>,
    now: SystemTime,
}

/// A chunk that no place holds whole.
#[derive(Debug, Clone, Copy)]
struct Lost;

impl<S: Store> Bringing<'_, S> {
    /// Puts `object` at `key`, unless one is there.
    async fn object(&self, key: &ObjectKey, object: &Object) -> Result<Fate, Trouble> {
        let copying = Copying::of(self.catalog);
        if let Some(entry) = copying.object(self.bucket, key).await? {
            return Ok(if object.is_of(&entry) {
                Fate::There
            } else {
                Fate::Differs
            });
        }
        let upload = Upload::of(Vec::new()).typed(object.content_type.clone());
        let noting = |on: Upload, (name, value): &(String, String)| on.noting(name, value);
        let upload = object.metadata.iter().fold(upload, noting);
        let put = match &object.laid {
            Laid::Whole(chunks) => {
                let mut filling = self.catalog.filling((self.bucket, key)).await?;
                match self.fill(&mut filling, chunks).await? {
                    Ok(()) => {
                        let at = moment(object.created);
                        let finish = self.catalog.finish(filling, upload, When::Absent, at);
                        Ok(finish.await)
                    }
                    Err(lost) => Err(lost),
                }
            }
            Laid::Parts(parts) => self.parts((key, object.created), upload, parts).await?,
        };
        match put {
            Ok(Ok(_)) => Ok(Fate::Put),
            // Another was put there since.
            Ok(Err(Refused::Precondition)) => Ok(Fate::Differs),
            Ok(Err(refused)) => Err(refused.into()),
            Err(Lost) => Ok(Fate::Lacks),
        }
    }

    /// Puts an object of `parts` made at `created`, unless one is there.
    async fn parts(
        &self,
        (key, created): (&ObjectKey, Moment),
        upload: Upload,
        parts: &[(std::num::NonZeroU16, Vec<ChunkName>)],
    ) -> Result<Result<Result<Entry, Refused>, Lost>, Trouble> {
        let uploads = Uploads::of(self.catalog);
        let id = uploads.begin((self.bucket, key), upload, self.now).await?;
        let at = (self.bucket, key, id);
        let mut put = Vec::new();
        for (number, chunks) in parts {
            let mut filling = uploads.part(at, *number).await?;
            if let Err(lost) = self.fill(&mut filling, chunks).await? {
                uploads.abort(at).await?;
                return Ok(Err(lost));
            }
            let tag = uploads.finish_part(filling, (id, *number), self.now);
            put.push((*number, tag.await?));
        }
        let created = moment(created);
        let done = uploads.complete(at, &put, When::Absent, created).await;
        if done.is_err() {
            uploads.abort(at).await?;
        }
        Ok(Ok(done))
    }

    /// Gives `filling` the bytes of `chunks`.
    async fn fill(
        &self,
        filling: &mut Filling,
        chunks: &[ChunkName],
    ) -> Result<Result<(), Lost>, Trouble> {
        for name in chunks {
            let (source, name) = (Arc::clone(&self.source), *name);
            let Some(bytes) = aside(move || source.chunk(&name)).await?? else {
                return Ok(Err(Lost));
            };
            self.catalog.fill(filling, &bytes).await?;
        }
        Ok(Ok(()))
    }
}

/// `moment` as a time of the system's clock.
fn moment(moment: Moment) -> SystemTime {
    let since = Duration::from_millis(moment.millis());
    SystemTime::UNIX_EPOCH
        .checked_add(since)
        .unwrap_or(SystemTime::UNIX_EPOCH)
}
