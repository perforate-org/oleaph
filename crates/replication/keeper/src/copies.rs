//! Reading copies, without the cluster they are of, and bringing them back.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use oleaph_client::ChunkName;
use oleaph_objects::{BucketName, Catalog, Moment, ObjectKey, PlaceName, Refused, Store};
use oleaph_vault::Vault;

use crate::copies::filing::Filing;
use crate::copies::shelving::Shelving;
use crate::head::{Head, Holds};
use crate::name::PageName;
use crate::page::{COPIES, Identity, folder_of};
use crate::page::{Object, Placement};
use crate::place::{Place, Shelf, aside};
use crate::sealed::bundle::Stretch;
use crate::trouble::Trouble;

mod filing;
mod shelving;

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
    /// What the copy is called, at every place that has one of the same.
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
        let (source, latest) = self.source(copy, until).await?;
        match catalog.create(bucket, now).await {
            Ok(()) | Err(Refused::BucketExists) => {}
            Err(refused) => return Err(refused.into()),
        }
        let shelving = Shelving {
            catalog,
            bucket,
            source,
            now,
        };
        bring(latest, &shelving).await
    }

    /// Puts the files of the archive that the copy called `copy` held at
    /// `until`, or last, in `vault`, which is an archive with them: the latest
    /// that a place has, like [`bring`](Self::bring).
    ///
    /// A file that is there stays as it is, so what was cut short can be done
    /// again. Another archive's give none that can be read with these: `vault`
    /// is better empty.
    ///
    /// # Errors
    ///
    /// [`Trouble::NoCopy`], [`Trouble::Unlike`] when it is a copy of something
    /// else, or a place cannot be read, or `vault` not written.
    pub async fn bring_archive(
        &self,
        (copy, until): (&str, Option<Moment>),
        vault: Arc<dyn Vault>,
    ) -> Result<Brought, Trouble> {
        let (source, latest) = self.source(copy, until).await?;
        match latest.1.holds().of {
            Identity::Archive { .. } => {}
            other @ Identity::Bucket { .. } => return Err(Trouble::Unlike(other)),
        }
        bring(latest, &Filing { vault, source }).await
    }

    /// What the places have of the copy called `copy` as of `until`, and the
    /// latest of it.
    async fn source(
        &self,
        copy: &str,
        until: Option<Moment>,
    ) -> Result<(Arc<Source>, Latest), Trouble> {
        let (places, folder) = (self.places.clone(), folder_of(copy));
        let open = move || Source::open(places, &folder, until);
        let source = aside(open).await??;
        let latest = source.latest().ok_or(Trouble::NoCopy)?;
        Ok((Arc::new(source), latest))
    }
}

/// Where a copy is brought back to.
trait Target: Sync {
    /// Puts `object` at `key`, unless one is there.
    fn object(
        &self,
        key: &ObjectKey,
        object: &Object,
    ) -> impl Future<Output = Result<Fate, Trouble>> + Send;
}

/// The latest pages of a copy, and the place that has them.
type Latest = (PlaceName, Arc<Head>);

/// Puts what `head`, the latest of a copy, holds in `target`.
async fn bring((place, head): Latest, target: &impl Target) -> Result<Brought, Trouble> {
    let mut brought = Brought {
        place,
        through: head.name().through(),
        put: 0,
        there: 0,
        differing: Vec::new(),
        lacking: head.lacking().cloned().collect(),
    };
    let mut fates = stream::iter(head.objects())
        .map(async |(key, object)| {
            let fate = target.object(key, object).await?;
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
    fn latest(&self) -> Option<Latest> {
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
